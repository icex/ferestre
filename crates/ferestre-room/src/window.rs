//! The game's window and what it has on the graphics card belong to programs that
//! do not come along. Ferestre's Wine lets go of both when it is told to, and takes
//! them again afterwards, on whatever desktop is there then:
//!
//! ```text
//! FERESTRE_AWAY_DIR   a folder. A new number in the file `ask` there is a request
//! FERESTRE_AWAY_KEY   SHA-256 applied so many times to a secret. The number in
//!                     each request has it applied once less than the last one
//! <part>.<pid>        each process answers there: here, away or cannot
//! ```
//!
//! Requests with an odd number ask to let go, the others to come back. A runtime
//! without that answers nothing, and its games are not kept.
//!
//! The game's environment stays as it is, but another desktop can have another socket. So
//! the game is told of links in the room, which are set anew before it goes on.

use crate::criu::Tools;
use crate::room::{own, seen};
use crate::save::look;
use crate::survey::Survey;
use anyhow::{bail, Context, Result};
use ring::digest::{digest, SHA256};
use std::io::Write;
use std::os::unix::fs::{symlink, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub(crate) const DIR: &str = "window";
/// The secret, and how many requests there were. It comes along in the save.
const SECRET: &str = "secret";
const REQUESTS: u32 = 10_000;
/// How long until one that does it at all has answered, and until all have let go.
const FIRST: Duration = Duration::from_secs(2);
const ALL: Duration = Duration::from_secs(10);
pub const NOT_YET: &str = "This game's window cannot be kept over a restart yet.";

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|it| format!("{it:02x}")).collect()
}

fn unhex(text: &str) -> Result<Vec<u8>> {
    let digits = text.trim().as_bytes().chunks(2);
    digits
        .map(|two| Ok(u8::from_str_radix(std::str::from_utf8(two)?, 16)?))
        .collect()
}

/// SHA-256 applied `times` to `secret`, in hexadecimal digits.
fn chain(secret: &[u8], times: u32) -> String {
    let mut value = secret.to_vec();
    for _ in 0..times {
        value = digest(&SHA256, &value).as_ref().to_vec();
    }
    hex(&value)
}

/// The sockets of the desktop and of its sound: the variable that names one, the link to
/// it, and how the variable's value begins.
const SOCKETS: [(&str, &str, &str); 2] = [
    ("WAYLAND_DISPLAY", "wayland", ""),
    ("PULSE_SERVER", "pulse", "unix:"),
];

/// Where a socket is in this session, if it is a file. `value` is what the variable has.
fn socket(name: &str, value: Option<&str>, session: &Path) -> Option<PathBuf> {
    match (name, value.filter(|it| !it.is_empty())) {
        ("WAYLAND_DISPLAY", value) => Some(session.join(value?)),
        (_, None) => Some(session.join("pulse/native")),
        (_, Some(value)) => {
            let path = Path::new(value.strip_prefix("unix:").unwrap_or(value));
            path.is_absolute().then(|| path.into())
        }
    }
}

/// Have the links in `dir` lead to the sockets of this process's session. Returns what a
/// new game's environment gets.
pub(crate) fn point(dir: &Path) -> Vec<(&'static str, String)> {
    let var = |name: &str| std::env::var(name).ok();
    let session = PathBuf::from(var("XDG_RUNTIME_DIR").unwrap_or_default());
    let mut told = Vec::new();
    for (name, link, start) in SOCKETS {
        let Some(to) = socket(name, var(name).as_deref(), &session) else {
            continue;
        };
        let _ = std::fs::remove_file(dir.join(link));
        if symlink(to, dir.join(link)).is_ok() {
            told.push((name, format!("{start}{}", own(link).display())));
        }
    }
    told
}

/// In a new room: make the secret. Returns what the game's environment gets.
pub(crate) fn begin() -> Result<Vec<(&'static str, String)>> {
    let secret = crate::key::new()?;
    write(&own(SECRET), format!("0 {}", hex(&secret)))?;
    let dir = own(DIR).to_string_lossy().into_owned();
    let key = chain(&secret, REQUESTS);
    let mut told = point(Path::new(crate::room::OWN));
    told.extend([("FERESTRE_AWAY_DIR", dir), ("FERESTRE_AWAY_KEY", key)]);
    Ok(told)
}

/// The whole of a file at once.
fn write(path: &Path, text: String) -> Result<()> {
    let new = path.with_extension("new");
    let _ = std::fs::remove_file(&new);
    let mut options = std::fs::OpenOptions::new();
    let mut file = options
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&new)?;
    file.write_all(text.as_bytes())?;
    Ok(std::fs::rename(&new, path)?)
}

/// Ask the game to be away or here, if it is not already.
fn ask(first: i32, away: bool) -> Result<()> {
    let secret = seen(first, own(SECRET));
    let text = std::fs::read_to_string(&secret)?;
    let (count, value) = text.split_once(' ').context("no secret")?;
    let mut count: u32 = count.parse()?;
    if (count % 2 == 1) == away {
        return Ok(());
    }
    count += 1;
    let left = REQUESTS.checked_sub(count).context("too many requests")?;
    let number = chain(&unhex(value)?, left);
    write(&secret, format!("{count} {value}"))?;
    write(&seen(first, own(DIR)).join("ask"), number)
}

/// What the processes that still run have answered.
fn answers(first: i32) -> Result<Vec<String>> {
    let mut all = Vec::new();
    for entry in std::fs::read_dir(seen(first, own(DIR)))?.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some((_, pid)) = name.rsplit_once('.') else {
            continue;
        };
        // One that is being written begins with a dot.
        if name.starts_with('.') || pid.parse::<u32>().is_err() {
            continue;
        }
        if seen(first, format!("/proc/{pid}")).exists() {
            all.push(std::fs::read_to_string(entry.path())?.trim().to_string());
        }
    }
    Ok(all)
}

/// Have the game let go of its windows. Returns what it has open then.
pub(crate) fn let_go(first: i32, tools: &Tools, runtime: &Path) -> Result<Survey> {
    ask(first, true)?;
    let began = Instant::now();
    let done = loop {
        std::thread::sleep(Duration::from_millis(50));
        let answers = answers(first)?;
        if !answers.is_empty() && answers.iter().all(|it| it == "away") {
            let survey = look(first, tools, runtime)?;
            if survey.windows().next().is_none() {
                break Ok(survey);
            }
        }
        let limit = if answers.is_empty() { FIRST } else { ALL };
        if began.elapsed() > limit || answers.iter().any(|it| it == "cannot") {
            break Err(NOT_YET);
        }
    };
    match done {
        Ok(survey) => Ok(survey),
        Err(why) => {
            take_again(first);
            bail!(why);
        }
    }
}

/// Have the game take its windows again, as soon as it runs.
pub fn take_again(first: i32) {
    let _ = ask(first, false);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sockets_of_a_session_are_found_as_its_programs_find_them() {
        let of = |name, value| socket(name, value, Path::new("/run/user/7"));
        let is = |path: &str| Some(PathBuf::from(path));
        let (wayland, pulse) = ("WAYLAND_DISPLAY", "PULSE_SERVER");
        assert_eq!(of(wayland, Some("wayland-1")), is("/run/user/7/wayland-1"));
        assert_eq!(of(wayland, Some("/other/w")), is("/other/w"));
        assert_eq!(of(wayland, None), None);
        assert_eq!(of(pulse, None), is("/run/user/7/pulse/native"));
        assert_eq!(of(pulse, Some("unix:/x/native")), is("/x/native"));
        assert_eq!(of(pulse, Some("tcp:there")), None, "it stays as it is");
    }

    #[test]
    fn each_request_leads_to_the_one_before() {
        let secret = [7; 32];
        let before = chain(&secret, 5);
        let now = unhex(&chain(&secret, 4)).unwrap();
        assert_eq!(chain(&now, 1), before);
        assert_eq!(before.len(), 64);
        // As sha256sum has it.
        let empty = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
        assert_eq!(chain(b"", 1), empty);
    }
}
