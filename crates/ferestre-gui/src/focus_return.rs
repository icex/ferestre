//! Back to this window when the player's game has ended or was suspended, so
//! that a controller has something to steer.
//!
//! Only if they were in the game: a script in KWin tells which window has the
//! focus while a launch of ours runs. When the game's window closes, KWin gives
//! the focus to another one, and the launch ends a moment later. That one does
//! not count as the player's choice. On other desktops nothing is told, and
//! this window stays where it is.
use super::*;
use ferestre_core::bar::{self, next};
use ferestre_core::suspend::{follow_focus, Focus, Game, State};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// How long after its window a game's launch may take to end. Later the player
/// may be at work in the window that KWin chose.
const ENDS_WITHIN: Duration = Duration::from_secs(15);
/// For KWin to show what is behind a suspended game: another game, perhaps.
const SETTLES: Duration = Duration::from_millis(200);

#[derive(Default)]
pub(crate) struct Front {
    game: RefCell<InFront>,
    /// Ends the script, if there is one.
    over: RefCell<Option<Arc<AtomicBool>>>,
}

/// The launch, by its marker, whose game the player is in.
#[derive(Default)]
struct InFront {
    tag: Option<String>,
    /// When another window got the focus because the game's had closed.
    closed: Option<Instant>,
}

#[derive(Clone)]
enum Owner {
    Game(String),
    /// The bar over it.
    Bar,
    Other,
}

impl InFront {
    fn hear(&mut self, owner: Owner, given: bool, now: Instant) {
        match owner {
            Owner::Game(tag) => {
                *self = InFront {
                    tag: Some(tag),
                    closed: None,
                }
            }
            Owner::Bar => {}
            Owner::Other if given => {
                self.closed.get_or_insert(now);
            }
            Owner::Other => *self = InFront::default(),
        }
    }

    fn was(&self, tag: &str, now: Instant) -> bool {
        self.tag.as_deref() == Some(tag) && self.closed.is_none_or(|at| now - at < ENDS_WITHIN)
    }
}

/// Follow the focus while there are launches, and not otherwise.
pub(crate) fn follow(ui: &Ui) {
    let mut over = ui.front.over.borrow_mut();
    if ui.running.borrow().is_empty() || ui.window.application().is_none() {
        return stop(&mut over);
    }
    if over.is_some() {
        return;
    }
    let ends = Arc::new(AtomicBool::new(false));
    *over = Some(ends.clone());
    ui.front.game.take();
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
            let owner = owner(&ui, pid);
            ui.front
                .game
                .borrow_mut()
                .hear(owner, given, Instant::now());
        }
    });
}

fn stop(over: &mut Option<Arc<AtomicBool>>) {
    if let Some(over) = over.take() {
        over.store(true, Ordering::Relaxed);
    }
}

/// The window closes: take the script away before this process ends.
pub(crate) fn end(ui: &Ui) {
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
    let running = ui.running.borrow();
    let mut launches = running.values();
    if let Some(launch) = launches.find(|launch| window_activation::owns(launch, pid)) {
        Owner::Game(launch.tag.clone())
    } else if bar::is_bar(Path::new("/proc"), pid) {
        Owner::Bar
    } else {
        Owner::Other
    }
}

/// The launch with this marker has ended, and its game with it.
pub(crate) fn ended(ui: &Ui, product_id: &str, tag: &str) {
    if ui.front.game.borrow().was(tag, Instant::now()) {
        come_back(ui, product_id);
    }
}

/// Of the launches `now`, one that was suspended since `before`, while the
/// player was in it.
pub(crate) fn put_aside<'a>(before: &[Game], now: &'a [Game]) -> Option<&'a Game> {
    now.iter().find(|game| {
        game.state == State::Suspended
            && game.record.was_in_front
            && before
                .iter()
                .any(|old| old.record.id == game.record.id && old.state != State::Suspended)
    })
}

pub(crate) fn suspended(ui: &Ui, product_id: &str) {
    if is_changing(ui) {
        return;
    }
    let (ui, product_id) = (ui.clone(), product_id.to_string());
    glib::timeout_add_local_once(SETTLES, move || {
        let front = ui.front.game.borrow().tag.clone();
        let running = ui.running.borrow();
        let own = running.get(&product_id.to_ascii_uppercase());
        let another = front.is_some() && front.as_deref() != own.map(|launch| &*launch.tag);
        drop(running);
        if !another && suspend_ui::suspended(&ui.model.borrow(), &product_id).is_some() {
            come_back(&ui, &product_id);
        }
    });
}

/// Another game takes the place of the one that ends.
pub(crate) fn next_game(ui: &Ui) {
    ui.front.game.take();
    if let Some(paths) = &ui.model.borrow().paths {
        next::end_change(paths);
    }
}

fn is_changing(ui: &Ui) -> bool {
    ui.model
        .borrow()
        .paths
        .as_ref()
        .is_some_and(next::is_changing)
}

fn come_back(ui: &Ui, product_id: &str) {
    if is_changing(ui) || *ui.closing.borrow() || !ui.window.is_visible() {
        return;
    }
    window_activation::raise(ui);
    let (window, ui) = (ui.window.clone(), ui.clone());
    let card = format!("game-{product_id}-primary");
    let frames = Cell::new(0u8);
    // Once the page is there again after the redraw, and laid out.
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
/// the page stays where it was.
fn focus(ui: &Ui, card: &str) {
    let content = ui.content.upcast_ref();
    if ui.window.visible_dialog().is_none() {
        let shown = |widget: &gtk::Widget| widget.is_sensitive() && in_view(ui, widget);
        if named_widget(content, card).is_some_and(|card| shown(&card)) {
            ui.last_game_focus.replace(Some(card.to_string()));
        } else if GtkWindowExt::focus(&ui.window)
            .is_some_and(|focus| focus.is_ancestor(content) && in_view(ui, &focus))
        {
            ui.window.set_focus_visible(true);
            return;
        }
    }
    controller::focus_content(ui);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn heard(events: &[(Owner, bool)]) -> InFront {
        let mut front = InFront::default();
        for (owner, given) in events {
            front.hear(owner.clone(), *given, Instant::now());
        }
        front
    }

    fn game(tag: &str) -> Owner {
        Owner::Game(tag.into())
    }

    #[test]
    fn a_game_that_closes_in_front_was_the_players() {
        let now = Instant::now;
        assert!(heard(&[(game("a"), false)]).was("a", now()));
        assert!(heard(&[(game("a"), false), (Owner::Other, true)]).was("a", now()));
        // With the bar over it.
        let bar = [
            (game("a"), false),
            (Owner::Bar, false),
            (Owner::Other, true),
        ];
        assert!(heard(&bar).was("a", now()));
        assert!(!heard(&[]).was("a", now()));
    }

    #[test]
    fn a_game_that_the_player_left_was_not() {
        let now = Instant::now;
        let left = [(game("a"), false), (Owner::Other, false)];
        assert!(!heard(&left).was("a", now()));
        // They went on to something else after it had closed.
        let went = [
            (game("a"), false),
            (Owner::Other, true),
            (Owner::Other, false),
        ];
        assert!(!heard(&went).was("a", now()));
        // The program that they used closed.
        let closed = [
            (game("a"), false),
            (Owner::Other, false),
            (Owner::Other, true),
        ];
        assert!(!heard(&closed).was("a", now()));
        // Another game has the focus, chosen or not.
        for given in [true, false] {
            let other = heard(&[(game("a"), false), (game("b"), given)]);
            assert!(!other.was("a", now()) && other.was("b", now()));
        }
    }

    #[test]
    fn a_launch_that_ends_long_after_its_window_brings_nothing_back() {
        let mut front = heard(&[(game("a"), false), (Owner::Other, true)]);
        let later = Instant::now() + ENDS_WITHIN;
        front.hear(Owner::Other, true, later);
        assert!(!front.was("a", later));
        // It opened another window instead.
        front.hear(game("a"), true, later);
        assert!(front.was("a", later + ENDS_WITHIN));
    }

    #[test]
    fn only_a_game_that_is_put_aside_from_the_front_counts() {
        let game = |id: &str, state, was_in_front| Game {
            record: serde_json::from_value(serde_json::json!({
                "id": id, "product-id": "LOCAL-X", "name": "X", "prefix": "/x", "boot": "",
                "run": 1, "run-started": 1, "was-in-front": was_in_front,
            }))
            .unwrap(),
            state,
        };
        let (runs, held) = (State::Running, State::Suspended);
        let of = |before, now| put_aside(&[before], &[now]).is_some();
        assert!(of(game("1", runs, false), game("1", held, true)));
        assert!(!of(game("1", runs, false), game("1", held, false)));
        assert!(!of(game("1", held, true), game("1", held, true)));
        assert!(!of(game("1", held, true), game("1", runs, true)));
        // This window has never seen it run.
        assert!(!of(game("2", runs, false), game("1", held, true)));
    }
}
