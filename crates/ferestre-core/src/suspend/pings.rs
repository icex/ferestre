//! Whether an X11 game still hears: its windows are asked, as a window manager does before
//! it says that a program does not answer. That changes nothing for the game.
//!
//! Wine answers for a window in the thread that the window belongs to, when the game
//! takes its next message. One that waits for the player does, also in a message box.
//! For a Wayland window only the desktop can ask, and it does so when it closes one.

use anyhow::{Context, Result};
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};
use x11rb::connection::Connection;
use x11rb::protocol::res::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{
    AtomEnum, ChangeWindowAttributesAux, ClientMessageEvent, ConnectionExt as _, EventMask, Window,
};
use x11rb::protocol::Event;

/// As long as KWin waits.
const ANSWERS_WITHIN: Duration = Duration::from_secs(5);
/// The time that a ping has, by which a window manager knows its own again.
const OURS: u32 = 1;

/// Whether any window of `pids` answers. `None` if none can be asked.
pub(super) fn answer(pids: &[u32]) -> Option<bool> {
    std::env::var_os("DISPLAY")?;
    let pids = pids.to_vec();
    let (tell, told) = channel();
    let thread = std::thread::Builder::new().name("pings".into());
    thread.spawn(move || tell.send(ping(&pids))).ok()?;
    // The X server may not answer either, which says nothing of the game.
    let answer = told.recv_timeout(ANSWERS_WITHIN * 2).ok()?;
    answer.unwrap_or_else(|error| {
        eprintln!("-- the game's windows cannot be asked: {error:#}");
        None
    })
}

fn ping(pids: &[u32]) -> Result<Option<bool>> {
    let (conn, screen) = x11rb::connect(None)?;
    conn.res_query_version(1, 2)?.reply()?;
    let root = conn.setup().roots[screen].root;
    let atom =
        |name: &str| -> Result<u32> { Ok(conn.intern_atom(false, name.as_bytes())?.reply()?.atom) };
    let (protocols, ping) = (atom("WM_PROTOCOLS")?, atom("_NET_WM_PING")?);
    let list = |window, name, kind| -> Result<Vec<u32>> {
        let list = conn.get_property(false, window, name, kind, 0, 4096)?;
        let list = list.reply()?;
        Ok(list.value32().map(Iterator::collect).unwrap_or_default())
    };
    let is_theirs = |window: Window| -> Result<bool> {
        let of = res::ClientIdSpec {
            client: window,
            mask: res::ClientIdMask::LOCAL_CLIENT_PID,
        };
        let owner = conn.res_query_client_ids(&[of])?.reply()?;
        let mut owners = owner.ids.iter().flat_map(|id| &id.value);
        Ok(owners.any(|pid| pids.contains(pid))
            && list(window, protocols, AtomEnum::ATOM)?.contains(&ping))
    };
    let mut asked = list(root, atom("_NET_CLIENT_LIST")?, AtomEnum::WINDOW)?;
    // One that has gone meanwhile is none.
    asked.retain(|window| is_theirs(*window).unwrap_or(false));
    if asked.is_empty() {
        return Ok(None);
    }
    let hears = ChangeWindowAttributesAux::new().event_mask(EventMask::SUBSTRUCTURE_NOTIFY);
    conn.change_window_attributes(root, &hears)?.check()?;
    for window in &asked {
        let message = ClientMessageEvent::new(32, *window, protocols, [ping, OURS, *window, 0, 0]);
        conn.send_event(false, *window, EventMask::NO_EVENT, message)?;
    }
    conn.flush()?;
    let by = Instant::now() + ANSWERS_WITHIN;
    while Instant::now() < by {
        let Some(event) = conn.poll_for_event().context("the X server has gone")? else {
            std::thread::sleep(Duration::from_millis(20));
            continue;
        };
        if let Event::ClientMessage(answer) = event {
            let [what, when, window, ..] = answer.data.as_data32();
            if answer.window == root && (what, when) == (ping, OURS) && asked.contains(&window) {
                return Ok(Some(true));
            }
        }
    }
    Ok(Some(false))
}
