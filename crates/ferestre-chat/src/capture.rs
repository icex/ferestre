//! Mutes this chat's own recording streams in the sound server.
//!
//! What keeps sound from the pages is `gate`. This makes the desktop show the
//! same, and tells whether there are such streams at all. The page is not
//! asked, cannot undo it, and goes on sending silence, so that its call stays
//! in step. WebKit has a mute of its own, but it closes the stream, and in
//! tests speech then arrived late by as long as the mute had lasted.
//!
//! It goes through `pactl`, which works with PipeWire and PulseAudio.

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;

use crate::gate::{self, Gate};

/// A recording stream, by the sound server's number for it.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub struct Stream {
    pub index: u64,
    /// Nothing if the sound server does not say.
    pub muted: Option<bool>,
    /// Whose it is. Nothing if it is ours, and does not say more.
    pub page: Option<usize>,
}

/// What the sound server said about this program's recording streams.
#[derive(Debug, Default, PartialEq, Eq)]
struct Found {
    streams: Vec<Stream>,
    /// False if there can be more, or in another state.
    sure: bool,
}

/// Whose streams are ours: those with this mark, or of these processes.
struct Us<'a> {
    mark: Option<&'a str>,
    processes: &'a HashSet<u32>,
}

/// Whose an entry is.
#[derive(Debug, PartialEq, Eq, Clone, Copy, PartialOrd, Ord)]
enum Whose {
    /// It does not say.
    Unknown,
    Another,
    /// Ours, and no more than that.
    Ours,
    Page(usize),
}

impl Us<'_> {
    fn whose(&self, entry: &Value) -> Whose {
        let properties = &entry["properties"];
        let mark = properties[gate::MARK_NAME].as_str();
        if let Some(rest) = self.mark.and_then(|own| mark?.strip_prefix(own)) {
            let page = rest.strip_prefix('-').and_then(|page| page.parse().ok());
            return page.map_or(Whose::Ours, Whose::Page);
        }
        let ids: Vec<u32> = ["pipewire.sec.pid", "application.process.id"]
            .iter()
            .filter_map(|name| properties[name].as_str()?.parse().ok())
            .collect();
        if ids.is_empty() {
            Whose::Unknown
        } else if ids.iter().any(|id| self.processes.contains(id)) {
            Whose::Ours
        } else {
            Whose::Another
        }
    }
}

/// Our recording streams, from `pactl`'s JSON. A program that speaks PipeWire
/// itself has its process only on its client's entry.
fn streams_of(streams: &[u8], clients: &[u8], us: &Us) -> Found {
    let list = |json| match serde_json::from_slice(json) {
        Ok(Value::Array(list)) => Some(list),
        _ => None,
    };
    // An index is a number in one list and a text in the other.
    let index = |value: &Value| match value {
        Value::String(text) => text.parse().ok(),
        value => value.as_u64(),
    };
    let Some(streams) = list(streams) else {
        return Found::default();
    };
    let clients: HashMap<u64, Whose> = list(clients)
        .unwrap_or_default()
        .iter()
        .filter_map(|client| Some((index(&client["index"])?, us.whose(client))))
        .collect();
    let mut found = Found {
        streams: Vec::new(),
        sure: true,
    };
    for stream in &streams {
        let client = index(&stream["client"]).and_then(|client| clients.get(&client));
        // Either can say more than the other.
        let whose = us.whose(stream).max(*client.unwrap_or(&Whose::Unknown));
        let page = match whose {
            Whose::Page(page) => Some(page),
            Whose::Ours => None,
            Whose::Another => continue,
            Whose::Unknown if is_the_servers(stream) => continue,
            Whose::Unknown => {
                found.sure = false;
                continue;
            }
        };
        let muted = stream["mute"].as_bool();
        found.sure &= muted.is_some() && page.is_some();
        match index(&stream["index"]) {
            Some(index) => found.streams.push(Stream { index, muted, page }),
            None => found.sure = false,
        }
    }
    found
}

/// Whether the sound server made it itself, as for a noise filter: it has a
/// name, and says that it has no client.
fn is_the_servers(stream: &Value) -> bool {
    let client = stream.get("client");
    let none = client.is_some_and(|client| client.is_null() || client == "n/a");
    none && ["node.name", "media.name"]
        .iter()
        .any(|name| stream["properties"][name].is_string())
}

/// This process and all that came from it.
fn family(parents: &HashMap<u32, u32>, first: u32) -> HashSet<u32> {
    let mut family = HashSet::from([first]);
    loop {
        let before = family.len();
        for (child, parent) in parents {
            if family.contains(parent) {
                family.insert(*child);
            }
        }
        if family.len() == before {
            return family;
        }
    }
}

/// Kills all that came from this process. A page that is busy would otherwise
/// go on without its window, and with the microphone. A browser that a link
/// started has a control group of its own, and stays.
pub fn kill_children() {
    let group = |process: u32| std::fs::read_to_string(format!("/proc/{process}/cgroup")).ok();
    let own = group(std::process::id());
    // One can start another before it is hit.
    for _ in 0..3 {
        for process in descendants() {
            if group(process) == own {
                unsafe { libc::kill(process as libc::pid_t, libc::SIGKILL) };
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// All that came from this process.
pub fn descendants() -> HashSet<u32> {
    let own = std::process::id();
    let mut all = family(&parents(), own);
    all.remove(&own);
    all
}

fn parents() -> HashMap<u32, u32> {
    let Ok(processes) = std::fs::read_dir("/proc") else {
        return HashMap::new();
    };
    processes
        .flatten()
        .filter_map(|entry| {
            let id = entry.file_name().to_str()?.parse().ok()?;
            let stat = std::fs::read_to_string(entry.path().join("stat")).ok()?;
            // The name before it can hold spaces and brackets.
            let parent = stat.rsplit_once(") ")?.1.split(' ').nth(1)?.parse().ok()?;
            Some((id, parent))
        })
        .collect()
}

/// How long `pactl` may take. A busy machine can need seconds, so the window
/// must not wait for it.
const PATIENCE: Duration = Duration::from_secs(10);

fn pactl(arguments: &[&str]) -> Option<Vec<u8>> {
    let mut command = Command::new("pactl");
    if let Some(server) = gate::server() {
        // Not by way of the gate, and not with the pages' mark.
        command.env("PULSE_SERVER", format!("unix:{}", server.display()));
        command.env_remove("PULSE_PROP");
    }
    let mut child = command
        .args(arguments)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut output = child.stdout.take()?;
    let (send, done) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut data = Vec::new();
        let read = output.read_to_end(&mut data);
        let _ = send.send(read.map(|_| data));
    });
    let data = done.recv_timeout(PATIENCE);
    if data.is_err() {
        let _ = child.kill();
    }
    let succeeded = child.wait().is_ok_and(|status| status.success());
    data.ok()?.ok().filter(|_| succeeded)
}

fn own_streams() -> Found {
    let Some(streams) = pactl(&["-f", "json", "list", "source-outputs"]) else {
        return Found::default();
    };
    if streams.trim_ascii() == b"[]" {
        // Most looks end here: the rest takes longer.
        return Found {
            sure: true,
            ..Found::default()
        };
    }
    let clients = pactl(&["-f", "json", "list", "clients"]).unwrap_or_default();
    let us = Us {
        mark: gate::mark(),
        processes: &family(&parents(), std::process::id()),
    };
    streams_of(&streams, &clients, &us)
}

/// What the streams should be, for the thread that sees to it.
pub struct Streams {
    pub gate: Arc<Gate>,
    watched: AtomicBool,
    /// Counts the mutes that ended with the pages that had the microphone, and
    /// says up to which of them it is known what streams the pages left behind.
    killed: AtomicUsize,
    cleared: AtomicUsize,
}

impl Streams {
    pub fn new(pages: usize) -> Self {
        Streams {
            gate: Arc::new(Gate::new(pages)),
            watched: AtomicBool::new(false),
            killed: AtomicUsize::new(0),
            cleared: AtomicUsize::new(0),
        }
    }

    /// Mutes or unmutes whatever is not as the gate is. Returns how many
    /// streams each page has, or nothing if the sound server does not say
    /// clearly. `ending` are the streams of pages that were killed. They can be
    /// there for a moment longer, and stay as they are until they are gone.
    pub fn look_again(&self, ending: &mut HashSet<u64>) -> Option<Vec<usize>> {
        let killed = self.killed.load(Ordering::SeqCst);
        let found = own_streams();
        self.clear(killed, &found, ending);
        let found = without(found, ending);
        let mut count = vec![0; self.gate.pages()];
        for stream in &found.streams {
            let muted = !stream.page.is_some_and(|page| self.gate.is_open(page));
            if stream.muted != Some(muted) {
                let index = stream.index.to_string();
                let muted = if muted { "1" } else { "0" };
                // One can end in between, and the others still have to be
                // muted.
                pactl(&["set-source-output-mute", &index, muted]);
            }
            if let Some(count) = stream.page.and_then(|page| count.get_mut(page)) {
                *count += 1;
            }
        }
        found.sure.then_some(count)
    }

    /// What was found after pages were killed for the `killed`th time is what
    /// they left behind, unless another page was given the microphone since.
    fn clear(&self, killed: usize, found: &Found, ending: &mut HashSet<u64>) {
        if killed != self.cleared.load(Ordering::SeqCst) && !self.watched() {
            ending.extend(found.streams.iter().map(|stream| stream.index));
            if found.sure {
                self.cleared.store(killed, Ordering::SeqCst);
            }
        }
    }

    /// Every page that was given the microphone was killed during a mute.
    pub fn let_go(&self) {
        self.killed.fetch_add(1, Ordering::SeqCst);
    }

    /// Whether it is known what they left behind. Until then their mute has to
    /// stay.
    pub fn has_let_go(&self) -> bool {
        self.killed.load(Ordering::SeqCst) == self.cleared.load(Ordering::SeqCst)
    }

    /// Whether a page could be recording, so that somebody has to look.
    pub fn watch(&self, on: bool) {
        self.watched.store(on, Ordering::SeqCst);
    }

    pub fn watched(&self) -> bool {
        self.watched.load(Ordering::SeqCst)
    }
}

/// Drops the streams of a process that was ended, and forgets those of them
/// that are gone.
fn without(found: Found, ending: &mut HashSet<u64>) -> Found {
    let is_there = |index: &u64| found.streams.iter().any(|stream| stream.index == *index);
    ending.retain(|index| !found.sure || is_there(index));
    let streams = found.streams.into_iter();
    Found {
        streams: streams.filter(|it| !ending.contains(&it.index)).collect(),
        ..found
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stream(index: u64, muted: Option<bool>, page: Option<usize>) -> Stream {
        Stream { index, muted, page }
    }

    #[test]
    fn finds_only_the_streams_of_its_own_processes() {
        let json = br#"[
            {"index": 7, "mute": false, "properties": {"application.process.id": "20"}},
            {"index": 8, "mute": true, "properties": {"application.process.id": "21"}},
            {"index": 9, "mute": false, "properties": {"application.process.id": "30"}},
            {"index": 10, "client": null, "mute": false, "properties": {"node.name": "noise filter"}},
            {"index": 11, "client": "50", "mute": false, "properties": {}},
            {"index": 12, "client": "51", "mute": false, "properties": {}}]"#;
        let clients = br#"[
            {"index": 50, "properties": {"pipewire.sec.pid": "21", "application.process.id": "2"}},
            {"index": 51, "properties": {"application.process.id": "30"}}]"#;
        let us = Us {
            mark: None,
            processes: &HashSet::from([20, 21]),
        };
        let found = streams_of(json, clients, &us);
        assert_eq!(
            found.streams,
            [
                stream(7, Some(false), None),
                stream(8, Some(true), None),
                stream(11, Some(false), None),
            ]
        );
        assert!(!found.sure, "none of them says which page's it is");
        for nonsense in [&b""[..], b"{}", &json[..json.len() / 2]] {
            assert_eq!(streams_of(nonsense, clients, &us), Found::default());
        }
    }

    #[test]
    fn knows_whose_a_stream_from_a_sandbox_is_by_its_mark() {
        // Process 2 is what the page's process is called in its sandbox, and
        // here some program of the system. Process 20 is the gate.
        let json = br#"[
            {"index": 7, "client": "50", "mute": false, "properties": {"application.process.id": "2"}},
            {"index": 8, "client": "51", "mute": false, "properties": {"application.process.id": "2"}},
            {"index": 9, "client": "52", "mute": true, "properties": {"pipewire.sec.pid": "20"}}]"#;
        let clients = br#"[
            {"index": 50, "properties": {"pipewire.sec.pid": "9", "ferestre.chat": "ab-0"}},
            {"index": 51, "properties": {"pipewire.sec.pid": "9", "ferestre.chat": "cd-0"}},
            {"index": 52, "properties": {"pipewire.sec.pid": "20", "ferestre.chat": "ab-1"}}]"#;
        let us = Us {
            mark: Some("ab"),
            processes: &HashSet::from([20]),
        };
        let found = streams_of(json, clients, &us);
        assert!(found.sure);
        assert_eq!(
            found.streams,
            [
                stream(7, Some(false), Some(0)),
                stream(9, Some(true), Some(1))
            ]
        );
    }

    #[test]
    fn is_not_sure_about_a_stream_it_cannot_read() {
        let us = Us {
            mark: Some("ab"),
            processes: &HashSet::from([20]),
        };
        let ours = r#""properties": {"ferestre.chat": "ab-1"}"#;
        let streams = |json: &str, clients: &str| {
            let found = streams_of(json.as_bytes(), clients.as_bytes(), &us);
            assert!(!found.sure, "{json}");
            found.streams
        };
        // Whose it is.
        assert_eq!(
            streams(r#"[{"index": 7, "mute": false, "properties": {}}]"#, "[]"),
            []
        );
        assert_eq!(streams(r#"[{"index": 7, "mute": false}]"#, "[]"), []);
        assert_eq!(streams(r#"["what"]"#, "[]"), []);
        let of_client = r#"[{"index": 7, "client": "50", "mute": false, "properties": {}}]"#;
        assert_eq!(streams(of_client, "[]"), []);
        assert_eq!(streams(of_client, "[{\"ind"), []);
        assert_eq!(
            streams(of_client, r#"[{"index": 50, "properties": {}}]"#),
            []
        );
        // Which one it is, and whether it is muted. The others still count.
        let json = format!(r#"[{{"mute": false, {ours}}}, {{"index": 8, "mute": false, {ours}}}]"#);
        assert_eq!(streams(&json, "[]"), [stream(8, Some(false), Some(1))]);
        assert_eq!(
            streams(&format!(r#"[{{"index": 7, {ours}}}]"#), "[]"),
            [stream(7, None, Some(1))]
        );
        // Which page's: a mark whose end the gate did not change.
        assert_eq!(
            streams(
                r#"[{"index": 7, "mute": false, "properties": {"ferestre.chat": "ab-x"}}]"#,
                "[]"
            ),
            [stream(7, Some(false), None)]
        );
    }

    #[test]
    fn leaves_the_streams_of_an_ended_process_alone() {
        let stream = |index| stream(index, Some(true), Some(0));
        let mut ending = HashSet::from([7, 8]);
        let found = |streams, sure| Found { streams, sure };
        // An answer that cannot be read does not say that one is gone.
        without(found(vec![], false), &mut ending);
        let left = without(found(vec![stream(8), stream(9)], true), &mut ending);
        assert_eq!(left, found(vec![stream(9)], true));
        // 7 is gone, and its number means nothing any more.
        assert_eq!(ending, HashSet::from([8]));
    }

    #[test]
    fn a_mute_goes_once_it_is_known_what_the_page_left_behind() {
        let found = |indexes: &[u64], sure| Found {
            streams: indexes
                .iter()
                .map(|index| stream(*index, Some(true), Some(0)))
                .collect(),
            sure,
        };
        let streams = Streams::new(1);
        let mut ending = HashSet::new();
        // Nobody was killed: these are streams of a page.
        streams.clear(0, &found(&[7], true), &mut ending);
        assert!(streams.has_let_go() && ending.is_empty());
        streams.let_go();
        // A look that began before that, and an answer that is not clear.
        streams.clear(0, &found(&[], true), &mut ending);
        streams.clear(1, &found(&[7], false), &mut ending);
        assert!(!streams.has_let_go());
        // The next call has begun, and one of these can be its stream.
        streams.watch(true);
        streams.clear(1, &found(&[7, 8], true), &mut ending);
        assert!(!streams.has_let_go());
        assert_eq!(ending, HashSet::from([7]));
        // It was hung up as well.
        streams.let_go();
        streams.watch(false);
        streams.clear(2, &found(&[8], true), &mut ending);
        assert!(streams.has_let_go());
        assert_eq!(ending, HashSet::from([7, 8]));
    }

    #[test]
    fn follows_children_of_children() {
        let parents = HashMap::from([(2, 1), (3, 2), (4, 3), (5, 1), (6, 9)]);
        assert_eq!(family(&parents, 2), HashSet::from([2, 3, 4]));
    }

    #[test]
    fn knows_its_own_parent() {
        assert_eq!(
            super::parents().get(&std::process::id()),
            Some(&std::os::unix::process::parent_id())
        );
    }
}
