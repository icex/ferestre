//! Asks Sway whether the game is still on screen, and how old it is.
//!
//! Sway leaves the keyboard with the panel when the player goes to another
//! workspace, and shows the panel over that one. Neither Wayland nor X11 tells
//! the panel about it, but Sway's own socket does (see sway-ipc(7)).

use std::cell::RefCell;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

use anyhow::{bail, Result};
use serde_json::Value;

const MAGIC: &[u8] = b"i3-ipc";
const RUN_COMMAND: u32 = 0;
const GET_TREE: u32 = 4;
const GET_VERSION: u32 = 7;
/// Far above any real tree.
const MAX_REPLY: u32 = 64 << 20;

pub struct Sway(RefCell<UnixStream>);

impl Sway {
    pub fn connect() -> Option<Self> {
        let stream = UnixStream::connect(std::env::var_os("SWAYSOCK")?).ok()?;
        let limit = Some(Duration::from_millis(200));
        stream.set_read_timeout(limit).ok()?;
        stream.set_write_timeout(limit).ok()?;
        Some(Sway(RefCell::new(stream)))
    }

    /// Whether this X11 window is on a visible workspace, and not behind
    /// another tab. Nothing if Sway does not say.
    pub fn shows(&self, window: u32) -> Option<bool> {
        let tree = ask(&mut *self.0.borrow_mut(), GET_TREE, "").ok()?;
        visible(&tree, window)
    }

    /// The newest window with Xbox's page. Sway counts its windows up.
    pub fn page(&self) -> Option<u64> {
        let tree = ask(&mut *self.0.borrow_mut(), GET_TREE, "").ok()?;
        newest_page(&tree)
    }

    /// Goes to a window. One that is new stays behind a fullscreen one unless
    /// somebody asks for it.
    pub fn go_to(&self, id: u64) {
        let command = format!("[con_id={id}] focus");
        let _ = ask(&mut *self.0.borrow_mut(), RUN_COMMAND, &command);
    }

    /// The same for a window that is known by its X11 number.
    pub fn go_to_x11(&self, window: u32) {
        let command = format!("[id={window}] focus");
        let _ = ask(&mut *self.0.borrow_mut(), RUN_COMMAND, &command);
    }

    /// Whether it draws a new surface under the older ones of the same layer,
    /// and gives those the clicks. Sway did before 1.10.
    pub fn puts_new_ones_under(&self) -> bool {
        ask(&mut *self.0.borrow_mut(), GET_VERSION, "").is_ok_and(|version| is_old(&version))
    }
}

/// What was made from Sway can count from 0 again, and is not meant.
fn is_old(version: &Value) -> bool {
    version["major"] == 1 && version["minor"].as_u64().is_some_and(|minor| minor < 10)
}

/// The header is the magic, then the length and the type in native byte order.
fn ask(mut stream: impl Read + Write, kind: u32, about: &str) -> Result<Value> {
    let mut request = MAGIC.to_vec();
    request.extend(u32::try_from(about.len())?.to_ne_bytes());
    request.extend(kind.to_ne_bytes());
    request.extend(about.as_bytes());
    stream.write_all(&request)?;
    loop {
        let mut head = [0; 14];
        stream.read_exact(&mut head)?;
        let length = u32::from_ne_bytes(head[6..10].try_into()?);
        if &head[..6] != MAGIC || length > MAX_REPLY {
            bail!("malformed reply");
        }
        let mut body = vec![0; length as usize];
        stream.read_exact(&mut body)?;
        // A reply that came too late for its question is not this one.
        if head[10..] == kind.to_ne_bytes() {
            return Ok(serde_json::from_slice(&body)?);
        }
    }
}

fn visible(node: &Value, window: u32) -> Option<bool> {
    if node["window"].as_u64() == Some(window.into()) {
        return node["visible"].as_bool();
    }
    children(node).find_map(|child| visible(child, window))
}

fn children(node: &Value) -> impl Iterator<Item = &Value> {
    ["nodes", "floating_nodes"]
        .iter()
        .filter_map(|kind| node[kind].as_array())
        .flatten()
}

/// Browsers name the window of a page after its address.
fn newest_page(node: &Value) -> Option<u64> {
    let names = [&node["app_id"], &node["window_properties"]["instance"]];
    let is_page = |name: &&Value| name.as_str().is_some_and(|n| n.contains("play.xbox.com"));
    let own = names.iter().any(is_page).then(|| node["id"].as_u64());
    children(node)
        .filter_map(newest_page)
        .chain(own.flatten())
        .max()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn asks_for_the_tree_and_finds_the_window() {
        let tree = json!({"window": null, "nodes": [
            {"nodes": [{"window": 7, "visible": false}],
             "floating_nodes": [{"window": 9, "visible": true}]},
        ]});
        let (ours, mut theirs) = UnixStream::pair().unwrap();
        let body = tree.to_string();
        let server = std::thread::spawn(move || {
            let mut request = [0; 14];
            theirs.read_exact(&mut request).unwrap();
            assert_eq!(request[..10], *b"i3-ipc\0\0\0\0");
            assert_eq!(request[10..], GET_TREE.to_ne_bytes());
            let mut reply = MAGIC.to_vec();
            reply.extend((body.len() as u32).to_ne_bytes());
            reply.extend(GET_TREE.to_ne_bytes());
            reply.extend(body.as_bytes());
            theirs.write_all(&reply).unwrap();
        });
        let sway = Sway(RefCell::new(ours));
        assert_eq!(sway.shows(9), Some(true));
        server.join().unwrap();
        // The socket is closed now, as when Sway is gone.
        assert_eq!(sway.shows(9), None);
        assert_eq!(visible(&tree, 7), Some(false));
        assert_eq!(visible(&tree, 8), None);
    }

    #[test]
    fn finds_the_newest_window_with_xboxs_page() {
        let tree = json!({"id": 1, "nodes": [
            {"id": 12, "app_id": "chrome-play.xbox.com__user_Red-Default"},
            {"id": 9, "app_id": "chromium", "name": "play.xbox.com"},
            {"id": 30, "app_id": null, "window_properties": {"instance": "game"}},
        ], "floating_nodes": [
            {"id": 20, "app_id": null, "window_properties": {"instance": "play.xbox.com__user_Red"}},
        ]});
        assert_eq!(newest_page(&tree), Some(20));
        assert_eq!(newest_page(&tree["nodes"][2]), None);
    }

    #[test]
    fn knows_an_old_sway() {
        for (major, minor, old) in [(1, 7, true), (1, 9, true), (1, 10, false), (1, 11, false)] {
            let version = json!({"variant": "sway", "major": major, "minor": minor, "patch": 1});
            assert_eq!(is_old(&version), old, "{version}");
        }
        for version in [
            json!({"major": 0, "minor": 5}),
            json!({"major": 2, "minor": 0}),
            json!({"success": false}),
        ] {
            assert!(!is_old(&version), "{version}");
        }
    }
}
