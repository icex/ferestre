//! Stands in for `ferestre-overlay` in the tests of the launch and of what
//! opens the bar: everything but the bar itself. It writes one JSON object per
//! line to standard output, and goes, as the overlay must, once nothing has
//! needed it for a while.
//!
//! `bar_stand_in set-up` does what Settings does for a shortcut that has just
//! been saved, and writes what came of it. `bar_stand_in look-again` does what
//! it does when the player comes back to it.

use ferestre_core::bar::hold::Hold;
use ferestre_core::bar::overlay::Overlay;
use ferestre_core::bar::start::Idle;
use ferestre_core::paths::Paths;
use ferestre_trigger::Dirs;
use serde_json::json;
use std::cell::RefCell;
use std::time::{Duration, Instant};

fn say(event: serde_json::Value) {
    println!("{event}");
}

fn main() {
    let paths = Paths::from_env().expect("paths");
    let runtime = paths.var("XDG_RUNTIME_DIR").expect("XDG_RUNTIME_DIR");
    let dirs = Dirs {
        runtime: runtime.into(),
        config: paths.config_dir().into(),
        state: paths.state_dir().into(),
    };
    if std::env::args().nth(1).as_deref() == Some("set-up") {
        let keys = ferestre_core::settings::in_game_bar_shortcut(&dirs.config).expect("settings");
        let state =
            glib::MainContext::default().block_on(ferestre_trigger::set_up(&keys, &dirs, ""));
        return say(json!(state));
    }
    if std::env::args().nth(1).as_deref() == Some("look-again") {
        glib::MainContext::default().block_on(ferestre_trigger::look_again(&dirs));
        return say(json!(ferestre_trigger::state(&dirs.state)));
    }
    let Some(overlay) = Overlay::start(&dirs.runtime, false, || {}).expect("the socket") else {
        return say(json!({"event": "second"}));
    };
    let env: Vec<String> = std::env::vars().map(|(name, _)| name).collect();
    say(
        json!({"event": "started", "pid": std::process::id(), "env": env,
               "args": std::env::args().count() - 1}),
    );
    let main_loop = glib::MainLoop::new(None, false);
    let triggers = ferestre_trigger::start(
        &dirs,
        &Hold::default(),
        |toggle| say(json!({"event": "toggle", "source": toggle.source})),
        |end| say(json!({"event": "end-chat", "end": end})),
        {
            let before = std::sync::Mutex::new(usize::MAX);
            move |pads| {
                let mut before = before.lock().unwrap();
                if std::mem::replace(&mut *before, pads.len()) != pads.len() {
                    say(json!({"event": "pads", "count": pads.len()}));
                }
            }
        },
    );
    let known = RefCell::new((Vec::new(), Idle::default()));
    let quit = main_loop.clone();
    glib::timeout_add_local(Duration::from_millis(50), move || {
        let (before, idle) = &mut *known.borrow_mut();
        let now = overlay.launches();
        if now != *before {
            triggers.set_game_running(!now.is_empty());
            say(json!({"event": "launches", "launches": now}));
            *before = now;
        }
        if idle.is_over(!before.is_empty(), Instant::now()) {
            say(json!({"event": "idle"}));
            quit.quit();
            return glib::ControlFlow::Break;
        }
        glib::ControlFlow::Continue
    });
    main_loop.run();
}
