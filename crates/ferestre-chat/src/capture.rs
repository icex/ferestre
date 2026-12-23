//! Mutes this chat's own recording streams in the sound server.
//!
//! This is the first way to mute. The page is not asked, cannot undo it, and
//! goes on sending silence, so that its call stays in step. WebKit has a mute
//! of its own, but it closes the stream, and in tests speech then arrived late
//! by as long as the mute had lasted. It is kept for when this one cannot be
//! confirmed, and for a page that asks for a microphone while muted.
//!
//! It goes through `pactl`, which works with PipeWire and PulseAudio.

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use serde_json::Value;

/// A recording stream, by the sound server's number for it.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub struct Stream {
    pub index: u64,
    pub muted: bool,
}

/// The recording streams of these processes, from `pactl`'s JSON. A program
/// that speaks PipeWire itself has its process only on its client's entry,
/// and there by the sound server's own word.
fn streams_of(streams: &[u8], clients: &[u8], processes: &HashSet<u32>) -> Vec<Stream> {
    let list = |json| match serde_json::from_slice(json) {
        Ok(Value::Array(list)) => list,
        _ => Vec::new(),
    };
    let is_ours = |entry: &Value| {
        ["pipewire.sec.pid", "application.process.id"]
            .iter()
            .filter_map(|name| entry["properties"][name].as_str()?.parse().ok())
            .any(|id| processes.contains(&id))
    };
    // An index is a number in one list and a text in the other.
    let index = |value: &Value| match value {
        Value::String(text) => text.parse().ok(),
        value => value.as_u64(),
    };
    let clients: HashSet<u64> = list(clients)
        .iter()
        .filter(|client| is_ours(client))
        .filter_map(|client| index(&client["index"]))
        .collect();
    list(streams)
        .iter()
        .filter(|stream| {
            is_ours(stream) || index(&stream["client"]).is_some_and(|id| clients.contains(&id))
        })
        .filter_map(|stream| {
            Some(Stream {
                index: index(&stream["index"])?,
                muted: stream["mute"].as_bool()?,
            })
        })
        .collect()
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
    let mut child = Command::new("pactl")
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

fn own_streams() -> Option<Vec<Stream>> {
    let streams = pactl(&["-f", "json", "list", "source-outputs"])?;
    let clients = pactl(&["-f", "json", "list", "clients"])?;
    let family = family(&parents(), std::process::id());
    Some(streams_of(&streams, &clients, &family))
}

/// What the streams should be, for the two threads that see to it.
#[derive(Default)]
pub struct Streams {
    muted: AtomicBool,
    busy: Mutex<()>,
}

impl Streams {
    /// Mutes or unmutes now. False if that could not be confirmed.
    pub fn set(&self, muted: bool) -> bool {
        self.muted.store(muted, Ordering::SeqCst);
        // The other thread may be in the middle of it, with the old wish.
        for _ in 0..20 {
            if let Ok(_busy) = self.busy.try_lock() {
                return mute(muted);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        false
    }

    /// Sees to a stream that started since.
    pub fn look_again(&self) {
        if let Ok(_busy) = self.busy.lock() {
            mute(self.muted.load(Ordering::SeqCst));
        }
    }

    /// The call is over, and its mute with it.
    pub fn forget(&self) {
        self.muted.store(false, Ordering::SeqCst);
    }

    pub fn muted(&self) -> bool {
        self.muted.load(Ordering::SeqCst)
    }
}

/// Mutes or unmutes this program's recording streams. True only if there are
/// any and the sound server then says that all of them are as wanted.
fn mute(on: bool) -> bool {
    let set = || {
        let streams = own_streams()?;
        let wrong: Vec<_> = streams.iter().filter(|stream| stream.muted != on).collect();
        if wrong.is_empty() {
            return Some(!streams.is_empty());
        }
        for stream in wrong {
            let index = stream.index.to_string();
            pactl(&["set-source-output-mute", &index, if on { "1" } else { "0" }])?;
        }
        Some(own_streams()?.iter().all(|stream| stream.muted == on))
    };
    set().unwrap_or(false)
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
            {"index": 10, "mute": false, "properties": {}},
            {"index": 11, "client": "50", "mute": false, "properties": {}},
            {"index": 12, "client": "51", "mute": false, "properties": {}}]"#;
        let clients = br#"[
            {"index": 50, "properties": {"pipewire.sec.pid": "21", "application.process.id": "2"}},
            {"index": 51, "properties": {"application.process.id": "30"}}]"#;
        let ours = HashSet::from([20, 21]);
        assert_eq!(
            streams_of(json, clients, &ours),
            [
                Stream {
                    index: 7,
                    muted: false
                },
                Stream {
                    index: 8,
                    muted: true
                },
                Stream {
                    index: 11,
                    muted: false
                }
            ]
        );
        assert_eq!(streams_of(b"", b"", &ours), []);
        assert_eq!(streams_of(b"{}", b"[]", &ours), []);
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
