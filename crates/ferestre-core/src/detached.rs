//! Programs that go on without the one that started them.

use std::os::unix::process::CommandExt;
use std::process::Command;

/// Start `command` with the three standard streams and none of the other files
/// that are open here.
///
/// What a program inherits stays open for as long as it runs. The AppImage
/// runtime leaves such a file, and its image stays mounted for as long.
///
/// They are marked close-on-exec rather than closed: one of them is the pipe
/// through which `spawn` learns that exec failed, and closing it turns a
/// missing or unrunnable executable into a child that aborts and a spawn that
/// "worked".
pub fn without_our_files(command: &mut Command) -> &mut Command {
    // Safety: async-signal-safe system calls only, between fork and exec.
    unsafe {
        command.pre_exec(|| {
            let cloexec = libc::CLOSE_RANGE_CLOEXEC as libc::c_uint;
            if libc::syscall(libc::SYS_close_range, 3u32, u32::MAX, cloexec) != 0 {
                // Before Linux 5.11: one descriptor at a time, up to the limit.
                let mut limit: libc::rlimit = std::mem::zeroed();
                let top = if libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) == 0 {
                    limit.rlim_cur.min(1 << 20) as libc::c_int
                } else {
                    1024
                };
                for fd in 3..top {
                    let flags = libc::fcntl(fd, libc::F_GETFD);
                    if flags >= 0 && flags & libc::FD_CLOEXEC == 0 {
                        libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC);
                    }
                }
            }
            Ok(())
        })
    }
}
