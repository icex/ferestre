//! Asks Sway whether the game is still on screen.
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
const GET_TREE: u32 = 4;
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
        let tree = ask(&mut *self.0.borrow_mut(), GET_TREE).ok()?;
        visible(&tree, window)
    }
}

/// The header is the magic, then the length and the type in native byte order.
fn ask(mut stream: impl Read + Write, kind: u32) -> Result<Value> {
    let mut request = MAGIC.to_vec();
    request.extend(0u32.to_ne_bytes());
    request.extend(kind.to_ne_bytes());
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
    ["nodes", "floating_nodes"]
        .iter()
        .filter_map(|kind| node[kind].as_array())
        .flatten()
        .find_map(|child| visible(child, window))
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
}
