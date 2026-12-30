//! Running CRIU in a room, and what it asks on the way.

use crate::room::{own, seen};
use crate::sys::done;
use anyhow::{bail, Context, Result};
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// The programs that are needed. Each is a file of its own beside Ferestre's.
#[derive(Debug, Clone)]
pub struct Tools {
    pub room: PathBuf,
    pub criu: PathBuf,
}

/// Longer than any game takes, on any disk that is not broken.
const ENDS_WITHIN: Duration = Duration::from_secs(600);
/// In the room.
const DIR: &str = "criu";
const HOOK: &str = "hook";
pub const COMMON: [&str; 10] = [
    "--unprivileged",
    "--stream",
    "--shell-job",
    "--tcp-close",
    "--ext-unix-sk",
    "--file-locks",
    "--manage-cgroups=ignore",
    "--ghost-limit=1G",
    "-v2",
    "--log-file=log",
];

/// A folder that gets CRIU's logs, in full, for tests.
const LOGS: &str = "FERESTRE_CRIU_LOGS";

/// CRIU's folder in the room of process `first`, new, with what it connects to.
pub struct Desk {
    first: i32,
    dir: PathBuf,
    hook: UnixListener,
    pub streams: UnixListener,
}

impl Desk {
    pub fn new(first: i32, streams: &str) -> Result<Desk> {
        let dir = seen(first, own(DIR));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir(&dir)?;
        // CRIU starts this file itself, so it needs no shell.
        let script = dir.join("action");
        std::fs::write(&script, format!("#!{} {HOOK}\n", own("program").display()))?;
        std::fs::set_permissions(&script, PermissionsExt::from_mode(0o700))?;
        let listen = |name: &str| -> Result<UnixListener> {
            // By a short name: that of a socket has a limit.
            let folder = File::open(&dir)?;
            let path = format!("/proc/self/fd/{}/{name}", folder.as_raw_fd());
            let listener = UnixListener::bind(path)?;
            listener.set_nonblocking(true)?;
            Ok(listener)
        };
        Ok(Desk {
            first,
            hook: listen("hook.sock")?,
            streams: listen(streams)?,
            dir,
        })
    }

    pub fn file(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    /// Run it. `asked` hears the names of its steps and says whether to go on, and
    /// `idle` is called now and then. Returns whether it did its work.
    pub fn run(
        &self,
        tools: &Tools,
        what: &str,
        options: &[String],
        mut asked: impl FnMut(&str) -> bool,
        mut idle: impl FnMut() -> Result<()>,
    ) -> Result<bool> {
        let program = File::open(&tools.criu).context("CRIU is not there")?;
        let fd = program.as_raw_fd();
        let mut command = Command::new(&tools.room);
        command
            .args(["enter", "--rights", &self.first.to_string(), "--"])
            .arg(format!("/proc/self/fd/{fd}"))
            .arg(what)
            .args(["-D".into(), own(DIR)])
            .arg("--action-script")
            .arg(own(DIR).join("action"))
            .args(COMMON)
            .args(options)
            .args(std::env::var_os(LOGS).map(|_| "-v4"))
            .env_clear()
            .envs([
                ("PATH", "/usr/bin:/bin"),
                // From the patches: what a rights message holds, 32-bit code in
                // 64-bit processes, and connections to programs that do not come
                // along.
                ("CRIU_NO_RIGHTS_ON_THE_WAY", "1"),
                ("CRIU_WINE_WOW64", "1"),
                ("CRIU_ENDS_OUTSIDE", "1"),
            ])
            .current_dir("/")
            .stdin(Stdio::null())
            .stdout(Stdio::null());
        // Safety: these may be called between fork and exec.
        unsafe {
            command.pre_exec(move || {
                done(libc::fcntl(fd, libc::F_SETFD, 0))?;
                // It keeps its own files above all that the game has.
                let mut most: libc::rlimit = std::mem::zeroed();
                done(libc::getrlimit(libc::RLIMIT_NOFILE, &mut most))?;
                most.rlim_cur = most.rlim_max;
                done(libc::setrlimit(libc::RLIMIT_NOFILE, &most)).map(drop)
            })
        };
        let mut child = command.spawn().context("starting CRIU")?;
        let by = Instant::now() + ENDS_WITHIN;
        let mut work = || -> Result<bool> {
            loop {
                if let Ok((mut from, _)) = self.hook.accept() {
                    from.set_nonblocking(false)?;
                    let mut step = [0; 64];
                    let size = from.read(&mut step)?;
                    let step = String::from_utf8_lossy(&step[..size]).into_owned();
                    from.write_all(if asked(&step) { b"y" } else { b"n" })?;
                }
                idle()?;
                if let Some(status) = child.try_wait()? {
                    return Ok(status.success());
                }
                if Instant::now() > by {
                    bail!("it took too long");
                }
                crate::sys::readable(&self.hook, 20);
            }
        };
        let done = work();
        if done.is_err() {
            // Its own process is in the room, below this one.
            let _ = child.kill();
            let _ = child.wait();
        }
        done
    }

    /// What it says went wrong.
    pub fn log(&self) -> String {
        std::fs::read_to_string(self.file("log")).unwrap_or_default()
    }

    pub fn errors(&self) -> String {
        let log = self.log();
        let errors: Vec<&str> = log.lines().filter(|line| line.contains("Error")).collect();
        errors.join("; ")
    }

    pub fn clear(&self) {
        // For whoever looks for a fault in it.
        if let Some(to) = std::env::var_os(LOGS) {
            let name = format!("criu-{}", self.log().lines().count());
            let _ = std::fs::copy(self.file("log"), Path::new(&to).join(name));
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// CRIU's action script: pass on what it is about to do, and the answer. True if
/// it may.
pub fn hook(script: &Path) -> Result<bool> {
    let step = std::env::var("CRTOOLS_SCRIPT_ACTION")?;
    let mut to = UnixStream::connect(script.with_file_name("hook.sock"))?;
    to.write_all(step.as_bytes())?;
    let mut answer = [0];
    to.read_exact(&mut answer)?;
    Ok(answer == *b"y")
}

/// Take a connection if there is one.
pub fn accept(from: &UnixListener) -> Result<Option<UnixStream>> {
    match from.accept() {
        Ok((stream, _)) => {
            stream.set_nonblocking(false)?;
            Ok(Some(stream))
        }
        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => Ok(None),
        Err(error) => Err(error.into()),
    }
}
