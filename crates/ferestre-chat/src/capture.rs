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
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use serde_json::Value;

use crate::gate::{self, Gate};

/// A recording stream, by the sound server's number for it.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub struct Stream {
    pub index: u64,
    /// Nothing if the sound server does not say.
    pub muted: Option<bool>,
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

impl Us<'_> {
    /// Whether an entry is ours. Nothing if it does not say whose it is.
    fn own(&self, entry: &Value) -> Option<bool> {
        let properties = &entry["properties"];
        if self.mark.is_some() && properties[gate::MARK_NAME].as_str() == self.mark {
            return Some(true);
        }
        let ids: Vec<u32> = ["pipewire.sec.pid", "application.process.id"]
            .iter()
            .filter_map(|name| properties[name].as_str()?.parse().ok())
            .collect();
        (!ids.is_empty()).then(|| ids.iter().any(|id| self.processes.contains(id)))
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
    let clients: HashMap<u64, Option<bool>> = list(clients)
        .unwrap_or_default()
        .iter()
        .filter_map(|client| Some((index(&client["index"])?, us.own(client))))
        .collect();
    let mut found = Found {
        streams: Vec::new(),
        sure: true,
    };
    for stream in &streams {
        let client = index(&stream["client"]).and_then(|client| *clients.get(&client)?);
        match (us.own(stream), client) {
            (Some(true), _) | (_, Some(true)) => {}
            (Some(false), _) | (_, Some(false)) => continue,
            _ if is_the_servers(stream) => continue,
            _ => {
                found.sure = false;
                continue;
            }
        }
        let muted = stream["mute"].as_bool();
        found.sure &= muted.is_some();
        match index(&stream["index"]) {
            Some(index) => found.streams.push(Stream { index, muted }),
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
/// go on without its window, and with the microphone.
pub fn kill_children() {
    // One can start another before it is hit.
    for _ in 0..3 {
        for process in descendants() {
            unsafe { libc::kill(process as libc::pid_t, libc::SIGKILL) };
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

/// Fails after a third of a second: a sound server that hangs must not hold
/// up a mute.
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
    let data = done.recv_timeout(Duration::from_millis(330));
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

/// What the streams should be, for the threads that see to it.
#[derive(Default)]
pub struct Streams {
    pub gate: Arc<Gate>,
    watched: AtomicBool,
    /// The streams of a page whose process was ended. They can be there for a
    /// moment longer, and stay as they are until they are gone.
    ending: Mutex<HashSet<u64>>,
}

impl Streams {
    /// Mutes or unmutes whatever is not as the gate is. Returns how many
    /// streams there are, or nothing if the sound server does not say clearly.
    pub fn look_again(&self) -> Option<usize> {
        let mut ending = self.ending.lock().ok()?;
        let found = without(own_streams(), &mut ending);
        let muted = !self.gate.is_open();
        let wrong: Vec<_> = found
            .streams
            .iter()
            .filter(|it| it.muted != Some(muted))
            .collect();
        for stream in wrong {
            let index = stream.index.to_string();
            // One can end in between, and the others still have to be muted.
            pactl(&[
                "set-source-output-mute",
                &index,
                if muted { "1" } else { "0" },
            ]);
        }
        found.sure.then_some(found.streams.len())
    }

    /// Lets the mute end with the process that recorded, which must have been
    /// killed before this. What is left of its streams stays muted. False if
    /// the sound server does not answer: then the mute stays.
    pub fn let_go(&self) -> bool {
        let Some(mut ending) = self.soon() else {
            return false;
        };
        let found = own_streams();
        ending.extend(found.streams.iter().map(|stream| stream.index));
        found.sure
    }

    /// The other thread may be in the middle of it.
    fn soon(&self) -> Option<MutexGuard<'_, HashSet<u64>>> {
        for _ in 0..20 {
            if let Ok(ending) = self.ending.try_lock() {
                return Some(ending);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        None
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
        assert!(found.sure);
        assert_eq!(
            found.streams,
            [
                Stream {
                    index: 7,
                    muted: Some(false)
                },
                Stream {
                    index: 8,
                    muted: Some(true)
                },
                Stream {
                    index: 11,
                    muted: Some(false)
                }
            ]
        );
        for nonsense in [&b""[..], b"{}", &json[..json.len() / 2]] {
            assert_eq!(streams_of(nonsense, clients, &us), Found::default());
        }
    }

    #[test]
    fn knows_a_stream_from_a_sandbox_by_its_mark() {
        // Process 2 is what the page's process is called in its sandbox, and
        // here some program of the system.
        let json = br#"[
            {"index": 7, "client": "50", "mute": false, "properties": {"application.process.id": "2"}},
            {"index": 8, "client": "51", "mute": false, "properties": {"application.process.id": "2"}}]"#;
        let clients = br#"[
            {"index": 50, "properties": {"pipewire.sec.pid": "9", "ferestre.chat": "ab"}},
            {"index": 51, "properties": {"pipewire.sec.pid": "9", "ferestre.chat": "cd"}}]"#;
        let us = Us {
            mark: Some("ab"),
            processes: &HashSet::from([20]),
        };
        let found = streams_of(json, clients, &us);
        assert!(found.sure);
        assert_eq!(
            found.streams.iter().map(|it| it.index).collect::<Vec<_>>(),
            [7]
        );
    }

    #[test]
    fn is_not_sure_about_a_stream_it_cannot_read() {
        let us = Us {
            mark: Some("ab"),
            processes: &HashSet::from([20]),
        };
        let ours = r#""properties": {"ferestre.chat": "ab"}"#;
        let streams = |json: &str, clients: &str| {
            let found = streams_of(json.as_bytes(), clients.as_bytes(), &us);
            assert!(!found.sure, "{json}");
            found.streams
        };
        let stream = |index, muted| Stream { index, muted };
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
        assert_eq!(streams(&json, "[]"), [stream(8, Some(false))]);
        assert_eq!(
            streams(&format!(r#"[{{"index": 7, {ours}}}]"#), "[]"),
            [stream(7, None)]
        );
    }

    #[test]
    fn leaves_the_streams_of_an_ended_process_alone() {
        let stream = |index| Stream {
            index,
            muted: Some(true),
        };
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
