//! Calls to the kernel that the standard library has no words for.

use anyhow::{Context, Result};
use std::ffi::CString;
use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::path::Path;

pub fn done(answer: impl Into<i64>) -> io::Result<i64> {
    match answer.into() {
        -1 => Err(io::Error::last_os_error()),
        answer => Ok(answer),
    }
}

pub fn c(path: impl AsRef<Path>) -> Result<CString> {
    Ok(CString::new(path.as_ref().as_os_str().as_encoded_bytes())?)
}

pub fn mount(
    from: impl AsRef<Path>,
    to: impl AsRef<Path>,
    kind: &str,
    flags: libc::c_ulong,
    options: &str,
) -> Result<()> {
    let (source, target) = (c(&from)?, c(&to)?);
    let (kind, data) = (CString::new(kind)?, CString::new(options)?);
    // Safety: four strings that end with a zero and outlive the call.
    done(unsafe {
        libc::mount(
            source.as_ptr(),
            target.as_ptr(),
            kind.as_ptr(),
            flags,
            data.as_ptr().cast(),
        )
    })
    .with_context(|| format!("mounting {}", to.as_ref().display()))?;
    Ok(())
}

/// Show `from`, with what is mounted below it, at `to` as well.
pub fn bind(from: impl AsRef<Path>, to: impl AsRef<Path>) -> Result<()> {
    mount(from, to, "", libc::MS_BIND | libc::MS_REC, "")
}

/// Let nobody write to what is mounted at `path`. Its other flags stay.
pub fn only_read(path: impl AsRef<Path>) -> Result<()> {
    let path = c(path)?;
    // Safety: a string that ends with a zero, and a structure with its size.
    unsafe {
        let mut flags: libc::mount_attr = std::mem::zeroed();
        flags.attr_set = libc::MOUNT_ATTR_RDONLY;
        let size = std::mem::size_of_val(&flags);
        let (at, call) = (libc::AT_FDCWD, libc::SYS_mount_setattr);
        done(libc::syscall(call, at, path.as_ptr(), 0, &flags, size))?;
    }
    Ok(())
}

/// A descriptor of `path` that only names it.
pub fn name_of(path: impl AsRef<Path>) -> Result<OwnedFd> {
    let path = c(path)?;
    // Safety: a string that ends with a zero; the descriptor is new and ours.
    unsafe {
        let fd = done(libc::open(path.as_ptr(), libc::O_PATH | libc::O_CLOEXEC))?;
        Ok(OwnedFd::from_raw_fd(fd as RawFd))
    }
}

pub fn pipe() -> Result<(File, File)> {
    let mut ends = [0; 2];
    // Safety: room for two descriptors, which are new and ours.
    unsafe {
        done(libc::pipe2(ends.as_mut_ptr(), libc::O_CLOEXEC))?;
        Ok((File::from_raw_fd(ends[0]), File::from_raw_fd(ends[1])))
    }
}

/// `None` in the new process, which is alone: only for a program with one thread.
pub fn fork() -> Result<Option<i32>> {
    // Safety: whoever calls has no other thread whose locks could stay held.
    let pid = done(unsafe { libc::fork() }).context("starting a process")? as i32;
    Ok((pid != 0).then_some(pid))
}

pub fn fifo(path: &Path, mode: u32) -> Result<()> {
    let name = c(path)?;
    // Safety: a string that ends with a zero.
    done(unsafe { libc::mkfifo(name.as_ptr(), mode) })
        .with_context(|| format!("making {}", path.display()))?;
    Ok(())
}

pub fn signals(which: &[i32]) -> libc::sigset_t {
    // Safety: the set is written by sigemptyset before it is read.
    unsafe {
        let mut set = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        for signal in which {
            libc::sigaddset(&mut set, *signal);
        }
        set
    }
}

/// The exit code that a shell has for a process that ended like that.
pub fn exit_code(status: i32) -> i32 {
    if libc::WIFSIGNALED(status) {
        128 + libc::WTERMSIG(status)
    } else {
        libc::WEXITSTATUS(status)
    }
}

pub fn readable(fd: &impl AsRawFd, wait_ms: i32) -> bool {
    let mut poll = libc::pollfd {
        fd: fd.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    // Safety: one entry, which is ours.
    unsafe { libc::poll(&mut poll, 1, wait_ms) > 0 }
}

pub fn now(clock: libc::clockid_t) -> i64 {
    let mut at = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // Safety: the call only writes to `at`.
    unsafe { libc::clock_gettime(clock, &mut at) };
    at.tv_sec * 1_000_000_000 + at.tv_nsec
}
