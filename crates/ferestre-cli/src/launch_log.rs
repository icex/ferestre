//! A title's launch log, `<games dir>/<slug>-launch.log`, and a limit for it.
//!
//! Every launch adds to the log, and a title that traces can write gigabytes
//! in one session. A log over [`MOST`] is set aside as `<slug>-launch.log.old`,
//! in the place of the one before, and a new one begins. So the last lines are
//! always there, and the two files together stay under about twice the limit.

use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// Dozens of ordinary launches, which write some MB at most.
pub const MOST: u64 = 64 * 1024 * 1024;

pub struct LaunchLog {
    path: PathBuf,
    file: File,
    length: u64,
    most: u64,
}

fn appending(path: &Path) -> std::io::Result<File> {
    OpenOptions::new().create(true).append(true).open(path)
}

impl LaunchLog {
    /// The log at `path`, to add to it.
    pub fn open(path: &Path, most: u64) -> std::io::Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).ok();
        }
        let file = appending(path)?;
        let mut log = LaunchLog {
            path: path.to_path_buf(),
            length: file.metadata()?.len(),
            file,
            most,
        };
        if log.length > most {
            log.set_aside();
        }
        Ok(log)
    }

    /// Begin a new log. Where the old one cannot be kept, it is emptied.
    fn set_aside(&mut self) {
        let mut name = self.path.clone().into_os_string();
        name.push(".old");
        let old = PathBuf::from(name);
        // From before there was a limit: only its end is kept.
        let kept = if self.length > 2 * self.most {
            self.copy_end(&old).and_then(|()| self.file.set_len(0))
        } else {
            std::fs::rename(&self.path, &old)
                .and_then(|()| appending(&self.path))
                .map(|file| self.file = file)
        };
        self.length = 0;
        let said = match kept {
            Ok(()) => {
                let name = old.file_name().unwrap_or_default().to_string_lossy();
                format!("=== what was before is in {name} ===\n")
            }
            Err(_) => {
                let _ = self.file.set_len(0);
                "=== what was before is gone, the log was too long ===\n".into()
            }
        };
        let _ = self.file.write_all(said.as_bytes());
    }

    fn copy_end(&self, to: &Path) -> std::io::Result<()> {
        let mut from = File::open(&self.path)?;
        from.seek(SeekFrom::Start(self.length - self.most))?;
        std::io::copy(&mut from.take(self.most), &mut File::create(to)?)?;
        Ok(())
    }
}

impl Write for LaunchLog {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if self.length > 0 && self.length + bytes.len() as u64 > self.most {
            self.set_aside();
        }
        let written = self.file.write(bytes)?;
        self.length += written as u64;
        Ok(written)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.file.flush()
    }
}

/// Writes to `to` until so much was written, and fails from then on.
pub struct UpTo<W> {
    to: W,
    left: u64,
}

impl<W: Write> UpTo<W> {
    pub fn new(to: W, most: u64) -> Self {
        UpTo { to, left: most }
    }
}

impl<W: Write> Write for UpTo<W> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if bytes.len() as u64 > self.left {
            self.left = 0;
            self.to
                .write_all(b"-- the rest of what the title says is in its launch log only\n")?;
            return Err(std::io::ErrorKind::FileTooLarge.into());
        }
        let written = self.to.write(bytes)?;
        self.left -= written as u64;
        Ok(written)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.to.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Logs(PathBuf);

    impl Logs {
        fn new(name: &str) -> Self {
            let dir = format!("ferestre-launch-log-{name}-{}", std::process::id());
            let dir = std::env::temp_dir().join(dir);
            let _ = std::fs::remove_dir_all(&dir);
            Logs(dir)
        }

        fn log(&self) -> PathBuf {
            self.0.join("game-launch.log")
        }

        /// The log, and the one before it.
        fn read(&self) -> [String; 2] {
            ["", ".old"].map(|end| {
                std::fs::read_to_string(self.0.join(format!("game-launch.log{end}")))
                    .unwrap_or_default()
            })
        }
    }

    impl Drop for Logs {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn launches_add_to_a_log_that_is_not_too_long() {
        let logs = Logs::new("adds");
        for line in ["first\n", "second\n"] {
            let mut log = LaunchLog::open(&logs.log(), 1000).unwrap();
            log.write_all(line.as_bytes()).unwrap();
        }
        assert_eq!(logs.read(), ["first\nsecond\n", ""]);
    }

    #[test]
    fn one_long_launch_leaves_two_files_with_its_last_lines() {
        let logs = Logs::new("long");
        let mut log = LaunchLog::open(&logs.log(), 1000).unwrap();
        for number in 0..10_000 {
            writeln!(log, "line {number}").unwrap();
        }
        let [now, old] = logs.read();
        assert!(now.len() + old.len() < 2500, "{} {}", now.len(), old.len());
        assert!(
            now.starts_with("=== what was before is in game-launch.log.old ==="),
            "{now}"
        );
        // No line is missing or cut between the two.
        let mut lines: Vec<&str> = old.lines().chain(now.lines()).collect();
        lines.retain(|line| !line.starts_with("==="));
        let first = 10_000 - lines.len();
        let want: Vec<String> = (first..10_000).map(|n| format!("line {n}")).collect();
        assert_eq!(lines, want);
        assert!(lines.len() > 50, "{lines:?}");
    }

    #[test]
    fn a_log_from_before_the_limit_keeps_its_end() {
        let logs = Logs::new("before");
        std::fs::create_dir_all(&logs.0).unwrap();
        std::fs::write(logs.log(), "x".repeat(50_000) + "the end\n").unwrap();
        let mut log = LaunchLog::open(&logs.log(), 1000).unwrap();
        log.write_all(b"new\n").unwrap();
        let [now, old] = logs.read();
        assert!(old.len() == 1000 && old.ends_with("xthe end\n"), "{old}");
        assert!(now.ends_with(" ===\nnew\n") && now.len() < 300, "{now}");
    }

    #[test]
    fn a_copy_stops_at_its_limit_and_says_so() {
        let mut copy = UpTo::new(Vec::new(), 10);
        copy.write_all(b"123456\n").unwrap();
        assert!(copy.write_all(b"more than is left\n").is_err());
        assert!(copy.to.starts_with(b"123456\n-- the rest"));
    }
}
