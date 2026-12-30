//! Taking the pointer from a game that stands still.
//!
//! For a game that keeps the pointer in its window Wine grabs it in the X server,
//! at a window of its own that nobody sees, and does so once more if the game asks
//! just after it has lost the focus. One that stands still never gives it back.
//! Until it goes on no other X11 window gets a click, and the next Windows game
//! stays black: its Wine waits for the pointer, without an end.
//!
//! The X server ends such a grab once its window is not shown, so that is done
//! here. Wine shows it again, and grabs again, when the game is back in front.

use anyhow::{Context, Result};
use std::sync::mpsc::channel;
use std::time::Duration;
use x11rb::connection::Connection;
use x11rb::protocol::res::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{ConnectionExt as _, MapState, Window, WindowClass};

/// How long the X server may take. Any other client can hold it up.
const ANSWERS_WITHIN: Duration = Duration::from_secs(2);

/// Take the pointer from `pids`, which stand still. Does nothing on a desktop
/// without X11.
pub(super) fn release(pids: &[u32]) -> Result<()> {
    if std::env::var_os("DISPLAY").is_none() {
        return Ok(());
    }
    let pids = pids.to_vec();
    let (tell, told) = channel();
    let thread = std::thread::Builder::new().name("pointer".into());
    thread.spawn(move || tell.send(hide_grabbed(&pids)))?;
    told.recv_timeout(ANSWERS_WITHIN)
        .context("the X server does not answer")?
}

/// KWin has a window like Wine's over the whole screen, and others may have one, so
/// only those of `pids` are touched. That is the server's word, not the window's.
fn hide_grabbed(pids: &[u32]) -> Result<()> {
    let (conn, screen) = x11rb::connect(None)?;
    conn.res_query_version(1, 2)?.reply()?;
    let root = conn.setup().roots[screen].root;
    let is_grabbed = |window: Window| -> Result<bool> {
        let is = conn.get_window_attributes(window)?.reply()?;
        if is.class != WindowClass::INPUT_ONLY || is.map_state != MapState::VIEWABLE {
            return Ok(false);
        }
        let of = res::ClientIdSpec {
            client: window,
            mask: res::ClientIdMask::LOCAL_CLIENT_PID,
        };
        let owner = conn.res_query_client_ids(&[of])?.reply()?;
        Ok((owner.ids.iter().flat_map(|id| &id.value)).any(|pid| pids.contains(pid)))
    };
    for window in conn.query_tree(root)?.reply()?.children {
        // One that has gone meanwhile holds nothing.
        if is_grabbed(window).unwrap_or(false) {
            conn.unmap_window(window)?.check()?;
        }
    }
    Ok(())
}
