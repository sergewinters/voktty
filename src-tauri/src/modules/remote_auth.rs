use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Mutex, Weak};
use std::time::{Duration, Instant};

pub(super) const PROMPT_TIMEOUT: Duration = Duration::from_secs(120);

pub(super) fn wait_for_answer(
    receiver: &Receiver<Option<String>>,
    stopped: &AtomicBool,
) -> Option<String> {
    let deadline = Instant::now() + PROMPT_TIMEOUT;
    while !stopped.load(Ordering::Acquire) {
        let remaining = deadline.checked_duration_since(Instant::now())?;
        match receiver.recv_timeout(remaining.min(Duration::from_millis(100))) {
            Ok(answer) if !stopped.load(Ordering::Acquire) => return answer,
            Err(RecvTimeoutError::Timeout) => continue,
            _ => return None,
        }
    }
    None
}

// OpenSSH can truncate the path in its askpass message at 100 bytes.
fn unambiguous_key(path: &str) -> bool {
    !path.is_empty() && path.len() < 100
}

fn key_path(message: &str, windows: bool) -> Option<String> {
    let path = message
        .trim_end()
        .strip_prefix("Enter passphrase for key '")?
        .strip_suffix("':")?;
    normalized_key(path, windows)
}

fn normalized_key(path: &str, windows: bool) -> Option<String> {
    if !unambiguous_key(path) {
        return None;
    }
    // Only drive-absolute Windows paths have interchangeable separators here.
    let drive = matches!(
        path.as_bytes(),
        [b'a'..=b'z' | b'A'..=b'Z', b':', b'/' | b'\\', ..]
    );
    Some(if windows && drive {
        path.replace('\\', "/")
    } else {
        path.to_owned()
    })
}

#[derive(Default)]
pub(super) struct SavedCredentials {
    password: Option<(String, String)>,
    passphrase: Option<(String, String)>,
}

impl SavedCredentials {
    pub(super) fn for_connection(connection: &super::RemoteSshConnection) -> Self {
        // OpenSSH's password question omits the port and does not identify a jump.
        let password = connection.password.as_ref().and_then(|value| {
            if connection
                .extra_args
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty())
            {
                return None;
            }
            let user = connection.user.as_deref()?.trim();
            let host = connection.host.trim();
            if user.is_empty() || host.is_empty() {
                return None;
            }
            Some((format!("{user}@{host}'s password:"), value.clone()))
        });
        let passphrase = connection.passphrase.as_ref().and_then(|value| {
            let path = super::expand_tilde(connection.identity_file.as_deref()?);
            let key = normalized_key(&path, cfg!(windows))?;
            Some((key, value.clone()))
        });
        Self {
            password,
            passphrase,
        }
    }
}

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
        credentials: &SavedCredentials,
    ) -> Option<String> {
        if confirm {
            return None;
        }
        let matches = |expected: &str| expected == message.trim_end();
        let (used, value) = if let Some((_, value)) = credentials
            .passphrase
            .as_ref()
            .filter(|(expected, _)| key_path(message, cfg!(windows)).as_ref() == Some(expected))
        {
            (&mut self.passphrase, value)
        } else if let Some((_, value)) = credentials
            .password
            .as_ref()
            .filter(|(expected, _)| matches(expected))
        {
            if self.password {
                self.password_rejected = true;
            }
            (&mut self.password, value)
        } else {
            return None;
        };
        if *used {
            return None;
        }
        *used = true;
        (!value.is_empty()).then(|| value.clone())
    }
}

pub(super) enum Interaction {
    Background,
    Interactive { cancelled: std::cell::Cell<bool> },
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
    keys: Vec<KeyAnswer>,
}

const MAX_BOOTSTRAP_KEYS: usize = 8;

struct KeyAnswer {
    path: String,
    value: String,
    reusable: bool,
}

impl BootstrapAuth {
    pub(super) fn next_process(&self) {
        if let Ok(mut attempts) = self.attempts.lock() {
            attempts.password = attempts.password_rejected;
        }
        if let Ok(mut answers) = self.answers.lock() {
            for key in &mut answers.keys {
                key.reusable = true;
            }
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
        let key = if confirm {
            None
        } else {
            key_path(message, cfg!(windows))
        };
        if let Some(path) = &key {
            if let Some(index) = answers.keys.iter().position(|key| &key.path == path) {
                let entry = &mut answers.keys[index];
                if entry.reusable {
                    entry.reusable = false;
                    return Some(entry.value.clone());
                }
                // A second question for this key in one process means the first answer failed.
                answers.keys.swap_remove(index);
            }
        }
        drop(answers);
        let value = prompt();
        let mut answers = self.answers.lock().ok()?;
        if let Some(value) = &value {
            if let Some(path) =
                key.filter(|_| !value.is_empty() && answers.keys.len() < MAX_BOOTSTRAP_KEYS)
            {
                answers.keys.push(KeyAnswer {
                    path,
                    value: value.clone(),
                    reusable: false,
                });
            }
        } else {
            answers.cancelled = true;
            answers.keys.clear();
        }
        value
    }
}

impl Interaction {
    pub(super) fn interactive() -> Self {
        Self::Interactive {
            cancelled: Default::default(),
        }
    }

    pub(super) fn answer(
        &self,
        message: &str,
        confirm: bool,
        prompt: impl FnOnce() -> Option<String>,
    ) -> Option<String> {
        match self {
            Self::Background => None,
            Self::Interactive { cancelled } => {
                if cancelled.get() {
                    return None;
                }
                let answer = prompt();
                cancelled.set(answer.is_none());
                answer
            }
            Self::Bootstrap(auth) => auth.upgrade()?.answer(message, confirm, prompt),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    const KEY: &str = "Enter passphrase for key 'test': ";

    #[test]
    fn cancelling_an_interactive_probe_stops_only_its_own_followup_prompts() {
        let probe = Interaction::interactive();
        let retry = Interaction::interactive();
        assert_eq!(
            probe.answer(KEY, false, || Some("wrong".into())).as_deref(),
            Some("wrong")
        );
        assert_eq!(probe.answer(KEY, false, || None), None);
        for (message, confirm) in [(KEY, false), ("Password:", false), ("Trust host?", true)] {
            assert_eq!(probe.answer(message, confirm, || panic!()), None);
        }
        assert_eq!(
            retry.answer(KEY, false, || Some("new".into())).as_deref(),
            Some("new")
        );
    }

    #[test]
    fn windows_drive_separators_match_only_on_windows() {
        let question = |path| format!("Enter passphrase for key '{path}': ");
        let native = question(r"C:\Users\Me My\.ssh\id");
        let slash = question("C:/Users/Me My/.ssh/id");
        assert_eq!(key_path(&native, true), key_path(&slash, true));
        assert_ne!(key_path(&native, false), key_path(&slash, false));
        for other in [
            r"D:\Users\Me My\.ssh\id",
            r"C:\Users\me my\.ssh\id",
            r"C:id",
        ] {
            assert_ne!(key_path(&native, true), key_path(&question(other), true));
        }
        assert_ne!(
            key_path(&question(r"a\b"), true),
            key_path(&question("a/b"), true)
        );
    }

    #[test]
    fn prompt_spacing_does_not_repeat_a_key_across_bootstrap_steps() {
        let auth = BootstrapAuth::default();
        auth.answer(KEY, false, || Some("entered".into()));
        auth.next_process();
        assert_eq!(
            auth.answer(KEY.trim_end(), false, || panic!()).as_deref(),
            Some("entered")
        );
        assert_eq!(auth.answer(KEY, false, || None), None);
    }

    #[test]
    fn stopping_one_prompt_discards_its_answer_without_cancelling_another() {
        let (sender, receiver) = std::sync::mpsc::sync_channel(1);
        sender.send(Some("late".into())).unwrap();
        assert_eq!(wait_for_answer(&receiver, &AtomicBool::new(true)), None);

        let (sender, receiver) = std::sync::mpsc::sync_channel(1);
        sender.send(Some("active".into())).unwrap();
        assert_eq!(
            wait_for_answer(&receiver, &AtomicBool::new(false)).as_deref(),
            Some("active")
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "run scripts/check-ssh-prompts.sh inside isolated Linux namespaces"]
    fn openssh_encrypted_identity() {
        use crate::modules::harness::ssh_askpass::Askpass;
        use std::process::{Command, Stdio};
        use std::sync::atomic::{AtomicUsize, Ordering};

        let desktop = std::env::var_os("VOKTTY_FIXTURE_DESKTOP").unwrap();
        let (entered, waiting) = std::sync::mpsc::channel();
        let (sender, receiver) = std::sync::mpsc::sync_channel(1);
        let interrupted = Askpass::start_cancellable(move |_, _, stopped| {
            entered.send(()).unwrap();
            wait_for_answer(&receiver, stopped)
        })
        .unwrap();
        let mut ssh = Command::new("ssh");
        interrupted.configure(&mut ssh).unwrap();
        let mut child = ssh
            .env("SSH_ASKPASS", &desktop)
            .args(["-F", "/run/ssh-client", "-T", "127.0.0.1", "true"])
            .stdin(Stdio::null())
            .spawn()
            .unwrap();
        waiting.recv_timeout(Duration::from_secs(5)).unwrap();
        interrupted
            .close_with_timeout(Duration::from_secs(2))
            .unwrap();
        assert!(sender.try_send(Some("late".into())).is_err());
        assert!(!child.wait().unwrap().success());

        let run = |host: &str, cancel: bool, agent: bool, stored: bool| {
            let owner = Arc::new(BootstrapAuth::default());
            let attempts = owner.attempts.clone();
            let credentials =
                SavedCredentials::for_connection(&super::super::RemoteSshConnection {
                    host: host.into(),
                    identity_file: Some("/tmp/fixture/client".into()),
                    passphrase: stored.then(|| "fixture-only".into()),
                    ..Default::default()
                });
            let mode = Interaction::Bootstrap(Arc::downgrade(&owner));
            let count = Arc::new(AtomicUsize::new(0));
            let calls = count.clone();
            let bridge = Askpass::start(move |message, confirm| {
                mode.answer(&message, confirm, || {
                    if let Some(value) =
                        attempts
                            .lock()
                            .unwrap()
                            .saved(&message, confirm, &credentials)
                    {
                        return Some(value);
                    }
                    calls.fetch_add(1, Ordering::SeqCst);
                    let value = if message.contains("/tmp/fixture/relay") {
                        "relay-only"
                    } else {
                        "fixture-only"
                    };
                    (!confirm && !cancel).then(|| value.to_owned())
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
            let expected = usize::from(!agent && !stored) + usize::from(host == "target");
            assert_eq!(count.load(Ordering::SeqCst), expected);
            bridge.close_with_timeout(Duration::from_secs(2)).unwrap();
        };
        run("127.0.0.1", true, false, false);
        run("127.0.0.1", false, false, false);
        run("127.0.0.2", false, false, true);
        run("target", false, false, true);
        run("target", false, false, false);
        run("127.0.0.1", false, false, false);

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
        run("127.0.0.1", false, true, false);
    }

    #[test]
    fn ambiguous_routes_and_truncated_key_paths_require_interaction() {
        let profile = super::super::RemoteSshConnection {
            host: "target".into(),
            user: Some("alice".into()),
            password: Some("pw".into()),
            extra_args: Some("-J alice@target:2222".into()),
            identity_file: Some("x".repeat(100)),
            passphrase: Some("key".into()),
            ..Default::default()
        };
        let credentials = SavedCredentials::for_connection(&profile);
        assert!(credentials.password.is_none());
        assert!(credentials.passphrase.is_none());
        let auth = BootstrapAuth::default();
        let question = format!("Enter passphrase for key '{}': ", "x".repeat(100));
        auth.answer(&question, false, || Some("first".into()));
        auth.next_process();
        assert_eq!(auth.answer(&question, false, || None), None);
    }

    #[test]
    fn saved_answers_are_tried_once_per_process_and_never_approve_host_keys() {
        let auth = BootstrapAuth::default();
        let credentials = SavedCredentials::for_connection(&super::super::RemoteSshConnection {
            host: "target".into(),
            user: Some("alice".into()),
            identity_file: Some("test".into()),
            passphrase: Some("key".into()),
            password: Some("pw".into()),
            ..Default::default()
        });
        const PASSWORD: &str = "alice@target's password: ";
        let saved = |message, confirm| {
            auth.attempts
                .lock()
                .unwrap()
                .saved(message, confirm, &credentials)
        };
        for message in [
            "alice@relay's password: ",
            "bob@target's password: ",
            "Password:",
            "Enter alice@target's new password: ",
            "Enter passphrase for key 'other': ",
        ] {
            assert_eq!(saved(message, false), None);
        }
        assert_eq!(saved(KEY, true), None);
        assert_eq!(saved(KEY, false).as_deref(), Some("key"));
        assert_eq!(saved(KEY, false), None);
        assert_eq!(saved(PASSWORD, false).as_deref(), Some("pw"));
        auth.next_process();
        assert_eq!(saved(PASSWORD, false).as_deref(), Some("pw"));
        assert_eq!(saved(PASSWORD, false), None);
        auth.next_process();
        assert_eq!(saved(PASSWORD, false), None);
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
    fn jump_and_destination_keep_separate_answers_across_bootstrap_processes() {
        let auth = BootstrapAuth::default();
        let relay = "Enter passphrase for key 'relay': ";
        auth.answer(relay, false, || Some("first".into()));
        auth.answer(KEY, false, || Some("target".into()));
        auth.next_process();
        assert_eq!(
            auth.answer(relay, false, || panic!()).as_deref(),
            Some("first")
        );
        auth.answer(relay, false, || Some("corrected".into()));
        assert_eq!(
            auth.answer(KEY, false, || panic!()).as_deref(),
            Some("target")
        );
        auth.next_process();
        assert_eq!(
            auth.answer(relay, false, || panic!()).as_deref(),
            Some("corrected")
        );
        assert_eq!(
            auth.answer(KEY, false, || panic!()).as_deref(),
            Some("target")
        );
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
        assert_eq!(auth.answer("Cancel", false, || None), None);
        auth.next_process();
        assert_eq!(auth.answer(KEY, false, || panic!()), None);
        assert_eq!(
            Interaction::Background.answer(KEY, false, || panic!()),
            None
        );
    }
}
