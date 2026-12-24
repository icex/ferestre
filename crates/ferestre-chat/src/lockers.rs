//! Screen lockers that tell nobody.
//!
//! On Wayland a program cannot see that another one has locked the screen, and
//! swaylock, hyprlock and others say so to neither logind nor the desktop. They
//! run only for as long as the screen is locked, so their process is the sign.

use std::os::unix::ffi::OsStrExt;
use std::path::Path;

/// As the kernel has the names, which is up to 15 bytes.
const PROGRAMS: [&str; 12] = [
    "swaylock",
    "swaylock-plugin",
    "hyprlock",
    "gtklock",
    "waylock",
    "i3lock",
    "slock",
    "xsecurelock",
    "xlock",
    "xtrlock",
    "physlock",
    // XScreenSaver's part that draws, there only while it is on.
    "xscreensaver-gf",
];

/// Whether this user runs one of them. `proc` is `/proc`.
pub fn is_there(proc: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(proc) else {
        return false;
    };
    entries.flatten().any(|entry| {
        let is_process = entry.file_name().as_bytes()[0].is_ascii_digit();
        is_process && is_locker(&entry.path())
    })
}

fn is_locker(process: &Path) -> bool {
    let Ok(name) = std::fs::read(process.join("comm")) else {
        return false;
    };
    let name = String::from_utf8_lossy(&name);
    PROGRAMS.contains(&plain(name.trim_end())) && is_ours(process)
}

/// NixOS starts programs through a wrapper, and calls the program itself
/// `.swaylock-wrapped`.
fn plain(name: &str) -> &str {
    match name.strip_prefix('.') {
        Some(name) => name.rsplit_once("-w").map_or(name, |(name, _)| name),
        None => name,
    }
}

/// Another user's session on this computer can be locked while this one is in
/// use. A process that has ended can stay in the list for a while.
fn is_ours(process: &Path) -> bool {
    let Ok(status) = std::fs::read_to_string(process.join("status")) else {
        return false;
    };
    let field = |name: &str| {
        let line = status.lines().find_map(|line| line.strip_prefix(name))?;
        line.split_ascii_whitespace().next()
    };
    let user = unsafe { libc::getuid() }.to_string();
    field("Uid:") == Some(user.as_str()) && !matches!(field("State:"), None | Some("Z" | "X"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_locker_of_this_user_that_runs_counts() {
        let proc = std::env::temp_dir().join(format!("chat-lockers-{}", std::process::id()));
        let user = unsafe { libc::getuid() };
        let process = |pid: &str, name: &str, state: &str, user: u32| {
            let folder = proc.join(pid);
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join("comm"), format!("{name}\n")).unwrap();
            let status = format!("Name:\t{name}\nState:\t{state}\nUid:\t{user}\t0\t0\t0\n");
            std::fs::write(folder.join("status"), status).unwrap();
        };
        process("1", "systemd", "S (sleeping)", user);
        process("20", "swaylock-watch", "S (sleeping)", user);
        process("21", "swaylock", "S (sleeping)", user + 1);
        process("22", "swaylock", "Z (zombie)", user);
        std::fs::create_dir_all(proc.join("self")).unwrap();
        std::fs::write(proc.join("self/comm"), "swaylock\n").unwrap();
        assert!(!is_there(&proc));
        for name in ["swaylock", ".swaylock-wrapp", "xscreensaver-gf", "i3lock"] {
            process("30", name, "S (sleeping)", user);
            assert!(is_there(&proc), "{name}");
        }
        process("30", "bash", "S (sleeping)", user);
        assert!(!is_there(&proc));
        std::fs::remove_dir_all(&proc).unwrap();
        assert!(!is_there(&proc));
    }

    #[test]
    fn the_names_are_as_short_as_the_kernels() {
        assert!(PROGRAMS.iter().all(|name| name.len() <= 15));
    }
}
