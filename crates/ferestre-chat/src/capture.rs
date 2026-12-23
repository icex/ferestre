//! Mutes this chat's own recording streams in the sound server.
//!
//! This is the first way to mute. The page is not asked, cannot undo it, and
//! goes on sending silence, so that its call stays in step. WebKit has a mute
//! of its own, but it closes the stream, and in tests speech then arrived late
//! by as long as the mute had lasted. It is kept for when this one cannot be
//! confirmed.
//!
//! It goes through `pactl`, which works with PipeWire and PulseAudio.

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};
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

/// Kills all that came from this process. A page that is busy would otherwise
/// go on without its window, and with the microphone.
pub fn kill_children() {
    // One can start another before it is hit.
    for _ in 0..3 {
        let own = std::process::id();
        for process in family(&parents(), own) {
            if process != own {
                unsafe { libc::kill(process as libc::pid_t, libc::SIGKILL) };
            }
        }
        std::thread::sleep(Duration::from_millis(20));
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
    if streams.trim_ascii() == b"[]" {
        // Most looks end here: the rest takes longer.
        return Some(Vec::new());
    }
    let clients = pactl(&["-f", "json", "list", "clients"])?;
    let family = family(&parents(), std::process::id());
    Some(streams_of(&streams, &clients, &family))
}

/// What the streams should be, for the two threads that see to it.
#[derive(Default)]
pub struct Streams {
    muted: AtomicBool,
    watched: AtomicBool,
    /// The streams of a page whose process was ended. They can be there for a
    /// moment longer, and stay as they are until they are gone.
    ending: Mutex<HashSet<u64>>,
}

impl Streams {
    /// Mutes or unmutes now. False if that could not be confirmed.
    pub fn set(&self, muted: bool) -> bool {
        self.muted.store(muted, Ordering::SeqCst);
        // The other thread may be in the middle of it, with the old wish.
        self.soon()
            .is_some_and(|mut ending| mute(muted, &mut ending).is_some_and(|look| look.right()))
    }

    fn soon(&self) -> Option<MutexGuard<'_, HashSet<u64>>> {
        for _ in 0..20 {
            if let Ok(ending) = self.ending.try_lock() {
                return Some(ending);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        None
    }

    /// Sees to a stream that started since. Returns how many there are, or
    /// nothing if the sound server does not say, or not that all are as wanted.
    pub fn look_again(&self) -> Option<usize> {
        let mut ending = self.ending.lock().ok()?;
        mute(self.muted(), &mut ending)
            .filter(|look| look.as_wanted)
            .map(|look| look.streams)
    }

    /// Ends the mute with the process that recorded, which must have been
    /// killed before this. What is left of its streams stays muted. False if
    /// the sound server does not answer: then the mute stays.
    pub fn let_go(&self) -> bool {
        if !self.muted() {
            return true;
        }
        let Some(mut ending) = self.soon() else {
            return false;
        };
        let Some(streams) = own_streams() else {
            return false;
        };
        ending.extend(streams.iter().map(|stream| stream.index));
        self.muted.store(false, Ordering::SeqCst);
        true
    }

    /// Whether a page could be recording, so that somebody has to look.
    pub fn watch(&self, on: bool) {
        self.watched.store(on, Ordering::SeqCst);
    }

    pub fn watched(&self) -> bool {
        self.watched.load(Ordering::SeqCst)
    }

    pub fn muted(&self) -> bool {
        self.muted.load(Ordering::SeqCst)
    }
}

/// What a look at this program's recording streams found.
struct Look {
    streams: usize,
    as_wanted: bool,
}

impl Look {
    /// True only if there are any, and all of them are as wanted.
    fn right(&self) -> bool {
        self.streams > 0 && self.as_wanted
    }
}

/// Drops the streams of a process that was ended, and forgets those of them
/// that are gone.
fn without(streams: Vec<Stream>, ending: &mut HashSet<u64>) -> Vec<Stream> {
    ending.retain(|index| streams.iter().any(|stream| stream.index == *index));
    streams
        .into_iter()
        .filter(|stream| !ending.contains(&stream.index))
        .collect()
}

/// Mutes or unmutes this program's recording streams, and asks the sound
/// server whether they are. Nothing if it does not answer.
fn mute(on: bool, ending: &mut HashSet<u64>) -> Option<Look> {
    let streams = without(own_streams()?, ending);
    let wrong: Vec<_> = streams.iter().filter(|stream| stream.muted != on).collect();
    if wrong.is_empty() {
        return Some(Look {
            streams: streams.len(),
            as_wanted: true,
        });
    }
    for stream in wrong {
        let index = stream.index.to_string();
        // One can end in between, and the others still have to be muted.
        pactl(&["set-source-output-mute", &index, if on { "1" } else { "0" }]);
    }
    let streams = without(own_streams()?, ending);
    Some(Look {
        streams: streams.len(),
        as_wanted: streams.iter().all(|stream| stream.muted == on),
    })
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
    fn leaves_the_streams_of_an_ended_process_alone() {
        let stream = |index| Stream { index, muted: true };
        let mut ending = HashSet::from([7, 8]);
        let left = without(vec![stream(8), stream(9)], &mut ending);
        assert_eq!(left, [stream(9)]);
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
