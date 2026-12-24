//! The pictures of one launch, the achievements' icons and the friends' faces,
//! and the folder that keeps them.
//!
//! Most are fetched before anybody looks: a few at a time, over connections
//! that are kept, and at a low priority. What a widget waits for goes first.
//! They come from the hosts Xbox names, which are not told who asks.

use super::{backoff, Timing, BACKOFF_FIRST};
use std::collections::BTreeSet;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime};

/// How wide a friend's picture and an achievement's icon are fetched: sizes
/// Xbox's host makes, and sharp where the bar shows them, also on a screen with
/// two pixels for one. An icon's is the largest there is.
pub const FACE_PX: u32 = 100;
pub const ICON_PX: u32 = 208;

const AT_ONCE: usize = 3;
/// As many of a list ahead of time as a widget shows of it.
const MOST_AHEAD: usize = 200;
/// How often one is asked for, until somebody looks again.
const TRIES: u32 = 5;
const MAX_PICTURE: u64 = 2 * 1024 * 1024;
/// What the folder may take, and one launch of that, so that a game cannot
/// push out what the others have.
const ROOM: Room = Room {
    all: 128 * 1024 * 1024,
    own: 32 * 1024 * 1024,
};
const TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, Copy)]
struct Room {
    all: u64,
    own: u64,
}

pub(super) type Fetch = fn(&str) -> Result<Vec<u8>, Miss>;

/// Why a picture is not there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Miss {
    /// Asking for it again will not help.
    Gone,
    /// It may be there later. With seconds, its host asked to be left alone.
    Later(Option<u64>),
}

/// One that is not on the disk yet.
struct Wanted {
    url: String,
    px: u32,
    /// A widget waits for it.
    asked: bool,
    getting: bool,
    failures: u32,
    not_before: Option<Instant>,
}

/// What this launch has in the folder.
#[derive(Default)]
struct Own {
    files: BTreeSet<PathBuf>,
    /// It has had its share, and gets only what a widget asks for.
    full: bool,
    /// The Player signed out: nothing more is written.
    closed: bool,
}

pub(super) struct Pictures {
    dir: PathBuf,
    fetch: Fetch,
    wanted: Vec<Wanted>,
    gone: BTreeSet<String>,
    /// A host asked for this.
    pause: Option<Instant>,
    own: Arc<Mutex<Own>>,
}

fn lock(own: &Mutex<Own>) -> MutexGuard<'_, Own> {
    own.lock().unwrap_or_else(|e| e.into_inner())
}

impl Pictures {
    pub(super) fn new(dir: PathBuf, fetch: Fetch) -> Pictures {
        Pictures {
            dir,
            fetch,
            wanted: Vec::new(),
            gone: BTreeSet::new(),
            pause: None,
            own: Arc::default(),
        }
    }

    /// A widget shows this one. What to tell it, if that is known already.
    pub(super) fn ask(&mut self, url: &str, px: u32) -> Option<Option<PathBuf>> {
        let Some((_, path)) = place(&self.dir, url, px) else {
            return Some(None);
        };
        if self.is_here(&path) {
            return Some(Some(path));
        }
        self.want(url, px, true);
        None
    }

    /// A widget will show these. Has them fetched if they are not here.
    pub(super) fn ahead<'a>(&mut self, urls: impl Iterator<Item = &'a String>, px: u32) {
        for url in urls.take(MOST_AHEAD) {
            let place = place(&self.dir, url, px).filter(|_| !self.gone.contains(url));
            if place.is_some_and(|(_, path)| !self.is_here(&path)) {
                self.want(url, px, false);
            }
        }
    }

    fn want(&mut self, url: &str, px: u32, asked: bool) {
        if let Some(wanted) = self.find(url, px) {
            wanted.asked |= asked;
            if asked {
                // Somebody looks. Only a host's own wait still counts.
                wanted.not_before = None;
            }
            return;
        }
        self.wanted.push(Wanted {
            url: url.into(),
            px,
            asked,
            getting: false,
            failures: 0,
            not_before: None,
        });
    }

    fn find(&mut self, url: &str, px: u32) -> Option<&mut Wanted> {
        self.wanted.iter_mut().find(|w| w.url == url && w.px == px)
    }

    /// Whether it is on the disk. The longest unused go first when space runs
    /// out, so this counts as a use.
    fn is_here(&self, path: &Path) -> bool {
        let Ok(file) = std::fs::File::options().append(true).open(path) else {
            return false;
        };
        let _ = file.set_modified(SystemTime::now());
        lock(&self.own).files.insert(path.into());
        true
    }

    /// The next one to fetch, if one is due and not enough are under way.
    pub(super) fn start(&mut self, now: Instant) -> Option<Get> {
        if self.is_busy() || self.pause.is_some_and(|at| at > now) {
            return None;
        }
        if lock(&self.own).full {
            self.wanted.retain(|w| w.asked || w.getting);
        }
        let due = |w: &Wanted| !w.getting && w.not_before.is_none_or(|at| at <= now);
        let first = |asked| self.wanted.iter().position(|w| w.asked == asked && due(w));
        let index = first(true).or_else(|| first(false))?;
        let wanted = &mut self.wanted[index];
        let (from, path) = place(&self.dir, &wanted.url, wanted.px)?;
        wanted.getting = true;
        Some(Get {
            url: wanted.url.clone(),
            px: wanted.px,
            ahead: !wanted.asked,
            from,
            path,
            fetch: self.fetch,
            own: Arc::clone(&self.own),
        })
    }

    fn is_busy(&self) -> bool {
        self.wanted.iter().filter(|w| w.getting).count() >= AT_ONCE
    }

    /// When the next one is due, if only time is in the way.
    pub(super) fn next(&self) -> Option<Instant> {
        if self.is_busy() {
            return None;
        }
        let waiting = self.wanted.iter().filter(|w| !w.getting);
        waiting.filter_map(|w| w.not_before.max(self.pause)).min()
    }

    /// What came of one, and from it what to tell the widget that waits. One
    /// that may be there later is tried again, and the widget then told again.
    pub(super) fn got(
        &mut self,
        url: &str,
        px: u32,
        result: Result<PathBuf, Miss>,
        timing: Timing,
    ) -> Option<Option<PathBuf>> {
        let now = Instant::now();
        let index = self
            .wanted
            .iter()
            .position(|w| w.getting && w.url == url && w.px == px)?;
        let wanted = &mut self.wanted[index];
        let asked = wanted.asked;
        wanted.getting = false;
        wanted.failures += 1;
        if let Err(Miss::Later(wait)) = result {
            if let Some(seconds) = wait {
                self.pause = self.pause.max(Some(now + timing.seconds(seconds)));
            }
            if wanted.failures < TRIES {
                wanted.not_before = Some(now + timing.seconds(backoff(wanted.failures - 1)));
                return asked.then_some(None);
            }
        }
        self.wanted.remove(index);
        if result == Err(Miss::Gone) {
            self.gone.insert(url.into());
        }
        asked.then_some(result.ok())
    }

    /// The game is over. What is under way is still kept.
    pub(super) fn stop(&mut self) {
        self.wanted.clear();
    }

    /// The Player signed out. What is under way is not kept either.
    pub(super) fn forget(&mut self) {
        self.wanted.clear();
        let own = std::mem::take(&mut self.own);
        lock(&own).closed = true;
        forget(&self.dir);
    }
}

/// One to fetch, on a thread of its own.
pub(super) struct Get {
    pub(super) url: String,
    pub(super) px: u32,
    ahead: bool,
    from: String,
    path: PathBuf,
    fetch: Fetch,
    own: Arc<Mutex<Own>>,
}

impl Get {
    pub(super) fn run(&self) -> Result<PathBuf, Miss> {
        // This thread's alone, on Linux. The game comes first.
        // Safety: one system call, without pointers.
        unsafe { libc::setpriority(libc::PRIO_PROCESS, 0, 10) };
        let bytes = (self.fetch)(&self.from)?;
        if bytes.len() as u64 > MAX_PICTURE || !crate::http::is_image(&bytes) {
            return Err(Miss::Gone);
        }
        self.keep(&bytes, ROOM)
    }

    fn keep(&self, bytes: &[u8], room: Room) -> Result<PathBuf, Miss> {
        let dir = self.path.parent().ok_or(Miss::Gone)?;
        let mut own = lock(&self.own);
        if own.closed {
            return Err(Miss::Gone);
        }
        if self.ahead {
            let taken = cached(dir).into_iter();
            let taken: u64 = taken
                .filter(|(_, _, path)| own.files.contains(path))
                .map(|(_, size, _)| size)
                .sum();
            if taken + bytes.len() as u64 > room.own {
                own.full = true;
                return Err(Miss::Later(None));
            }
        }
        make_room(dir, bytes.len() as u64, &own.files, room);
        crate::cache::write(&self.path, bytes).map_err(|_| Miss::Gone)?;
        own.files.insert(self.path.clone());
        Ok(self.path.clone())
    }
}

/// The address to ask, if it is one to ask: HTTPS, on its usual port, at a
/// named host on the internet. Xbox still gives some plain HTTP addresses of
/// hosts that have both.
fn picture_url(url: &str) -> Option<String> {
    let rest = ["https://", "http://"].into_iter().find_map(|scheme| {
        let start = url.get(..scheme.len())?;
        start
            .eq_ignore_ascii_case(scheme)
            .then(|| &url[scheme.len()..])
    })?;
    let host = rest.split(['/', '?', '#']).next()?.to_ascii_lowercase();
    let labels: Vec<&str> = host.split('.').collect();
    let named = labels.len() >= 2
        && labels.iter().all(|label| {
            !label.is_empty()
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
        // The last label of an address in numbers is a number.
        && labels
            .last()
            .is_some_and(|top| !top.starts_with(|c: char| c.is_ascii_digit()))
        && !["local", "localhost", "internal", "lan", "home", "arpa"].contains(labels.last()?);
    named.then(|| format!("https://{host}{}", &rest[host.len()..]))
}

/// Xbox's picture host makes the size asked for, from a fixed list of them.
fn sized(url: &str, px: u32) -> String {
    let host = url.trim_start_matches("https://").split(['/', '?']).next();
    if host.is_some_and(|host| host.starts_with("images-eds") && host.ends_with(".xboxlive.com")) {
        return crate::http::sized_image(url, crate::account::supported_avatar_size(px));
    }
    url.to_string()
}

/// Where a picture comes from, and its place in the folder.
fn place(dir: &Path, url: &str, px: u32) -> Option<(String, PathBuf)> {
    use sha2::{Digest, Sha256};
    let from = sized(&picture_url(url)?, px);
    let name = format!("{:x}", Sha256::digest(from.as_bytes()));
    Some((from, dir.join(name)))
}

/// Every cached picture. Other files in the folder are not ours to touch.
pub(super) fn cached(dir: &Path) -> Vec<(SystemTime, u64, PathBuf)> {
    let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
    entries
        .filter(|entry| {
            let name = entry.file_name();
            name.len() == 64
                && name
                    .to_string_lossy()
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit())
        })
        .filter_map(|entry| {
            let about = entry.metadata().ok().filter(|m| m.is_file())?;
            Some((about.modified().ok()?, about.len(), entry.path()))
        })
        .collect()
}

/// Remove the longest unused until `size` more bytes fit: of the launch's own
/// if it has had its share, and then of all.
fn make_room(dir: &Path, size: u64, own: &BTreeSet<PathBuf>, room: Room) {
    let mut pictures = cached(dir);
    pictures.sort();
    for (most, only_own) in [(room.own, true), (room.all, false)] {
        let counts = |path: &PathBuf| !only_own || own.contains(path);
        let taken = pictures.iter().filter(|(_, _, path)| counts(path));
        let mut total = size + taken.map(|(_, size, _)| size).sum::<u64>();
        pictures.retain(|(_, size, path)| {
            let goes = total > most && counts(path) && std::fs::remove_file(path).is_ok();
            if goes {
                total -= size;
            }
            !goes
        });
    }
}

/// Remove every cached picture.
pub(super) fn forget(dir: &Path) {
    for (_, _, path) in cached(dir) {
        let _ = std::fs::remove_file(path);
    }
}

/// `is_https`: nothing else is asked. Not so for a test's server.
fn agent(is_https: bool) -> ureq::Agent {
    ureq::Agent::config_builder()
        .https_only(is_https)
        // One could lead anywhere.
        .max_redirects(0)
        .http_status_as_error(false)
        .timeout_global(Some(TIMEOUT))
        .user_agent(concat!("ferestre/", env!("CARGO_PKG_VERSION")))
        .build()
        .into()
}

/// One anonymous request.
pub(super) fn fetch(url: &str) -> Result<Vec<u8>, Miss> {
    static AGENT: LazyLock<ureq::Agent> = LazyLock::new(|| agent(true));
    fetch_with(&AGENT, url)
}

fn fetch_with(agent: &ureq::Agent, url: &str) -> Result<Vec<u8>, Miss> {
    let answer = agent.get(url).call().map_err(|_| Miss::Later(None))?;
    let status = answer.status().as_u16();
    if matches!(status, 408 | 429 | 500..) {
        let wait = answer.headers().get("retry-after");
        let wait = wait.and_then(|wait| wait.to_str().ok()?.trim().parse().ok());
        // These two are about more than this one picture.
        let pause = matches!(status, 429 | 503).then_some(BACKOFF_FIRST);
        return Err(Miss::Later(wait.or(pause)));
    }
    if status != 200 {
        return Err(Miss::Gone);
    }
    let mut bytes = Vec::new();
    let body = answer.into_body().into_reader();
    body.take(MAX_PICTURE + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Miss::Later(None))?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::super::TIMING;
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\nrest of it";
    const SIZE: u64 = PNG.len() as u64;

    fn url(name: &str) -> String {
        format!("https://pictures.example.com/{name}")
    }

    fn host(url: &str) -> Result<Vec<u8>, Miss> {
        match url.rsplit('/').next().unwrap() {
            "page" => Ok(b"<html>".to_vec()),
            "huge" => Ok([PNG, &vec![0; MAX_PICTURE as usize]].concat()),
            "gone" => Err(Miss::Gone),
            _ => Ok(PNG.to_vec()),
        }
    }

    #[test]
    fn only_https_hosts_on_the_internet_are_asked_for_pictures() {
        let ok = |url| picture_url(url);
        assert_eq!(
            ok("https://images-eds-ssl.xboxlive.com/image?url=a.B_c").as_deref(),
            Some("https://images-eds-ssl.xboxlive.com/image?url=a.B_c")
        );
        assert_eq!(
            ok("http://Pictures.example.com/1").as_deref(),
            Some("https://pictures.example.com/1")
        );
        for url in [
            "",
            "file:///etc/passwd",
            "ftp://pictures.example.com/1",
            "https://",
            "https://localhost/1",
            "https://printer.local/1",
            "https://127.0.0.1/1",
            "https://127.1/1",
            "https://0x7f.0.0.0x1/1",
            "https://[::1]/1",
            "https://pictures.example.com:8443/1",
            "https://user@pictures.example.com/1",
            "https://pictures.example.com\\@127.0.0.1/1",
            "https://pictures..com/1",
        ] {
            assert_eq!(picture_url(url), None, "{url}");
        }
    }

    #[test]
    fn xboxs_own_host_is_asked_for_a_size_it_makes() {
        let url = "https://images-eds-ssl.xboxlive.com/image?url=x&format=png";
        assert!(sized(url, 60).ends_with("?url=x&format=png&w=64&h=64"));
        for px in [FACE_PX, ICON_PX] {
            assert_eq!(crate::account::supported_avatar_size(px), px);
        }
        let other = "https://images-eds.example.com/1";
        assert_eq!(sized(other, 60), other);
    }

    #[test]
    fn a_picture_is_fetched_once_and_only_a_picture_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("pictures");
        let mut pictures = Pictures::new(folder.clone(), host);
        let mut run = |name: &str| {
            for _ in 0..2 {
                assert_eq!(pictures.ask(&url(name), 64), None, "{name} is here");
            }
            let get = pictures.start(Instant::now()).unwrap();
            assert!(pictures.start(Instant::now()).is_none(), "twice");
            let result = get.run();
            let told = pictures.got(&get.url, get.px, result.clone(), TIMING);
            assert_eq!(told, Some(result.clone().ok()));
            result
        };
        let path = run("1").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), PNG);
        for name in ["page", "huge", "gone"] {
            assert_eq!(run(name), Err(Miss::Gone), "{name}");
        }
        assert_eq!(cached(&folder).len(), 1);
        assert_eq!(pictures.ask(&url("1"), 64), Some(Some(path.clone())));
        std::fs::write(folder.join("notes"), "mine").unwrap();
        forget(&folder);
        assert!(!path.exists() && folder.join("notes").exists());
    }

    #[test]
    fn what_a_widget_waits_for_goes_first() {
        let dir = tempfile::tempdir().unwrap();
        let mut pictures = Pictures::new(dir.path().into(), host);
        let names: Vec<String> = (0..300).map(|n| url(&n.to_string())).collect();
        pictures.ahead(names.iter(), ICON_PX);
        assert_eq!(pictures.wanted.len(), MOST_AHEAD);
        pictures.ask(&names[7], ICON_PX);
        pictures.ask(&url("new"), ICON_PX);
        let mut started = Vec::new();
        while let Some(get) = pictures.start(Instant::now()) {
            started.push(get.url);
        }
        assert_eq!(
            started,
            [&names[7], &url("new"), &names[0]].map(String::clone)
        );
        assert_eq!(pictures.next(), None, "it is not time that is in the way");
    }

    #[test]
    fn one_that_cannot_be_had_is_left_after_some_tries() {
        let dir = tempfile::tempdir().unwrap();
        let mut pictures = Pictures::new(dir.path().into(), host);
        let one = [url("1")];
        pictures.ahead(one.iter(), ICON_PX);
        let mut tries = 0;
        let mut due = Some(Instant::now());
        while let Some(at) = due {
            let get = pictures.start(at).unwrap();
            let miss = Err(Miss::Later(None));
            assert_eq!(pictures.got(&get.url, get.px, miss, TIMING), None);
            assert!(pictures.start(Instant::now()).is_none(), "at once");
            due = pictures.next();
            tries += 1;
        }
        assert_eq!(tries, TRIES);

        // And one there is not is not looked for again with the next list.
        pictures.ahead(one.iter(), ICON_PX);
        let get = pictures.start(Instant::now()).unwrap();
        pictures.got(&get.url, get.px, Err(Miss::Gone), TIMING);
        pictures.ahead(one.iter(), ICON_PX);
        assert!(pictures.start(Instant::now()).is_none());
    }

    #[test]
    fn the_longest_unused_pictures_make_room() {
        let dir = tempfile::tempdir().unwrap();
        let file = |n: u8| dir.path().join(format!("{n:064x}"));
        for n in 1..=3 {
            std::fs::write(file(n), [0; 100]).unwrap();
            let used = SystemTime::now() - Duration::from_secs(u64::from(n) * 60);
            let opened = std::fs::File::options().append(true).open(file(n)).unwrap();
            opened.set_modified(used).unwrap();
        }
        std::fs::write(dir.path().join("notes"), [0; 1000]).unwrap();
        let room = |all| Room { all, own: 1000 };
        make_room(dir.path(), 100, &BTreeSet::new(), room(400));
        assert!(file(3).exists(), "there was room");
        make_room(dir.path(), 100, &BTreeSet::new(), room(300));
        assert!(!file(3).exists() && file(2).exists() && file(1).exists());
        assert!(dir.path().join("notes").exists());
    }

    #[test]
    fn a_game_takes_only_its_share_of_the_room() {
        let dir = tempfile::tempdir().unwrap();
        // Five of them, and two for each game.
        let room = Room {
            all: 5 * SIZE,
            own: 2 * SIZE,
        };
        let there = |name: &str| place(dir.path(), &url(name), ICON_PX).unwrap().1.exists();
        let age = |name: &str, minutes: u64| {
            let path = place(dir.path(), &url(name), ICON_PX).unwrap().1;
            let used = SystemTime::now() - Duration::from_secs(minutes * 60);
            let file = std::fs::File::options().append(true).open(path).unwrap();
            file.set_modified(used).unwrap();
        };
        let fill = |pictures: &mut Pictures, names: [&str; 3]| -> Vec<bool> {
            pictures.ahead(names.map(url).iter(), ICON_PX);
            let get = |_| pictures.start(Instant::now());
            let gets: Vec<Get> = names.iter().filter_map(get).collect();
            gets.iter()
                .map(|get| {
                    let kept = get.keep(PNG, room);
                    pictures.got(&get.url, get.px, kept.clone(), TIMING);
                    kept.is_ok()
                })
                .collect()
        };
        let mut first = Pictures::new(dir.path().into(), host);
        assert_eq!(fill(&mut first, ["a", "b", "c"]), [true, true, false]);
        // Nothing more is even fetched.
        let more = [url("d")];
        first.ahead(more.iter(), ICON_PX);
        assert!(first
            .start(Instant::now() + Duration::from_secs(60))
            .is_none());
        age("a", 60);
        age("b", 50);
        let mut second = Pictures::new(dir.path().into(), host);
        assert_eq!(fill(&mut second, ["e", "f", "g"]), [true, true, false]);
        assert!(there("a") && there("b"), "another game's went");

        // What the player looks at has a place, instead of the game's own.
        age("e", 10);
        assert_eq!(second.ask(&url("g"), ICON_PX), None);
        second
            .start(Instant::now())
            .unwrap()
            .keep(PNG, room)
            .unwrap();
        assert!(there("g") && there("f") && !there("e"));
        assert!(there("a") && there("b"), "another game's went");

        // Of all of them, the longest unused goes.
        let mut third = Pictures::new(dir.path().into(), host);
        assert_eq!(fill(&mut third, ["h", "i", "j"]), [true, true, false]);
        assert!(!there("a") && there("b") && there("f") && there("g"));
    }

    #[test]
    fn nothing_is_kept_after_a_sign_out() {
        let dir = tempfile::tempdir().unwrap();
        let mut pictures = Pictures::new(dir.path().into(), host);
        pictures.ask(&url("1"), ICON_PX);
        let get = pictures.start(Instant::now()).unwrap();
        pictures.forget();
        assert_eq!(get.run(), Err(Miss::Gone));
        assert!(cached(dir.path()).is_empty());
        assert!(pictures.start(Instant::now()).is_none());
    }

    /// Answers each request on a connection by its path, and counts the
    /// connections.
    fn server() -> (String, Arc<AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let count = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&count);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                counter.fetch_add(1, Ordering::SeqCst);
                std::thread::spawn(move || {
                    let mut stream = stream.unwrap();
                    let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
                    while let Some(Ok(first)) = lines.next() {
                        while lines.next().is_some_and(|l| l.is_ok_and(|l| !l.is_empty())) {}
                        let answer = match first.split(['/', ' ']).nth(2).unwrap() {
                            "gone" => "404 Not Found\r\n",
                            "moved" => "302 Found\r\nLocation: /1\r\n",
                            "broken" => "500 Oh\r\n",
                            "busy" => "503 Busy\r\n",
                            "wait" => "429 Too Many\r\nRetry-After: 7\r\n",
                            _ => "200 OK\r\n",
                        };
                        let head = format!("HTTP/1.1 {answer}Content-Length: {SIZE}\r\n\r\n");
                        let _ = stream.write_all(&[head.as_bytes(), PNG].concat());
                    }
                });
            }
        });
        (address, count)
    }

    #[test]
    fn an_answer_says_whether_to_ask_again() {
        let (address, _) = server();
        let agent = agent(false);
        let get = |name: &str| fetch_with(&agent, &format!("{address}/{name}"));
        assert_eq!(get("1").as_deref(), Ok(PNG));
        assert_eq!(get("gone"), Err(Miss::Gone));
        assert_eq!(get("moved"), Err(Miss::Gone), "it could lead anywhere");
        assert_eq!(get("broken"), Err(Miss::Later(None)));
        assert_eq!(get("busy"), Err(Miss::Later(Some(BACKOFF_FIRST))));
        assert_eq!(get("wait"), Err(Miss::Later(Some(7))));
        let nobody = fetch_with(&agent, "http://127.0.0.1:9/1");
        assert_eq!(nobody, Err(Miss::Later(None)));
    }

    #[test]
    fn the_connections_are_kept() {
        let (address, connections) = server();
        let agent = agent(false);
        std::thread::scope(|scope| {
            for _ in 0..AT_ONCE {
                scope.spawn(|| {
                    for n in 0..10 {
                        assert!(fetch_with(&agent, &format!("{address}/{n}")).is_ok());
                    }
                });
            }
        });
        let connections = connections.load(Ordering::SeqCst);
        assert!(connections <= AT_ONCE, "{connections} for 30 pictures");
    }

    /// The real request, to a server that has no TLS: nothing is sent in the
    /// clear.
    #[test]
    fn a_picture_is_never_asked_for_in_the_clear() {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = server.local_addr().unwrap().port();
        server.set_nonblocking(true).unwrap();
        assert!(fetch(&format!("http://127.0.0.1:{port}/1")).is_err());
        assert!(server.accept().is_err(), "it connected");
    }
}
