//! Where the key of a save is until the game comes back: on the disk, but only
//! the login's systemd can open it, on this computer and for this user. That uses
//! the computer's security chip where there is one.

use crate::store::Key;
use anyhow::{bail, ensure, Context, Result};
use ring::rand::{SecureRandom, SystemRandom};
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

/// The systemd that has it for a user who is not root.
const SINCE: u32 = 256;

pub fn new() -> Result<Key> {
    let mut key = Key::default();
    if SystemRandom::new().fill(&mut key).is_err() {
        bail!("the system gives no random numbers");
    }
    Ok(key)
}

/// What is said when it is not the key that is wrong.
pub const NO_ANSWER: &str = "the system's service for keys does not answer";

/// What is said when it is.
pub const NOT_READ: &str = "the key of the kept game cannot be read";

/// Whether this system can keep one. Tries it.
pub fn check() -> Result<()> {
    let key = new()?;
    let kept = seal("ferestre-check", &key)?;
    ensure!(
        opened("ferestre-check", &kept)? == key,
        "the key came back wrong"
    );
    Ok(())
}

pub fn seal(name: &str, key: &Key) -> Result<Vec<u8>> {
    creds("encrypt", name, key)
}

/// Says [`NO_ANSWER`] if another key could not be opened then either.
pub fn open(name: &str, sealed: &[u8]) -> Result<Key> {
    opened(name, sealed).or_else(|_| {
        check().context(NO_ANSWER)?;
        opened(name, sealed)
    })
}

fn opened(name: &str, sealed: &[u8]) -> Result<Key> {
    let key = creds("decrypt", name, sealed)?;
    key.try_into().ok().context("that is no key")
}

pub fn seal_to(path: &Path, name: &str, key: &Key) -> Result<()> {
    Ok(std::fs::write(path, seal(name, key)?)?)
}

fn creds(what: &str, name: &str, content: &[u8]) -> Result<Vec<u8>> {
    let mut command = Command::new("systemd-creds");
    // Nobody is asked for a password: then it is refused.
    command
        .args([
            "--user",
            "--no-ask-password",
            &format!("--name={name}"),
            what,
            "-",
            "-",
        ])
        .env_remove("LD_LIBRARY_PATH")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let why = || match what {
        "decrypt" => NOT_READ.to_string(),
        _ => format!("this system cannot keep a key for a user; it needs systemd {SINCE}"),
    };
    let mut child = command.spawn().with_context(why)?;
    let mut to = child.stdin.take().context("no input")?;
    let written = to.write_all(content);
    drop(to);
    let answer = child.wait_with_output()?;
    if !answer.status.success() || written.is_err() {
        let said = String::from_utf8_lossy(&answer.stderr);
        bail!("{} ({})", why(), said.trim());
    }
    Ok(answer.stdout)
}
