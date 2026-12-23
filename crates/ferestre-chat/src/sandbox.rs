//! Whether WebKit's sandbox holds. WebKit goes on without one in places where
//! it thinks that none can work, and ends the program where one fails.

use std::path::Path;
use std::process::{Command, Stdio};

/// The line on the pipe to the parent while the sandbox is being tried.
pub const TRYING: &str = "sandbox";

/// What WebKit calls the process that runs a page, as the kernel cuts it off.
const PAGE: &str = "WebKitWebProces";

/// Whether at least one page's process came from this one, and all of them
/// have process numbers of their own and a filter on what they may ask the
/// kernel for.
pub fn holds() -> bool {
    let status = |process: &str| std::fs::read_to_string(format!("/proc/{process}/status"));
    let Ok(own) = status("self") else {
        return false;
    };
    let pages: Vec<_> = crate::capture::descendants()
        .iter()
        .filter_map(|process| status(&process.to_string()).ok())
        .filter(|status| field(status, "Name") == Some(PAGE))
        .collect();
    !pages.is_empty() && pages.iter().all(|page| is_inside(page, &own))
}

fn field<'a>(status: &'a str, name: &str) -> Option<&'a str> {
    status
        .lines()
        .find_map(|line| line.strip_prefix(name)?.strip_prefix(':'))
        .map(str::trim)
}

/// From the two processes' `/proc/<number>/status`.
fn is_inside(page: &str, own: &str) -> bool {
    let levels = |status| field(status, "NSpid").map(|ids| ids.split_whitespace().count());
    let deeper = matches!((levels(page), levels(own)), (Some(page), Some(own)) if page > own);
    deeper && field(page, "Seccomp") == Some("2") && field(page, "NoNewPrivs") == Some("1")
}

/// Why there is no sandbox, for the player.
pub fn missing() -> String {
    let found = |tool: &str| {
        let path = std::env::var_os("PATH").unwrap_or_default();
        std::env::split_paths(&path)
            .chain(["/usr/bin".into()])
            .any(|directory| is_program(&directory.join(tool)))
    };
    for (tool, name) in [
        ("bwrap", "Bubblewrap"),
        ("xdg-dbus-proxy", "xdg-dbus-proxy"),
    ] {
        if !found(tool) {
            return format!(
                "{name} is not installed. The chat needs it to keep websites in a sandbox."
            );
        }
    }
    let works = Command::new("bwrap")
        .args(["--unshare-pid", "--ro-bind", "/", "/", "--proc", "/proc"])
        .args(["--dev", "/dev", "true"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success());
    let why = if works {
        "WebKit's sandbox does not start"
    } else {
        "This system does not let Bubblewrap make a sandbox"
    };
    format!("{why}. The chat does not open websites without one.")
}

fn is_program(file: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(file).is_ok_and(|it| it.is_file() && it.permissions().mode() & 0o111 != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tells_a_process_in_the_sandbox() {
        let own = "Name:\tferestre-chat-v\nNSpid:\t410\nNoNewPrivs:\t0\nSeccomp:\t0\n";
        let page = "Name:\tWebKitWebProces\nNSpid:\t420\t2\nNoNewPrivs:\t1\nSeccomp:\t2\n";
        assert!(is_inside(page, own));
        // In a container the window itself has two numbers and a filter.
        let contained = "NSpid:\t410\t9\nNoNewPrivs:\t0\nSeccomp:\t2\n";
        assert!(!is_inside(page, contained));
        assert!(!is_inside(&page.replace("420\t2", "420"), own));
        assert!(!is_inside(&page.replace("Seccomp:\t2", "Seccomp:\t0"), own));
        assert!(!is_inside("", own));
        assert_eq!(field(page, "Name"), Some(PAGE));
    }

    #[test]
    fn a_process_without_pages_has_no_sandbox() {
        assert!(!holds());
    }
}
