//! The in-game bar's chat, as the rest of Ferestre needs it: where its program
//! is, and how it ends and forgets a Player. The bar itself runs it.

use super::trigger::{request_end_chat, ChatEnd};
use super::*;
use std::process::{Command, Stdio};

/// Names another program, for a test or a package.
const PROGRAM_VAR: &str = "FERESTRE_CHAT";
const PROGRAM: &str = "ferestre-chat";
/// What `ferestre-chat --forget-player` ends with while that chat is open.
const IN_USE: i32 = 3;
/// How long an open chat may take to go. The bar ends it by force after three
/// seconds.
const ENDS_WITHIN: Duration = Duration::from_secs(8);
const LOOK_EVERY: Duration = Duration::from_millis(200);

/// The program beside this one.
pub fn program() -> PathBuf {
    if let Some(path) = std::env::var_os(PROGRAM_VAR) {
        return path.into();
    }
    std::env::current_exe()
        .map(|exe| exe.with_file_name(PROGRAM))
        .ok()
        .filter(|path| path.is_file())
        .unwrap_or_else(|| PROGRAM.into())
}

/// Has the running bar end its chat, and a call in it. Without a running bar
/// there is none.
pub fn end(runtime_dir: &Path, why: ChatEnd) -> std::io::Result<()> {
    match request_end_chat(runtime_dir, why) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

/// For a Player who signs out: ends the chat, and deletes what `program` keeps
/// for them, which is the sign-ins on its sites and which of those may use the
/// microphone. Without a Player it is what games without one share. This waits
/// until it is done, or says why it is not.
pub fn forget(
    runtime_dir: Option<&Path>,
    program: &Path,
    player: Option<&str>,
) -> Result<(), String> {
    forget_within(runtime_dir, program, player, ENDS_WITHIN)
}

fn forget_within(
    runtime_dir: Option<&Path>,
    program: &Path,
    player: Option<&str>,
    limit: Duration,
) -> Result<(), String> {
    let why = ChatEnd::SignedOut {
        player: player.map(str::to_string),
    };
    // If the bar does not answer, the chat may still not be open.
    if let Some(Err(error)) = runtime_dir.map(|dir| end(dir, why)) {
        eprintln!("the in-game bar did not close Discord: {error}");
    }
    let deadline = Instant::now() + limit;
    loop {
        let done = Command::new(program)
            .args(["--forget-player", player.unwrap_or("none")])
            .stdin(Stdio::null())
            .output();
        let done = match done {
            // This Ferestre comes without the chat.
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(format!("{}: {error}", program.display())),
            Ok(done) => done,
        };
        if done.status.success() {
            return Ok(());
        }
        if done.status.code() != Some(IN_USE) || Instant::now() >= deadline {
            let said = String::from_utf8_lossy(&done.stderr);
            let said = said.lines().last().unwrap_or_default().trim();
            return Err(if said.is_empty() {
                format!("{} ended with {}", program.display(), done.status)
            } else {
                said.into()
            });
        }
        std::thread::sleep(LOOK_EVERY);
    }
}

/// Whether it keeps anything for a Player with a name, in Ferestre's state
/// directory.
pub fn has_players(state_dir: &Path) -> bool {
    let kept = std::fs::read_dir(state_dir.join("chat"));
    let mut names = kept.into_iter().flatten().flatten();
    names.any(|kept| (kept.file_name().to_str()).is_some_and(crate::accounts::valid_profile_id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;
    use std::os::unix::fs::PermissionsExt;

    /// A stand-in that writes down its arguments and then does this.
    fn chat(dir: &Path, then: &str) -> PathBuf {
        let file = dir.join("chat");
        let calls = dir.join("calls");
        let text = format!("#!/bin/sh\necho \"$*\" >>'{}'\n{then}\n", calls.display());
        // Written by another process: a test that forks meanwhile would keep
        // it open for writing, and then it does not start.
        let done = Command::new("sh")
            .args(["-c", "printf %s \"$1\" >\"$0\""])
            .args([file.as_os_str(), OsStr::new(&text)])
            .status()
            .unwrap();
        assert!(done.success());
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        file
    }

    fn calls(dir: &Path) -> Vec<String> {
        let calls = std::fs::read_to_string(dir.join("calls")).unwrap_or_default();
        calls.lines().map(str::to_string).collect()
    }

    #[test]
    fn it_is_known_whether_anybody_with_a_name_has_a_chat() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!has_players(dir.path()));
        for (name, has) in [("no-player", false), (&"ab".repeat(16), true)] {
            std::fs::create_dir_all(dir.path().join("chat").join(name)).unwrap();
            assert_eq!(has_players(dir.path()), has, "{name}");
        }
    }

    #[test]
    fn an_open_chat_is_ended_first_and_then_forgotten() {
        let dir = tempfile::tempdir().unwrap();
        let ended = dir.path().join("ended");
        let mark = ended.clone();
        let _commands = trigger::Commands::listen(
            dir.path(),
            |_| panic!("nobody asked for the bar"),
            move |why| std::fs::write(&mark, format!("{why:?}")).unwrap(),
            || None,
        )
        .unwrap();
        // It is still there the first time.
        let program = chat(
            dir.path(),
            &format!(
                "[ -e '{0}' ] || exit 1\n[ $(wc -l <'{1}') -gt 1 ] || exit 3",
                ended.display(),
                dir.path().join("calls").display()
            ),
        );
        assert_eq!(forget(Some(dir.path()), &program, Some("ab12")), Ok(()));
        assert_eq!(
            std::fs::read_to_string(&ended).unwrap(),
            r#"SignedOut { player: Some("ab12") }"#
        );
        assert_eq!(calls(dir.path()), ["--forget-player ab12"; 2]);
    }

    #[test]
    fn without_a_bar_or_a_player_it_still_deletes() {
        let dir = tempfile::tempdir().unwrap();
        let program = chat(dir.path(), "exit 0");
        assert_eq!(forget(Some(dir.path()), &program, None), Ok(()));
        assert_eq!(forget(None, &program, Some("ab12")), Ok(()));
        assert_eq!(
            calls(dir.path()),
            ["--forget-player none", "--forget-player ab12"]
        );
        // A Ferestre without the chat has nothing to forget.
        assert_eq!(forget(None, &dir.path().join("missing"), None), Ok(()));
    }

    #[test]
    fn it_says_why_something_is_left() {
        let dir = tempfile::tempdir().unwrap();
        let why = |then: &str| {
            let program = chat(dir.path(), then);
            forget_within(None, &program, None, Duration::from_millis(300)).unwrap_err()
        };
        assert_eq!(
            why("echo 'The disk is full' >&2; exit 1"),
            "The disk is full"
        );
        assert_eq!(why("echo 'It is open' >&2; exit 3"), "It is open");
        assert!(calls(dir.path()).len() > 2, "that one was tried again");
        assert!(why("exit 1").ends_with("exit status: 1"));
    }
}
