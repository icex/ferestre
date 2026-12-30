//! Screen lockers that tell nobody.
//!
//! On Wayland a program cannot see that another one has locked the screen, and
//! swaylock, hyprlock and others say so to neither logind nor the desktop. They
//! run only for as long as the screen is locked, so their process is the sign.

use std::os::unix::ffi::OsStrExt;
use std::path::Path;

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
    "xscreensaver-gfx",
];
/// The kernel keeps this much of a name.
const NAME: usize = 15;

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
    is_known(name.trim_ascii_end()) && is_ours(process)
}

/// NixOS starts programs through a wrapper, and calls the program itself
/// `.swaylock-wrapped`.
fn is_known(name: &[u8]) -> bool {
    let is = |whole: &[u8]| name == &whole[..whole.len().min(NAME)];
    if name.starts_with(b".") {
        PROGRAMS
            .iter()
            .any(|p| is(format!(".{p}-wrapped").as_bytes()))
    } else {
        PROGRAMS.iter().any(|p| is(p.as_bytes()))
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
    // slock goes on as `nobody`, but in the login of whoever started it.
    let login = std::fs::read_to_string(process.join("loginuid"));
    let ours = field("Uid:") == Some(&user) || login.is_ok_and(|login| login.trim_end() == user);
    ours && !matches!(field("State:"), None | Some("Z" | "X"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_locker_of_this_user_that_runs_counts() {
        let proc = std::env::temp_dir().join(format!("chat-lockers-{}", std::process::id()));
        let user = unsafe { libc::getuid() };
        let process = |pid: &str, name: &str, state: &str, (user, login): (u32, u32)| {
            let folder = proc.join(pid);
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join("comm"), format!("{name}\n")).unwrap();
            let status = format!("Name:\t{name}\nState:\t{state}\nUid:\t{user}\t0\t0\t0\n");
            std::fs::write(folder.join("status"), status).unwrap();
            std::fs::write(folder.join("loginuid"), login.to_string()).unwrap();
        };
        // A process that no login started has none of its own.
        let (other, nobody, no_login) = (user + 1, 65534, u32::MAX);
        let (ours, theirs) = ((user, user), (other, other));
        process("1", "systemd", "S (sleeping)", ours);
        process("20", "swaylock-watch", "S (sleeping)", ours);
        process("21", "swaylock", "S (sleeping)", theirs);
        process("22", "swaylock", "Z (zombie)", ours);
        process("23", "slock", "S (sleeping)", (nobody, other));
        process("24", "slock", "S (sleeping)", (nobody, no_login));
        std::fs::create_dir_all(proc.join("self")).unwrap();
        std::fs::write(proc.join("self/comm"), "swaylock\n").unwrap();
        assert!(!is_there(&proc));
        for name in ["swaylock", "xscreensaver-gf", "i3lock"] {
            for whose in [ours, (user, no_login)] {
                process("30", name, "S (sleeping)", whose);
                assert!(is_there(&proc), "{name}");
            }
        }
        process("30", "bash", "S (sleeping)", ours);
        assert!(!is_there(&proc));
        process("30", "slock", "S (sleeping)", (nobody, user));
        assert!(is_there(&proc));
        std::fs::remove_dir_all(proc.join("30")).unwrap();
        assert!(!is_there(&proc));
        std::fs::remove_dir_all(&proc).unwrap();
        assert!(!is_there(&proc));
    }

    #[test]
    fn names_count_as_the_kernel_has_them() {
        for name in [
            "swaylock",
            "swaylock-plugin",
            "xscreensaver-gf",
            // NixOS's.
            ".swaylock-wrapp",
            ".swaylock-plugi",
            ".xscreensaver-g",
            ".slock-wrapped",
        ] {
            assert!(is_known(name.as_bytes()), "{name}");
        }
        for name in [
            "",
            ".",
            "swayloc",
            "swaylock-plugi",
            ".swaylock",
            ".swayidle-wrapp",
            "xscreensaver",
        ] {
            assert!(!is_known(name.as_bytes()), "{name}");
        }
    }
}
