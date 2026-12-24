//! Who is being signed out right now, for the bar of the same login.
//!
//! The client still answers for an account while it signs it out. A bar that
//! starts meanwhile, or that gets a new game, would read that account's lists
//! again and keep them. So the window holds a lock on a file from before the
//! sign-out until it has ended or failed, and the file says whose it is. The
//! kernel lets go of the lock if the window dies.
//!
//! ```text
//! signing-out     the account's profile ID, or nothing if the window cannot
//!                 name it. Counts only while somebody holds a lock on it
//! ```

use super::*;
use std::fs::File;
use std::os::unix::process::CommandExt;
use std::process::Command;

const FILE: &str = "signing-out";
/// The bar looks at the lock for an instant each time.
const LOCK_WITHIN: Duration = Duration::from_secs(1);

fn open(path: &Path) -> std::io::Result<File> {
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
}

fn flock(file: &File, operation: libc::c_int) -> std::io::Result<()> {
    // Safety: a plain flock on a descriptor owned here.
    match unsafe { libc::flock(file.as_raw_fd(), operation) } {
        0 => Ok(()),
        _ => Err(std::io::Error::last_os_error()),
    }
}

/// The window's end. Dropping it is not the end of the sign-out if the client
/// has it too: see [`SigningOut::share`].
pub struct SigningOut {
    file: File,
}

impl SigningOut {
    /// This account is about to sign out. Without one it may be anybody.
    pub fn begin(runtime_dir: &Path, player: Option<&str>) -> std::io::Result<SigningOut> {
        let mut file = open(&private_root(runtime_dir)?.join(FILE))?;
        let end = Instant::now() + LOCK_WITHIN;
        while let Err(error) = flock(&file, libc::LOCK_EX | libc::LOCK_NB) {
            if Instant::now() >= end {
                return Err(error);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        // Until the name is written it may be anybody.
        file.set_len(0)?;
        file.write_all(player.unwrap_or_default().as_bytes())?;
        Ok(SigningOut { file })
    }

    /// The client that signs the account out holds the lock as well, as it goes
    /// on without a window that is closed meanwhile.
    pub fn share(&self, client: &mut Command) {
        let file = self.file.as_raw_fd();
        // Safety: fcntl is allowed between fork and exec, and the descriptor
        // is open in the new process whatever happens to it here later.
        unsafe {
            client.pre_exec(move || match libc::fcntl(file, libc::F_SETFD, 0) {
                -1 => Err(std::io::Error::last_os_error()),
                _ => Ok(()),
            });
        }
    }

    /// The client has signed the account out, or could not.
    pub fn end(self) {
        // For whoever else has it, too.
        let _ = flock(&self.file, libc::LOCK_UN);
    }
}

/// An account that is being signed out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Leaving(Option<String>);

impl Leaving {
    /// `None`: the window could not name the account.
    pub fn player(&self) -> Option<&str> {
        self.0.as_deref()
    }

    pub fn is(&self, player: &str) -> bool {
        self.player().is_none_or(|leaving| leaving == player)
    }
}

/// Who is being signed out in this login right now.
pub fn leaving(runtime_dir: &Path) -> Option<Leaving> {
    let mut file = open(&private_root(runtime_dir).ok()?.join(FILE)).ok()?;
    if flock(&file, libc::LOCK_SH | libc::LOCK_NB).is_ok() {
        return None;
    }
    let mut player = String::new();
    // Rather anybody than nobody.
    let _ = file.read_to_string(&mut player);
    Some(Leaving((!player.is_empty()).then_some(player)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Stdio;

    #[test]
    fn it_lasts_from_the_beginning_to_the_end() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        assert_eq!(leaving(dir), None);
        for (player, others) in [(Some("ab12"), false), (None, true), (Some("cd"), false)] {
            let signing_out = SigningOut::begin(dir, player).unwrap();
            let who = leaving(dir).unwrap();
            assert_eq!(who.player(), player);
            assert!(who.is(player.unwrap_or("ab12")));
            assert_eq!(who.is("ef34"), others);
            signing_out.end();
            assert_eq!(leaving(dir), None);
        }
    }

    #[test]
    fn it_ends_with_the_window_but_not_before_the_client() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        drop(SigningOut::begin(dir, Some("ab12")).unwrap());
        assert_eq!(leaving(dir), None);

        let client = |signing_out: &SigningOut| {
            let mut client = Command::new("cat");
            client.stdin(Stdio::piped()).stdout(Stdio::null());
            signing_out.share(&mut client);
            client.spawn().unwrap()
        };
        let signing_out = SigningOut::begin(dir, Some("ab12")).unwrap();
        let mut running = client(&signing_out);
        drop(signing_out);
        assert!(leaving(dir).unwrap().is("ab12"));
        drop(running.stdin.take());
        running.wait().unwrap();
        assert_eq!(leaving(dir), None);

        // A child that the client left behind does not keep it.
        let signing_out = SigningOut::begin(dir, Some("ab12")).unwrap();
        let mut running = client(&signing_out);
        signing_out.end();
        assert_eq!(leaving(dir), None);
        drop(running.stdin.take());
        running.wait().unwrap();
    }

    #[test]
    fn looking_does_not_keep_a_sign_out_from_beginning() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        let looked = flock_shared(dir);
        let release = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            drop(looked);
        });
        SigningOut::begin(dir, None).unwrap().end();
        release.join().unwrap();
    }

    fn flock_shared(dir: &Path) -> File {
        let file = open(&private_root(dir).unwrap().join(FILE)).unwrap();
        flock(&file, libc::LOCK_SH).unwrap();
        file
    }
}
