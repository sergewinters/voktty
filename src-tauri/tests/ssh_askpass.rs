#![cfg(not(any(target_os = "android", target_os = "ios")))]

use std::cell::Cell;
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use voktty_lib::modules::harness::ssh_askpass::Askpass;

const QUESTION: &str = r"Enter passphrase for key 'C:\Users\Test User\.ssh\id_ed25519': ";

fn ask(bridge: &Askpass) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_voktty"));
    bridge.configure(&mut command).unwrap();
    command.arg(QUESTION);
    run(command)
}

fn run(mut command: Command) -> Output {
    let mut child = command
        .env_remove("SSH_ASKPASS_PROMPT")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("SSH askpass test process timed out");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    child.wait_with_output().unwrap()
}

#[test]
fn desktop_askpass_delivers_one_utf8_line_and_does_not_replay_after_cancel() {
    let calls = Cell::new(0);
    let bridge = Askpass::start(move |question, confirm| {
        assert_eq!(question, QUESTION);
        assert!(!confirm);
        match calls.replace(calls.get() + 1) {
            0 => Some("fixture á with spaces".to_owned()),
            1 => None,
            2 => Some("retry".to_owned()),
            _ => panic!("Unexpected extra SSH prompt"),
        }
    })
    .unwrap();

    let first = ask(&bridge);
    assert!(first.status.success());
    assert_eq!(first.stdout, "fixture á with spaces\n".as_bytes());
    let cancelled = ask(&bridge);
    assert_eq!(cancelled.status.code(), Some(1));
    assert!(cancelled.stdout.is_empty());
    let retry = ask(&bridge);
    assert!(retry.status.success());
    assert_eq!(retry.stdout, b"retry\n");
    bridge.close_with_timeout(Duration::from_secs(2)).unwrap();
}

#[test]
#[ignore = "requires OpenSSH ssh-keygen with SSH_ASKPASS_REQUIRE support"]
fn openssh_unlocks_a_disposable_key_through_desktop_askpass() {
    let dir = tempfile::tempdir().unwrap();
    let key = dir.path().join("test identity");
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let bridge = Askpass::start(move |_, confirm| {
        assert!(!confirm);
        match count.fetch_add(1, Ordering::SeqCst) {
            0 | 1 | 4 => Some("fixture á with spaces".to_owned()),
            2 => Some("incorrect".to_owned()),
            3 => None,
            _ => panic!("Unexpected extra SSH prompt"),
        }
    })
    .unwrap();
    let keygen = |args: &[&str]| {
        let mut command = Command::new("ssh-keygen");
        bridge.configure(&mut command).unwrap();
        // configure() normally runs inside the desktop, not the test runner.
        command
            .env("SSH_ASKPASS", env!("CARGO_BIN_EXE_voktty"))
            .args(args)
            .arg("-f")
            .arg(&key);
        run(command)
    };

    assert!(keygen(&["-q", "-t", "ed25519", "-C", "fixture"])
        .status
        .success());
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    for expected in [3, 4] {
        let rejected = keygen(&["-y"]);
        assert!(!rejected.status.success());
        assert!(rejected.stdout.is_empty());
        assert_eq!(calls.load(Ordering::SeqCst), expected);
    }
    let retry = keygen(&["-y"]);
    assert!(retry.status.success());
    assert_eq!(calls.load(Ordering::SeqCst), 5);
    let public = std::fs::read_to_string(key.with_extension("pub")).unwrap();
    let derived = String::from_utf8(retry.stdout).unwrap();
    assert!(derived
        .split_whitespace()
        .take(2)
        .eq(public.split_whitespace().take(2)));
    bridge.close_with_timeout(Duration::from_secs(2)).unwrap();
}
