//! Keep the screen on for games another launcher runs, however they were
//! started.
//!
//! `ferestre run` holds the screen and sleep inhibition for the games it
//! starts, and leaves a watcher behind for one it hands to Steam or the Epic
//! Games Launcher (see `ferestre_core::keep_awake`). A game started from that
//! launcher itself never passes through `run`. While the window is open, it
//! looks every few seconds for the imported Steam and Epic games running in
//! their prefixes, and holds the same inhibition while any of them is.

use crate::Ui;
use ferestre_core::keep_awake::{self, KeepAwake};
use ferestre_core::running;
use gtk::{gio, glib};
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

const EVERY: Duration = Duration::from_secs(10);
/// A game that restarts itself, or a launcher between a patch and the game,
/// is gone for a moment.
const GONE_FOR: Duration = Duration::from_secs(20);

struct Held {
    _awake: KeepAwake,
    last_seen: Instant,
}

pub fn install(ui: &Ui) {
    if std::env::var_os("FERESTRE_NO_KEEP_AWAKE").is_some() {
        return;
    }
    let held: Rc<RefCell<HashMap<String, Held>>> = Rc::default();
    let busy = Rc::new(std::cell::Cell::new(false));
    let ui = ui.clone();
    glib::timeout_add_local(EVERY, move || {
        if busy.get() {
            return glib::ControlFlow::Continue;
        }
        // (id, name, the prefix's pfx) for each game another launcher runs.
        let watched: Vec<(String, String, PathBuf)> = ui
            .model
            .borrow()
            .recipes
            .iter()
            .filter(|r| r.launch.other_launcher().is_some())
            .filter_map(|r| {
                let prefix = r.install.prefix.as_deref()?;
                Some((
                    r.title.product_id.to_ascii_uppercase(),
                    r.title.name.clone(),
                    PathBuf::from(prefix).join("pfx"),
                ))
            })
            .collect();
        if watched.is_empty() && held.borrow().is_empty() {
            return glib::ControlFlow::Continue;
        }
        busy.set(true);
        let (held, busy) = (held.clone(), busy.clone());
        glib::spawn_future_local(async move {
            // /proc is read off the main thread.
            let running = gio::spawn_blocking(move || {
                watched
                    .into_iter()
                    .filter(|(_, _, pfx)| !running::running_in(pfx).is_empty())
                    .map(|(id, name, _)| (id, name))
                    .collect::<Vec<_>>()
            })
            .await
            .unwrap_or_default();
            let now = Instant::now();
            let mut held = held.borrow_mut();
            for (id, name) in running {
                held.entry(id)
                    .and_modify(|h| h.last_seen = now)
                    .or_insert_with(|| Held {
                        _awake: keep_awake::hold(&format!("Playing {name}")),
                        last_seen: now,
                    });
            }
            held.retain(|_, h| now.duration_since(h.last_seen) < GONE_FOR);
            busy.set(false);
        });
        glib::ControlFlow::Continue
    });
}
