#![cfg(not(any(target_os = "android", target_os = "ios")))]

use std::cell::Cell;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};
use voktty_lib::modules::harness::ssh_askpass::Askpass;

const QUESTION: &str = r"Enter passphrase for key 'C:\Users\Test User\.ssh\id_ed25519': ";

fn ask(bridge: &Askpass) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_voktty"));
    bridge.configure(&mut command).unwrap();
    let mut child = command
        .env_remove("SSH_ASKPASS_PROMPT")
        .arg(QUESTION)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("Desktop did not exit in SSH askpass mode");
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
