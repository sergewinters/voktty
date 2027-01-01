use std::sync::{Mutex, Weak};
use std::time::Duration;

pub(super) const PROMPT_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Default)]
pub(super) struct Attempts {
    password: bool,
    password_rejected: bool,
    passphrase: bool,
}

impl Attempts {
    pub(super) fn saved(
        &mut self,
        message: &str,
        confirm: bool,
        password: Option<&str>,
        passphrase: Option<&str>,
    ) -> Option<String> {
        if confirm {
            return None;
        }
        let lower = message.to_ascii_lowercase();
        let (used, value) = if lower.contains("passphrase") {
            (&mut self.passphrase, passphrase)
        } else if lower.contains("password") {
            if self.password {
                self.password_rejected = true;
            }
            (&mut self.password, password)
        } else {
            return None;
        };
        if *used {
            return None;
        }
        *used = true;
        value.filter(|value| !value.is_empty()).map(str::to_owned)
    }
}

pub(super) enum Interaction {
    Background,
    Interactive,
    Bootstrap(Weak<BootstrapAuth>),
}

#[derive(Default)]
pub(super) struct BootstrapAuth {
    answers: Mutex<Answers>,
    pub(super) attempts: std::sync::Arc<Mutex<Attempts>>,
}

#[derive(Default)]
struct Answers {
    cancelled: bool,
    key: Option<(String, String)>,
    reusable: bool,
}

impl BootstrapAuth {
    pub(super) fn next_process(&self) {
        if let Ok(mut attempts) = self.attempts.lock() {
            attempts.password = attempts.password_rejected;
        }
        if let Ok(mut answers) = self.answers.lock() {
            answers.reusable = true;
        }
    }

    fn answer(
        &self,
        message: &str,
        confirm: bool,
        prompt: impl FnOnce() -> Option<String>,
    ) -> Option<String> {
        let mut answers = self.answers.lock().ok()?;
        if answers.cancelled {
            return None;
        }
        let key = !confirm
            && message.starts_with("Enter passphrase for key '")
            && message.trim_end().ends_with("':");
        if key && answers.reusable {
            if let Some((previous, value)) = &answers.key {
                if previous == message {
                    let value = value.clone();
                    answers.reusable = false;
                    return Some(value);
                }
            }
        }
        drop(answers);
        let value = prompt();
        let mut answers = self.answers.lock().ok()?;
        if let Some(value) = &value {
            if key && !value.is_empty() {
                answers.key = Some((message.to_owned(), value.clone()));
                answers.reusable = false;
            }
        } else {
            answers.cancelled = true;
        }
        value
    }
}

impl Interaction {
    pub(super) fn answer(
        &self,
        message: &str,
        confirm: bool,
        prompt: impl FnOnce() -> Option<String>,
    ) -> Option<String> {
        match self {
            Self::Background => None,
            Self::Interactive => prompt(),
            Self::Bootstrap(auth) => auth.upgrade()?.answer(message, confirm, prompt),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    const KEY: &str = "Enter passphrase for key 'test': ";

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "run scripts/check-ssh-prompts.sh inside isolated Linux namespaces"]
    fn openssh_encrypted_identity() {
        use crate::modules::harness::ssh_askpass::Askpass;
        use std::process::{Command, Stdio};
        use std::sync::atomic::{AtomicUsize, Ordering};

        let desktop = std::env::var_os("VOKTTY_FIXTURE_DESKTOP").unwrap();
        let run = |host: &str, cancel: bool, agent: bool| {
            let owner = Arc::new(BootstrapAuth::default());
            let mode = Interaction::Bootstrap(Arc::downgrade(&owner));
            let count = Arc::new(AtomicUsize::new(0));
            let calls = count.clone();
            let bridge = Askpass::start(move |message, confirm| {
                mode.answer(&message, confirm, || {
                    calls.fetch_add(1, Ordering::SeqCst);
                    (!confirm && !cancel).then(|| "fixture-only".to_owned())
                })
            })
            .unwrap();
            for _ in 0..2 {
                let mut ssh = Command::new("ssh");
                bridge.configure(&mut ssh).unwrap();
                let status = ssh
                    .env("SSH_ASKPASS", &desktop)
                    .args(["-F", "/run/ssh-client", "-T", host, "true"])
                    .stdin(Stdio::null())
                    .status()
                    .unwrap();
                assert_eq!(status.success(), !cancel);
                owner.next_process();
            }
            assert_eq!(count.load(Ordering::SeqCst), usize::from(!agent));
            bridge.close_with_timeout(Duration::from_secs(2)).unwrap();
        };
        run("127.0.0.1", true, false);
        run("127.0.0.1", false, false);
        run("127.0.0.2", false, false);
        run("127.0.0.1", false, false);

        let bridge = Askpass::start(|_, _| Some("fixture-only".into())).unwrap();
        let mut add = Command::new("ssh-add");
        bridge.configure(&mut add).unwrap();
        assert!(add
            .env("SSH_ASKPASS", &desktop)
            .arg("/tmp/fixture/client")
            .stdin(Stdio::null())
            .status()
            .unwrap()
            .success());
        run("127.0.0.1", false, true);
    }

    #[test]
    fn saved_answers_are_tried_once_per_process_and_never_approve_host_keys() {
        let auth = BootstrapAuth::default();
        let saved = |message, confirm| {
            auth.attempts
                .lock()
                .unwrap()
                .saved(message, confirm, Some("pw"), Some("key"))
        };
        assert_eq!(saved(KEY, true), None);
        assert_eq!(saved(KEY, false).as_deref(), Some("key"));
        assert_eq!(saved(KEY, false), None);
        assert_eq!(saved("Password:", false).as_deref(), Some("pw"));
        auth.next_process();
        assert_eq!(saved("Password:", false).as_deref(), Some("pw"));
        assert_eq!(saved("Password:", false), None);
        auth.next_process();
        assert_eq!(saved("Password:", false), None);
    }

    #[test]
    fn retries_prompt_again_but_following_processes_reuse_the_last_answer() {
        let auth = Arc::new(BootstrapAuth::default());
        let mode = Interaction::Bootstrap(Arc::downgrade(&auth));
        for value in ["wrong", "right"] {
            assert_eq!(
                mode.answer(KEY, false, || Some(value.into())).as_deref(),
                Some(value)
            );
        }
        for _ in 0..3 {
            auth.next_process();
            assert_eq!(
                mode.answer(KEY, false, || panic!()).as_deref(),
                Some("right")
            );
        }
        drop(auth);
        assert_eq!(mode.answer(KEY, false, || panic!()), None);
    }

    #[test]
    fn unrelated_prompts_are_isolated_and_cancellation_stops_retries() {
        let auth = BootstrapAuth::default();
        auth.answer(KEY, false, || Some("secret".into()));
        auth.next_process();
        for (message, confirm) in [
            (KEY, true),
            ("Password:", false),
            ("Enter passphrase for key 'other':", false),
        ] {
            assert_eq!(
                auth.answer(message, confirm, || Some("new".into()))
                    .as_deref(),
                Some("new")
            );
        }
        assert_eq!(auth.answer(KEY, false, || None), None);
        auth.next_process();
        assert_eq!(auth.answer(KEY, false, || panic!()), None);
        assert_eq!(
            Interaction::Background.answer(KEY, false, || panic!()),
            None
        );
    }
}
