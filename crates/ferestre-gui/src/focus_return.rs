//! Back to this window when the player's game has closed or was suspended, so
//! that a controller has something to steer.
//!
//! Only if they were in the game, and have chosen nothing else since. A script
//! in KWin tells which window has the focus while a launch of ours runs. It is
//! the game's window that counts: its launch may end earlier or much later. On
//! other desktops nothing is told, and this window stays where it is.
use super::*;
use ferestre_core::bar::{self, next};
use ferestre_core::suspend::{follow_focus, Focus, Game, State};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// How long another window of the game may take to come up once one has closed:
/// a launcher's, and then the game's own.
const REPLACED_WITHIN: Duration = Duration::from_millis(1500);

#[derive(Default)]
pub(crate) struct Front {
    game: RefCell<InFront>,
    /// Ends the script, if there is one.
    over: RefCell<Option<Arc<AtomicBool>>>,
    /// Whether the player has done something in this window since it has had the
    /// focus.
    used: Cell<bool>,
}

/// The game that the player is in, or was until its window closed.
#[derive(Default)]
struct InFront {
    game: Option<Played>,
    /// Another number once they have gone on to something.
    turn: u64,
}

#[derive(Clone)]
struct Played {
    product_id: String,
    launch: stop::Launch,
}

enum Owner {
    Game(Played),
    /// The bar over it.
    Bar,
    Other,
}

impl InFront {
    /// `given`: the window that had the focus has closed, and KWin chose this one.
    fn hear(&mut self, owner: Owner, given: bool) {
        match owner {
            Owner::Game(game) => {
                self.leave();
                self.game = Some(game);
            }
            Owner::Other if !given => drop(self.leave()),
            Owner::Bar | Owner::Other => {}
        }
    }

    fn leave(&mut self) -> Option<Played> {
        self.turn += 1;
        self.game.take()
    }
}

pub(crate) fn install(ui: &Ui, app: &adw::Application) {
    let of = ui.clone();
    ui.window.connect_is_active_notify(move |window| {
        if window.is_active() {
            of.front.used.set(false);
        }
    });
    let ui = ui.clone();
    app.connect_window_removed(move |_, window| {
        if window == ui.window.upcast_ref::<gtk::Window>() {
            end(&ui);
        }
    });
}

/// A key, a button or a click in this window.
pub(crate) fn used(ui: &Ui) {
    ui.front.used.set(true);
}

/// Follow the focus while there are launches, or the game of one that has
/// ended is still in front, and not otherwise.
pub(crate) fn follow(ui: &Ui) {
    let mut over = ui.front.over.borrow_mut();
    let is_over = ui.running.borrow().is_empty() && ui.front.game.borrow().game.is_none();
    if is_over || ui.window.application().is_none() {
        return stop(&mut over);
    }
    if over.is_some() {
        return;
    }
    let ends = Arc::new(AtomicBool::new(false));
    *over = Some(ends.clone());
    let (sender, mut heard) = futures_channel::mpsc::unbounded();
    let name = format!("ferestre-focus-{}", launch_state::tag());
    std::thread::spawn(move || {
        // It fails on another desktop.
        let _ = follow_focus(&name, &ends, |focus| {
            let _ = sender.unbounded_send(focus);
        });
    });
    let ui = ui.clone();
    glib::spawn_future_local(async move {
        use futures_util::StreamExt;
        while let Some(Focus { pid, given }) = heard.next().await {
            let Some(pid) = pid else {
                closed(&ui);
                continue;
            };
            let owner = owner(&ui, pid);
            ui.front.game.borrow_mut().hear(owner, given);
            if given && pid == std::process::id() {
                // This window was behind the game. Now, and not later, when the
                // player may be steering already.
                let game = ui.front.game.borrow_mut().leave();
                if let Some(game) = game {
                    focus_soon(&ui, &game.product_id);
                }
            }
        }
    });
}

fn stop(over: &mut Option<Arc<AtomicBool>>) {
    if let Some(over) = over.take() {
        over.store(true, Ordering::Relaxed);
    }
}

/// The window closes: take the script away before this process ends.
fn end(ui: &Ui) {
    let over = ui.front.over.borrow().clone();
    stop(&mut ui.front.over.borrow_mut());
    let by = Instant::now() + Duration::from_secs(1);
    // The thread lets go of its own once it is done.
    while over
        .as_ref()
        .is_some_and(|over| Arc::strong_count(over) > 1)
        && Instant::now() < by
    {
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn owner(ui: &Ui, pid: u32) -> Owner {
    let of = |launch: &stop::Launch| window_activation::owns(launch, pid);
    // A launch can end and leave its game.
    let last = ui.front.game.borrow().game.clone();
    if let Some(game) = last.filter(|game| of(&game.launch)) {
        return Owner::Game(game);
    }
    let running = ui.running.borrow();
    if let Some((key, launch)) = running.iter().find(|(_, launch)| of(launch)) {
        Owner::Game(Played {
            product_id: key.clone(),
            launch: launch.clone(),
        })
    } else if bar::is_bar(Path::new("/proc"), pid) {
        Owner::Bar
    } else {
        Owner::Other
    }
}

/// The window with the focus has closed. If it was the game's, and no other one
/// of that launch is there soon, the game is over for the player.
fn closed(ui: &Ui) {
    let (game, turn) = {
        let front = ui.front.game.borrow();
        (front.game.clone(), front.turn)
    };
    let Some(game) = game else {
        return;
    };
    let ui = ui.clone();
    glib::spawn_future_local(async move {
        let went_on = || ui.front.game.borrow().turn != turn;
        glib::timeout_future(REPLACED_WITHIN).await;
        if went_on() {
            return;
        }
        let there = window_activation::has_window(&game.launch).await;
        if went_on() {
            return;
        }
        ui.front.game.borrow_mut().leave();
        if matches!(there, Ok(false)) {
            come_back(&ui, &game.product_id);
        }
        follow(&ui);
    });
}

/// Of the games `now`, one that was suspended since `before`, while the player
/// was in it.
pub(crate) fn put_aside<'a>(before: &[Game], now: &'a [Game]) -> Option<&'a Game> {
    let is_new = |game: &&Game| {
        let mut before = before.iter();
        before.any(|old| old.record.id == game.record.id && old.record.left_for.is_none())
    };
    now.iter()
        .filter(|game| game.state == State::Suspended && game.record.left_for.is_some())
        .find(is_new)
}

/// A game was suspended, and the window `left_for` got the focus.
pub(crate) fn suspended(ui: &Ui, product_id: &str, left_for: String) {
    if is_changing(ui) {
        return;
    }
    let another = |game: &Played| !game.product_id.eq_ignore_ascii_case(product_id);
    if ui.front.game.borrow().game.as_ref().is_some_and(another) {
        return;
    }
    let (ui, product_id) = (ui.clone(), product_id.to_string());
    glib::spawn_future_local(async move {
        if window_activation::has_focus(&left_for).await {
            come_back(&ui, &product_id);
        }
    });
}

/// Another game takes the place of the one that ends.
pub(crate) fn next_game(ui: &Ui) {
    ui.front.game.borrow_mut().leave();
    if let Some(paths) = &ui.model.borrow().paths {
        next::end_change(paths);
    }
}

fn is_changing(ui: &Ui) -> bool {
    let model = ui.model.borrow();
    model.paths.as_ref().is_some_and(next::is_changing)
}

fn come_back(ui: &Ui, product_id: &str) {
    if is_changing(ui) || *ui.closing.borrow() || !ui.window.is_visible() {
        return;
    }
    if !ui.window.is_active() {
        window_activation::raise(ui);
    }
    focus_soon(ui, product_id);
}

/// Once the page is there again after a redraw, and laid out.
fn focus_soon(ui: &Ui, product_id: &str) {
    let (window, ui) = (ui.window.clone(), ui.clone());
    let card = format!("game-{product_id}-primary");
    let frames = Cell::new(0u8);
    window.add_tick_callback(move |_, _| {
        frames.set(frames.get() + 1);
        if frames.get() < 3 {
            return glib::ControlFlow::Continue;
        }
        focus(&ui, &card);
        glib::ControlFlow::Break
    });
}

/// Focus the game's card if it is in view, or else what had the focus, so that
/// the page stays where it was. Not in a dialog, a menu or a text field, nor
/// once the player steers.
fn focus(ui: &Ui, card: &str) {
    let steers = ui.window.is_active() && ui.front.used.get();
    if steers || controller::is_elsewhere(ui) {
        return;
    }
    let content = ui.content.upcast_ref();
    let shown = |widget: &gtk::Widget| widget.is_sensitive() && in_view(ui, widget);
    if named_widget(content, card).is_some_and(|card| shown(&card)) {
        ui.last_game_focus.replace(Some(card.to_string()));
    } else if GtkWindowExt::focus(&ui.window)
        .is_some_and(|focus| focus.is_ancestor(content) && in_view(ui, &focus))
    {
        ui.window.set_focus_visible(true);
        return;
    }
    controller::focus_content(ui);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn heard(events: Vec<(Owner, bool)>) -> InFront {
        let mut front = InFront::default();
        for (owner, given) in events {
            front.hear(owner, given);
        }
        front
    }

    fn game(product_id: &str) -> Owner {
        Owner::Game(Played {
            product_id: product_id.into(),
            launch: stop::Launch::new(1, Instant::now()),
        })
    }

    fn in_front(events: Vec<(Owner, bool)>) -> Option<String> {
        heard(events).game.map(|game| game.product_id)
    }

    #[test]
    fn a_game_stays_the_players_until_they_choose_something_else() {
        use Owner::{Bar, Other};
        assert_eq!(in_front(vec![]), None);
        let a = Some("a".to_string());
        assert_eq!(in_front(vec![(game("a"), false)]), a);
        assert_eq!(in_front(vec![(game("a"), false), (Other, true)]), a);
        // With the bar over it.
        let bar = vec![(game("a"), false), (Bar, false), (Other, true)];
        assert_eq!(in_front(bar), a);
        assert_eq!(in_front(vec![(game("a"), false), (Other, false)]), None);
        // They went on to something else after it had closed.
        let went = vec![(game("a"), false), (Other, true), (Other, false)];
        assert_eq!(in_front(went), None);
        // The program that they used closed.
        let closed = vec![(game("a"), false), (Other, false), (Other, true)];
        assert_eq!(in_front(closed), None);
        // Another game has the focus, chosen or not.
        for given in [true, false] {
            let other = in_front(vec![(game("a"), false), (game("b"), given)]);
            assert_eq!(other.as_deref(), Some("b"));
        }
    }

    #[test]
    fn a_window_that_takes_the_place_of_one_that_closed_is_a_new_turn() {
        let mut front = heard(vec![(game("a"), false), (Owner::Other, true)]);
        let turn = front.turn;
        front.hear(Owner::Other, true);
        assert_eq!(front.turn, turn);
        front.hear(game("a"), false);
        assert!(front.turn != turn);
    }

    #[test]
    fn only_a_game_that_is_put_aside_from_the_front_counts() {
        let game = |id: &str, state, left_for: Option<&str>| Game {
            record: serde_json::from_value(serde_json::json!({
                "id": id, "product-id": "LOCAL-X", "name": "X", "prefix": "/x", "boot": "",
                "run": 1, "run-started": 1, "left-for": left_for,
            }))
            .unwrap(),
            state,
        };
        let (runs, held) = (State::Running, State::Suspended);
        let of = |before, now| put_aside(&[before], &[now]).is_some();
        assert!(of(game("1", runs, None), game("1", held, Some(""))));
        // It stood still before its window was away.
        assert!(of(game("1", held, None), game("1", held, Some("{1}"))));
        assert!(!of(game("1", runs, None), game("1", held, None)));
        assert!(!of(game("1", held, Some("")), game("1", held, Some(""))));
        assert!(!of(game("1", held, Some("")), game("1", runs, None)));
        // This window has never seen it run.
        assert!(!of(game("2", runs, None), game("1", held, Some(""))));
    }
}
