//! Games: the ones played last, as in the sidebar of Ferestre's window, to go to
//! one that runs or to play another one in place of this.
//!
//! The game in front is suspended at once if Settings says so and it can be
//! ([`Aside`]). Otherwise one that runs comes to the front beside it
//! ([`Act::GoTo`]), and for any other the bar asks first. The worker's part is at
//! the end: it reads the list while somebody looks at it, and [`change`] has the
//! one game make room and Ferestre start the other.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use ferestre_core::bar::next::{self, NoRoom};
use ferestre_core::bar::overlay::Overlay;
use ferestre_core::bar::Launch;
use ferestre_core::notify;
use ferestre_core::paths::Paths;
use ferestre_core::recent::{self, Recent as Game, State as Now};
use ferestre_core::settings;
use ferestre_core::suspend;
use gtk::glib;
use gtk::prelude::*;
use serde::{Deserialize, Serialize};

use crate::draw::icon;
use crate::pictures::{Pictures, Place};
use crate::state::{List, Request, State, Stop};
use crate::widgets::{action, column, label, message, name, row, wrapped, Act, Acts};

/// The second click of a double one is not an answer to the question that the
/// first one brought up.
const DOUBLE_CLICK: Duration = Duration::from_millis(500);

/// The icon beside the words for its state.
fn shape(state: Now) -> &'static str {
    match state {
        Now::Running => "play",
        Now::Downloading(_) | Now::Update => "update",
        Now::Unavailable => "lock",
        Now::Issues | Now::NotPlayable => "warning",
        Now::Ready | Now::Starting | Now::Stopping | Now::Suspended | Now::Paused | Now::Queued => {
            "waiting"
        }
    }
}

fn runs(state: Now) -> bool {
    matches!(state, Now::Starting | Now::Running | Now::Stopping)
}

/// Closing a game for one that cannot start would be for nothing. An update
/// that waits is not in the way: a game on the list is all there.
fn can_start(state: Now) -> bool {
    !matches!(state, Now::Downloading(_) | Now::Unavailable)
}

/// The list, or that it could not be read.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Played {
    Last(Vec<Game>),
    Unreadable,
}

/// Whether the game in front is suspended for another one that is chosen.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Aside {
    /// Settings does not say so. The player is asked.
    #[default]
    Ask,
    AtOnce,
    /// Settings does, but it cannot be now, and why. The player is asked.
    Cannot(String),
}

/// Why the player is still in the game that they were in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Stays {
    /// The game did not take the request to close.
    NotAsked,
    /// It could not be told from another program, so nothing was asked.
    Unclear,
    /// It was asked and did not close.
    Open,
    /// It was to be suspended, and was not. Its launch says why.
    NotSuspended,
    /// Another game has been asked to make room already.
    Busy,
    /// The other game runs and has no window that is known.
    NoWindow,
}

impl Stays {
    /// For the player who chose `other` over `game`.
    fn text(self, game: &str, other: &str) -> (String, String) {
        let open = format!("{game} is still open");
        match self {
            Stays::NotAsked => (
                open,
                format!("It did not take the request to close, so {other} was not started. Try again in a moment."),
            ),
            Stays::Unclear => (
                open,
                format!("It can't be told apart from another program, so nothing was closed and {other} was not started."),
            ),
            Stays::Open => (
                open,
                format!("It did not close, so {other} was not started. It may be asking you something: close the bar to see."),
            ),
            Stays::NotSuspended => (
                format!("{game} is still running"),
                format!("It was not suspended, so {other} was not started."),
            ),
            Stays::Busy => (
                "Another game is about to start".into(),
                format!("Wait for that one first. {other} was not started."),
            ),
            Stays::NoWindow => (
                format!("{other} shows no window yet"),
                "It runs, but there is nothing to go to. Try again in a moment.".into(),
            ),
        }
    }
}

/// What came of a choice, with the names of both games.
pub struct Outcome {
    pub launch: String,
    pub game: String,
    pub other: String,
    pub stays: Stays,
}

impl Outcome {
    /// For a player who does not look at the widget. Off the main thread.
    pub fn notify(self) {
        let (title, _) = self.stays.text(&self.game, &self.other);
        notify::desktop(&title, &format!("{} was not started.", self.other));
    }
}

/// What the widget is on.
#[derive(Clone, Debug, PartialEq)]
enum Page {
    List,
    /// Whether to close the game for this one.
    Ask(Game),
    /// The game was asked to close for this one.
    Wait(Game),
    /// Nothing came of this one, and why.
    Told(Game, String, String),
}

/// What there is to draw. The same again leaves the widget alone.
#[derive(Clone, PartialEq)]
struct Shown {
    page: Page,
    played: Option<Played>,
    front: Option<Launch>,
    aside: Aside,
}

pub struct Games {
    pub root: gtk::Box,
    acts: Acts,
    pictures: Rc<Pictures>,
    shown: RefCell<Shown>,
    /// The buttons and lines of the list, by product.
    rows: RefCell<Vec<(String, gtk::Widget)>>,
    asked: Cell<Option<Instant>>,
    /// The bar closes for another game. One choice is enough.
    leaving: Cell<bool>,
    /// How far down the list was.
    scrolled: Cell<f64>,
    /// The game that a step back leads to.
    left: RefCell<Option<String>>,
}

impl Games {
    pub fn new(acts: &Acts, pictures: &Rc<Pictures>) -> Rc<Self> {
        let games = Rc::new(Games {
            root: column(0),
            acts: acts.clone(),
            pictures: pictures.clone(),
            shown: RefCell::new(Shown {
                page: Page::List,
                played: None,
                front: None,
                aside: Aside::Ask,
            }),
            rows: RefCell::default(),
            asked: Cell::new(None),
            leaving: Cell::new(false),
            scrolled: Cell::new(0.0),
            left: RefCell::default(),
        });
        games.draw();
        games
    }

    pub fn render(self: &Rc<Self>, state: &State) {
        let page = self.shown.borrow().page.clone();
        let aside = match state.stop {
            // Since the list was read.
            Some(Stop::Asked) if state.aside == Aside::AtOnce => {
                Aside::Cannot("The game is closing.".into())
            }
            _ => state.aside.clone(),
        };
        self.show(Shown {
            page,
            played: state.games.clone(),
            front: state.launch.clone(),
            aside,
        });
    }

    /// For another game.
    pub fn reset(self: &Rc<Self>) {
        self.leaving.set(false);
        self.turn(Page::List);
    }

    /// For a bar that opens: the top of the list, and no question. What came of
    /// the last choice stays until it was read.
    pub fn open(self: &Rc<Self>) {
        self.leaving.set(false);
        if matches!(self.shown.borrow().page, Page::Ask(_)) {
            self.reset();
        }
        self.scrolled.set(0.0);
        if let Some(list) = self.scroller() {
            list.vadjustment().set_value(0.0);
        }
    }

    fn scroller(&self) -> Option<gtk::ScrolledWindow> {
        self.root.first_child().and_downcast()
    }

    /// One step back. False if the list is there, or a game is closing.
    pub fn back(self: &Rc<Self>) -> bool {
        let page = self.shown.borrow().page.clone();
        let (Page::Ask(game) | Page::Told(game, ..)) = page else {
            return false;
        };
        self.left.replace(Some(game.product_id));
        self.reset();
        true
    }

    /// What came of the player's choice.
    pub fn hear(self: &Rc<Self>, stays: Stays) {
        let page = self.shown.borrow().page.clone();
        let Page::Wait(other) = page else { return };
        self.tell(other, stays);
    }

    /// The bar found nothing to go to for this product.
    pub fn has_no_window(self: &Rc<Self>, product: &str) {
        let game = match &self.shown.borrow().played {
            Some(Played::Last(all)) => all.iter().find(|game| game.product_id == product).cloned(),
            _ => None,
        };
        if let Some(game) = game {
            self.tell(game, Stays::NoWindow);
        }
    }

    fn tell(self: &Rc<Self>, other: Game, stays: Stays) {
        let (title, text) = stays.text(&self.front_name(), &other.name);
        self.turn(Page::Told(other, title, text));
    }

    fn front_name(&self) -> String {
        let shown = self.shown.borrow();
        let front = shown.front.as_ref();
        front.map_or_else(|| "The game".into(), |launch| launch.name.clone())
    }

    fn turn(self: &Rc<Self>, page: Page) {
        let shown = self.shown.borrow().clone();
        self.show(Shown { page, ..shown });
    }

    fn show(self: &Rc<Self>, shown: Shown) {
        if *self.shown.borrow() != shown {
            self.shown.replace(shown);
            self.draw();
        }
    }

    /// The player's choice from the list.
    fn choose(self: &Rc<Self>, game: &Game) {
        if self.leaving.get() {
            return;
        }
        let (can_stop, can_suspend, aside) = self.ways();
        if runs(game.state) {
            let suspend = can_suspend && aside == Aside::AtOnce && game.state == Now::Running;
            return (self.acts)(Act::GoTo(game.product_id.clone(), suspend));
        }
        if can_suspend && aside == Aside::AtOnce {
            self.leave_for(game, true);
        } else if can_stop || can_suspend {
            self.asked.set(Some(Instant::now()));
            self.turn(Page::Ask(game.clone()));
        } else {
            let title = format!("Ferestre can't close {}", self.front_name());
            let mut text = format!("Close it from its own menu, then play {}.", game.name);
            if let Aside::Cannot(why) = aside {
                text = format!("It can't be suspended either. {why} {text}");
            }
            self.turn(Page::Told(game.clone(), title, text));
        }
    }

    /// Whether the game in front can be asked to close, whether it can be
    /// suspended, and what Settings says to that.
    fn ways(&self) -> (bool, bool, Aside) {
        let shown = self.shown.borrow();
        let aside = shown.aside.clone();
        let front = shown.front.as_ref();
        let (can_stop, can_suspend) = front.map_or((false, false), |l| (l.can_stop, l.can_suspend));
        let can_suspend = can_suspend && !matches!(aside, Aside::Cannot(_));
        (can_stop, can_suspend, aside)
    }

    fn confirm(self: &Rc<Self>, game: &Game, suspend: bool) {
        let asked = self.asked.get();
        if asked.is_some_and(|asked| asked.elapsed() < DOUBLE_CLICK) {
            return;
        }
        self.leave_for(game, suspend);
    }

    fn leave_for(self: &Rc<Self>, game: &Game, suspend: bool) {
        self.leaving.set(suspend);
        // Nobody sees the page of a bar that closes.
        self.turn(match suspend {
            true => Page::List,
            false => Page::Wait(game.clone()),
        });
        (self.acts)(Act::Request(Request::PlayInstead {
            product_id: game.product_id.clone(),
            name: game.name.clone(),
            suspend,
        }));
        if suspend {
            (self.acts)(Act::Close("suspend"));
        }
    }

    fn focus_on(&self, product: &str) -> bool {
        let rows = self.rows.borrow();
        let row = rows.iter().find(|(id, _)| id == product);
        row.is_some_and(|(_, row)| row.grab_focus())
    }

    fn draw(self: &Rc<Self>) {
        let shown = self.shown.borrow().clone();
        // The window's word for it: a box can have lost track of the one in it.
        let focus = self.root.root().and_then(|window| window.focus());
        let focus = focus.filter(|focus| focus.is_ancestor(&self.root));
        let has_focus = focus.is_some();
        let focused = {
            let rows = self.rows.borrow();
            let row = rows.iter().find(|(_, row)| focus.as_ref() == Some(row));
            let left = self.left.take().filter(|_| has_focus);
            row.map(|(id, _)| id.clone()).or(left)
        };
        if let Some(list) = self.scroller() {
            self.scrolled.set(list.vadjustment().value());
        }
        let old: Vec<_> =
            std::iter::successors(self.root.first_child(), |w| w.next_sibling()).collect();
        self.rows.borrow_mut().clear();
        let first = match &shown.page {
            Page::List => {
                self.root.append(&self.list(&shown));
                None
            }
            Page::Ask(game) => {
                let (page, keep) = self.question(game);
                self.root.append(&page);
                Some(keep)
            }
            Page::Wait(game) => {
                let page = message(
                    "waiting",
                    &format!("Waiting for {} to close…", self.front_name()),
                    &format!(
                        "It has half a minute. It may be saving, or asking you something: close \
                         the bar to see. {} starts as soon as it has closed.",
                        game.name
                    ),
                    None,
                );
                self.root.append(&page);
                Some(page.upcast())
            }
            Page::Told(_, title, text) => {
                let back = gtk::Button::builder()
                    .label("Back to the games")
                    .css_classes(["action"])
                    .build();
                let games = Rc::downgrade(self);
                back.connect_clicked(move |_| {
                    if let Some(games) = games.upgrade() {
                        games.back();
                    }
                });
                self.root
                    .append(&message("warning", title, text, Some(back.clone())));
                Some(back.upcast())
            }
        };
        // Before what had it goes: GTK would look for something else on the whole
        // page, and after this.
        if let Some(first) = first.filter(|_| has_focus) {
            first.grab_focus();
        }
        if let Some(product) = focused {
            self.focus_on(&product);
        }
        for widget in old {
            self.root.remove(&widget);
        }
        // Neither an update nor a question takes the player's place in the list.
        if let Some(list) = self.scroller() {
            let (adjustment, value) = (list.vadjustment(), self.scrolled.get());
            glib::idle_add_local_once(move || adjustment.set_value(value));
        }
    }

    fn list(self: &Rc<Self>, shown: &Shown) -> gtk::Widget {
        let games = match &shown.played {
            None => return message("waiting", "Loading…", "", None).upcast(),
            Some(Played::Unreadable) => {
                let again = Act::Request(Request::Refresh(List::Games));
                let again = action("Try again", &self.acts, again);
                let title = "The games can't be shown now";
                let text = "Ferestre's list of them can't be read.";
                return message("warning", title, text, Some(again)).upcast();
            }
            Some(Played::Last(games)) if games.is_empty() => {
                let text = "Games you play appear here.";
                return message("games", "No games yet", text, None).upcast();
            }
            Some(Played::Last(games)) => games,
        };
        let rows = column(0);
        rows.add_css_class("entries");
        for game in games {
            let front = shown.front.as_ref().map(|front| &front.product_id);
            let in_front = front.is_some_and(|id| id.eq_ignore_ascii_case(&game.product_id));
            let line = self.line(game, in_front);
            rows.append(&line);
            self.rows.borrow_mut().push((game.product_id.clone(), line));
        }
        gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .child(&rows)
            .focusable(false)
            .build()
            .upcast()
    }

    /// One game. The one in front, and one that cannot start, are no buttons.
    /// They take the focus so that a controller can scroll.
    fn line(self: &Rc<Self>, game: &Game, in_front: bool) -> gtk::Widget {
        let status = if in_front {
            Some(("Playing now".to_string(), "play"))
        } else {
            game.state.label().map(|words| (words, shape(game.state)))
        };
        let face = row(12);
        face.append(&self.art(game));
        let text = column(2);
        text.set_hexpand(true);
        text.set_valign(gtk::Align::Center);
        text.append(&label(&game.name, "strong"));
        if let Some((words, shape)) = &status {
            let about = row(5);
            about.append(&icon(shape, 14).area);
            about.append(&label(words, "status"));
            let is_good = in_front || matches!(game.state, Now::Running | Now::Update);
            about.add_css_class("quiet");
            if is_good {
                about.add_css_class("good");
            }
            text.append(&about);
        }
        face.append(&text);
        let says = status.map_or(game.name.clone(), |(words, _)| {
            format!("{}, {words}", game.name)
        });
        if in_front || !(runs(game.state) || can_start(game.state)) {
            let line = gtk::Box::builder()
                .css_classes(["row", if in_front { "front" } else { "off" }])
                .focusable(true)
                .accessible_role(gtk::AccessibleRole::ListItem)
                .build();
            name(&line, &says);
            line.append(&face);
            return line.upcast();
        }
        let button = gtk::Button::builder()
            .child(&face)
            .css_classes(["row", "entry"])
            .build();
        name(&button, &says);
        let (games, game) = (Rc::downgrade(self), game.clone());
        button.connect_clicked(move |_| {
            if let Some(games) = games.upgrade() {
                games.choose(&game);
            }
        });
        button.upcast()
    }

    /// Its artwork, or a symbol until there is some.
    fn art(&self, game: &Game) -> gtk::Overlay {
        let ground = gtk::Box::builder().css_classes(["face", "game"]).build();
        let symbol = icon("games", 24).area;
        symbol.set_hexpand(true);
        ground.append(&symbol);
        // Only the symbol inside it, and not the picture in its row.
        ground.set_hexpand(false);
        let art = gtk::Overlay::builder()
            .child(&ground)
            .valign(gtk::Align::Center)
            .halign(gtk::Align::Center)
            .build();
        if let Some(path) = &game.artwork {
            art.add_overlay(&self.pictures.of_file(path, Place::Game));
        }
        art
    }

    /// The question, and its harmless answer.
    fn question(self: &Rc<Self>, game: &Game) -> (gtk::Box, gtk::Widget) {
        let front = self.front_name();
        let (can_stop, can_suspend, aside) = self.ways();
        let (ask, about) = if can_suspend {
            (
                format!("Play {} instead of {front}?", game.name),
                format!("Suspend {front} to go on with it later, or close it. Save first: it may be lost either way."),
            )
        } else {
            let mut about = format!("What {front} has not saved may be lost.");
            if let Aside::Cannot(why) = aside {
                about = format!("{front} can't be suspended. {why} {about}");
            }
            (format!("Close {front} and play {}?", game.name), about)
        };
        let page = column(10);
        page.add_css_class("body");
        page.set_valign(gtk::Align::Center);
        page.set_vexpand(true);
        page.append(&self.art(game));
        for (text, class) in [(ask, "strong"), (about, "quiet")] {
            let line = wrapped(&text, class);
            line.set_justify(gtk::Justification::Center);
            line.set_xalign(0.5);
            page.append(&line);
        }
        let choice = row(8);
        choice.set_homogeneous(true);
        choice.set_margin_top(4);
        let answer = |text: &str, classes: &[&str], act: fn(&Rc<Games>, &Game)| {
            let button = gtk::Button::builder().label(text).build();
            button.set_css_classes(classes);
            let (games, game) = (Rc::downgrade(self), game.clone());
            button.connect_clicked(move |_| {
                if let Some(games) = games.upgrade() {
                    act(&games, &game);
                }
            });
            button
        };
        let keep = answer("Keep playing", &["action"], |games, _| {
            games.back();
        });
        choice.append(&keep);
        if can_stop {
            let close = &["action", "danger"];
            choice.append(&answer("Close and play", close, |games, game| {
                games.confirm(game, false)
            }));
        }
        page.append(&choice);
        if can_suspend {
            page.append(&answer("Suspend and play", &["action"], |games, game| {
                games.confirm(game, true)
            }));
        }
        (page, keep.upcast())
    }
}

// The worker's part. All of it can take a while.

/// The list as it is now, with the bar's own games as running ones.
pub fn read(running: &[Launch]) -> Played {
    let running: Vec<String> = running.iter().map(|l| l.product_id.clone()).collect();
    match Paths::from_env().and_then(|paths| recent::recent(&paths, &running, recent::LIMIT)) {
        Ok(games) => Played::Last(games),
        Err(error) => {
            eprintln!("ferestre-overlay: the games played last: {error:#}");
            Played::Unreadable
        }
    }
}

/// Whether this launch's game is suspended for another one, as things are now.
pub fn aside(launch: &Launch) -> Aside {
    Paths::from_env().map_or(Aside::Ask, |paths| aside_in(&paths, launch))
}

fn aside_in(paths: &Paths, launch: &Launch) -> Aside {
    if !settings::suspend_games(paths.config_dir()).unwrap_or(false) {
        return Aside::Ask;
    }
    let games = suspend::Games::of(paths);
    let why = match games.find(&launch.product_id) {
        Some(game) => game.refusal().map(str::to_string),
        // From before the setting was on.
        None => Some("Start it again to be able to suspend it.".into()),
    };
    match why.or_else(|| Some(games.are_full(None)? + ".")) {
        Some(why) => Aside::Cannot(why),
        None => Aside::AtOnce,
    }
}

/// Plays another game in place of this launch's, as the player chose. The
/// error is why this one goes on.
pub fn change(
    overlay: &Overlay,
    launch: &Launch,
    product: &str,
    suspend: bool,
) -> Result<(), Stays> {
    let paths = Paths::from_env();
    if let Ok(paths) = &paths {
        next::begin_change(paths);
    }
    let room = match suspend {
        true => overlay.set_aside(launch, next::SET_ASIDE),
        false => overlay.make_room(&launch.id, next::MAKE_ROOM),
    };
    if let (Err(_), Ok(paths)) = (room, &paths) {
        next::end_change(paths);
    }
    room.map_err(|no_room| match no_room {
        NoRoom::NotSuspended => Stays::NotSuspended,
        NoRoom::NotAsked => Stays::NotAsked,
        NoRoom::Unavailable => Stays::Unclear,
        NoRoom::StillOpen => Stays::Open,
    })?;
    let asked = paths.and_then(|paths| Ok(next::play(&paths, product)?));
    if let Err(error) = asked {
        eprintln!("ferestre-overlay: playing {product}: {error:#}");
        // The bar has gone with its game.
        let mut text = "Ferestre could not be opened. Play it from its window.".to_string();
        if suspend && goes_on(launch) {
            text += &format!(" {} goes on.", launch.name);
        }
        if let Ok(paths) = Paths::from_env() {
            next::end_change(&paths);
        }
        notify::desktop("The next game did not start", &text);
    }
    Ok(())
}

/// Resume this launch's game, if it is still there.
fn goes_on(launch: &Launch) -> bool {
    let Ok(paths) = Paths::from_env() else {
        return false;
    };
    let games = suspend::Games::of(&paths);
    let game = games.find(&launch.product_id);
    // If it is started again instead, the player is told that.
    game.is_some_and(|game| {
        let done = games.resume_or_start(&game.record, &paths);
        done.is_ok_and(|done| done == suspend::Resumed::GoesOn)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn game(state: Now) -> Game {
        Game {
            product_id: "9TINROCKETS1".into(),
            name: "Tin Rockets".into(),
            artwork: None,
            state,
        }
    }

    #[test]
    fn no_game_is_closed_for_one_that_cannot_start() {
        let cannot = [Now::Downloading(None), Now::Unavailable];
        assert!(!cannot.into_iter().any(can_start));
        let can = [
            Now::Ready,
            Now::Update,
            Now::Queued,
            Now::Paused,
            Now::Issues,
            Now::NotPlayable,
        ];
        assert!(can
            .into_iter()
            .all(|state| can_start(state) && !runs(state)));
    }

    #[test]
    fn what_did_not_work_names_both_games() {
        for (stays, does) in [
            (Stays::NotAsked, "open"),
            (Stays::Unclear, "open"),
            (Stays::Open, "open"),
            (Stays::NotSuspended, "running"),
        ] {
            let (title, text) = stays.text("Harbour Lights", "Tin Rockets");
            assert_eq!(title, format!("Harbour Lights is still {does}"));
            assert!(text.contains("Tin Rockets was not started"), "{text}");
        }
    }

    #[test]
    fn only_with_the_setting_on_a_game_is_suspended_unasked() {
        use ferestre_core::paths::Env;
        let home = std::env::temp_dir().join(format!("ferestre-aside-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        let env = Env::from_map([("HOME", home.to_str().unwrap())]);
        let paths = Paths::resolve(&env).unwrap();
        let launch: Launch = serde_json::from_str(
            r#"{"id": "0123456789abcdef", "pid": 1, "start_time": 1, "name": "Harbour Lights",
                "product_id": "9HARBOURLIGH", "can_suspend": true}"#,
        )
        .unwrap();
        assert_eq!(aside_in(&paths, &launch), Aside::Ask);
        settings::set_suspend_games(paths.config_dir(), true).unwrap();
        // It has no record, as if it had started before.
        let Aside::Cannot(why) = aside_in(&paths, &launch) else {
            panic!("it cannot be suspended");
        };
        assert_eq!(why, "Start it again to be able to suspend it.");
        let details = suspend::Details {
            product_id: launch.product_id.clone(),
            name: launch.name.clone(),
            prefix: home.join("pfx"),
            player: None,
            native: false,
            refused: Some("This game uses anti-cheat.".into()),
            room: None,
        };
        let _started = suspend::Launch::begin(suspend::Games::of(&paths), details).unwrap();
        let why = Aside::Cannot("This game uses anti-cheat.".into());
        assert_eq!(aside_in(&paths, &launch), why);
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn reads_what_a_test_says() {
        let update: crate::state::Update = serde_json::from_str(
            r#"{"games": {"last": [{"product_id": "9TINROCKETS1", "name": "Tin Rockets",
                "state": "update"}]}, "stays": "not-asked", "aside": {"cannot": "No."}}"#,
        )
        .unwrap();
        assert_eq!(update.games, Some(Played::Last(vec![game(Now::Update)])));
        assert_eq!(update.stays, Some(Stays::NotAsked));
        assert_eq!(update.aside, Some(Aside::Cannot("No.".into())));
    }
}
