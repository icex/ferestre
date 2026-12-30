//! `ferestre suspended | head`: whoever reads the list may stop before its end.

use std::os::unix::process::ExitStatusExt;
use std::process::{Command, Stdio};

#[test]
fn a_list_that_nobody_reads_ends_without_a_panic() {
    let home = std::env::temp_dir().join(format!("ferestre-closed-pipe-{}", std::process::id()));
    std::fs::create_dir_all(&home).unwrap();
    for args in [&["suspended"][..], &["--json", "suspended"]] {
        let (reader, writer) = std::io::pipe().unwrap();
        drop(reader);
        let done = Command::new(env!("CARGO_BIN_EXE_ferestre"))
            .args(args)
            .env_clear()
            .env("HOME", &home)
            .env("XDG_RUNTIME_DIR", &home)
            .env("PATH", "/usr/bin:/bin")
            .stdin(Stdio::null())
            .stdout(writer)
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
            .wait_with_output()
            .unwrap();
        let said = String::from_utf8_lossy(&done.stderr);
        assert_eq!(
            done.status.signal(),
            Some(libc::SIGPIPE),
            "{args:?}: {said}"
        );
        assert!(!said.contains("panicked"), "{args:?}: {said}");
    }
    std::fs::remove_dir_all(&home).unwrap();
}
