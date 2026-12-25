//! What is inside each widget. Each draws the state it is given, in full, and
//! reports what the player does as an [`Act`].

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ferestre_core::frames::Reading;
use gtk::prelude::*;
use gtk::{accessible, glib};

use crate::chat::{CallState, ToChat};
use crate::draw::{icon, Graph, Icon, POINTS};
use crate::layout::Kind;
use crate::pictures::{Pictures, Place};
use crate::state::{
    Achievement, AudioStatus, Friend, List, Listing, Request, SocialStatus, State, Stop,
};
use crate::ui::Later;

/// Something the player did in the bar.
#[derive(Clone, Debug, PartialEq)]
pub enum Act {
    Close(&'static str),
    Request(Request),
    /// Shows a widget, or closes it if it is there.
    Toggle(Kind),
    Pin(Kind),
    /// Shows a widget.
    Open(Kind),
    ResetPlaces,
    Menu,
    /// Asks whether to stop the game.
    AskStop,
    FocusChat,
    LeaveChat,
    Chat(ToChat),
    /// From the keyboard on the screen.
    Type(String),
    /// Friends shows another page, or something over it.
    Turned,
    /// Xbox's own page opens in a window.
    OpenedPage,
    Later(Later),
    Mute(bool),
    HangUp,
    RestartChat,
    /// Ends the call of the other Player's chat, and starts this one's.
    SwitchChat,
    /// This game may lose the focus after all.
    ForgetFocus,
}

pub type Acts = Rc<dyn Fn(Act)>;

/// Rows shown of a list. Past this it says how many more there are.
pub const MAX_ROWS: usize = 200;

// Pieces.

pub fn name(widget: &(impl IsA<gtk::Accessible> + IsA<gtk::Widget>), text: &str) {
    widget.update_property(&[accessible::Property::Label(text)]);
    // For the page's own tips: nothing gives the label back.
    widget.set_widget_name(text);
}

pub fn label(text: &str, class: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .css_classes([class])
        .xalign(0.0)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .build()
}

pub fn wrapped(text: &str, class: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .css_classes([class])
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .build()
}

pub fn column(spacing: i32) -> gtk::Box {
    gtk::Box::new(gtk::Orientation::Vertical, spacing)
}

pub fn row(spacing: i32) -> gtk::Box {
    gtk::Box::new(gtk::Orientation::Horizontal, spacing)
}

pub fn action(text: &str, acts: &Acts, act: Act) -> gtk::Button {
    let button = gtk::Button::builder()
        .label(text)
        .css_classes(["action"])
        .build();
    let acts = acts.clone();
    button.connect_clicked(move |_| acts(act.clone()));
    button
}

pub fn icon_button(name_: &str, shape: &'static str, size: i32) -> (gtk::Button, Icon) {
    let icon = icon(shape, size);
    let button = gtk::Button::builder().child(&icon.area).build();
    name(&button, name_);
    (button, icon)
}

pub fn clear(place: &gtk::Box) {
    while let Some(child) = place.first_child() {
        place.remove(&child);
    }
}

/// A widget with nothing to show, and why. It takes the focus if it has no
/// button, so that a player who was in the widget still is.
pub fn message(
    shape: &'static str,
    title: &str,
    text: &str,
    button: Option<gtk::Button>,
) -> gtk::Box {
    let page = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(6)
        .css_classes(["body", "message"])
        .focusable(button.is_none())
        .accessible_role(gtk::AccessibleRole::Group)
        .build();
    name(&page, [title, text].join(" ").trim());
    page.set_valign(gtk::Align::Center);
    page.set_vexpand(true);
    let picture = icon(shape, 34);
    picture.area.set_margin_bottom(4);
    picture.area.set_opacity(0.8);
    page.append(&picture.area);
    for (text, class) in [(title, "strong"), (text, "quiet")] {
        if text.is_empty() {
            continue;
        }
        let line = wrapped(text, class);
        line.set_justify(gtk::Justification::Center);
        line.set_xalign(0.5);
        line.set_halign(gtk::Align::Center);
        line.set_max_width_chars(40);
        page.append(&line);
    }
    if let Some(button) = button {
        button.set_halign(gtk::Align::Center);
        button.set_margin_top(8);
        page.append(&button);
    }
    page
}

fn loading(what: &str) -> gtk::Box {
    message("waiting", what, "", None)
}

fn time_text(seconds: u64) -> String {
    match (seconds / 3600, seconds / 60 % 60) {
        (0, 0) => "Less than a minute".into(),
        (0, minutes) => format!("{minutes} min"),
        (hours, minutes) => format!("{hours} h {minutes} min"),
    }
}

pub fn ago(as_of: u64) -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |now| now.as_secs());
    age_text(now.saturating_sub(as_of))
}

fn age_text(seconds: u64) -> String {
    match (seconds / (24 * 3600), seconds) {
        (0, 0..60) => "just now".into(),
        (0, _) => format!("{} ago", time_text(seconds)),
        (1, _) => "1 day ago".into(),
        (days, _) => format!("{days} days ago"),
    }
}

// Session.

pub struct Session {
    pub root: gtk::Box,
    /// What comes and goes, and changes the height.
    pub extra: [gtk::Widget; 3],
    game: gtk::Label,
    time: gtk::Label,
    player: gtk::Label,
    buttons: gtk::Box,
    resume: gtk::Button,
    stop: gtk::Button,
    confirm: gtk::Box,
    keep: gtk::Button,
    note: gtk::Label,
}

impl Session {
    pub fn new(acts: &Acts) -> Rc<Self> {
        let root = column(10);
        root.add_css_class("body");
        let game = label("", "heading");
        let facts = row(18);
        let (time, player) = (label("", "strong"), label("", "strong"));
        for (title, value) in [("PLAYED", &time), ("PLAYER", &player)] {
            let part = column(2);
            let title = label(title, "section");
            // Over a short value GTK gives it a little less than it needs.
            title.set_ellipsize(gtk::pango::EllipsizeMode::None);
            part.append(&title);
            part.append(value);
            facts.append(&part);
        }
        let note = wrapped("", "quiet");
        let buttons = row(8);
        buttons.set_homogeneous(true);
        let resume = action("Resume", acts, Act::Close("resume"));
        buttons.append(&resume);
        let stop = gtk::Button::builder()
            .label("Stop game")
            .css_classes(["action"])
            .build();
        buttons.append(&stop);
        let confirm = column(8);
        confirm.append(&wrapped(
            "Ask the game to close? What it has not saved may be lost.",
            "quiet",
        ));
        let choice = row(8);
        choice.set_homogeneous(true);
        let keep = gtk::Button::builder()
            .label("Keep playing")
            .css_classes(["action"])
            .build();
        let close = gtk::Button::builder()
            .label("Close the game")
            .css_classes(["action", "danger"])
            .build();
        choice.append(&keep);
        choice.append(&close);
        confirm.append(&choice);
        confirm.set_visible(false);
        for part in [game.upcast_ref::<gtk::Widget>(), facts.upcast_ref()] {
            root.append(part);
        }
        root.append(&note);
        root.append(&buttons);
        root.append(&confirm);
        let session = Rc::new(Session {
            root,
            extra: [
                note.clone().upcast(),
                buttons.clone().upcast(),
                confirm.clone().upcast(),
            ],
            game,
            time,
            player,
            buttons,
            resume,
            stop,
            confirm,
            keep,
            note,
        });
        let on = |button: &gtk::Button, act: fn(&Session)| {
            let session = Rc::downgrade(&session);
            button.connect_clicked(move |_| {
                if let Some(session) = session.upgrade() {
                    act(&session);
                }
            });
        };
        on(&session.stop, Session::ask);
        on(&session.keep, |session| {
            session.stop_asking();
        });
        let (weak, acts) = (Rc::downgrade(&session), acts.clone());
        close.connect_clicked(move |_| {
            if let Some(session) = weak.upgrade() {
                session.stop_asking();
                session.note.set_label("Asking the game to close…");
                session.note.set_visible(true);
                session.set_can_stop(false);
                acts(Act::Request(Request::Stop));
            }
        });
        session
    }

    /// A button that can't be used loses the focus, and then nothing has it.
    fn set_can_stop(&self, on: bool) {
        if !on && self.stop.is_focus() {
            self.resume.grab_focus();
        }
        self.stop.set_sensitive(on);
    }

    pub fn ask(&self) {
        if self.stop.is_sensitive() {
            self.buttons.set_visible(false);
            self.note.set_visible(false);
            self.confirm.set_visible(true);
            // The harmless one.
            self.keep.grab_focus();
        }
    }

    /// Back from the question. False if it was not asked.
    pub fn stop_asking(&self) -> bool {
        let asking = self.confirm.is_visible();
        self.confirm.set_visible(false);
        self.buttons.set_visible(true);
        self.note.set_visible(!self.note.label().is_empty());
        if asking {
            self.stop.grab_focus();
        }
        asking
    }

    pub fn render(&self, state: &State) {
        let Some(launch) = &state.launch else { return };
        self.game.set_label(&launch.name);
        let player = match (&state.player_name, &launch.player) {
            (Some(name), _) => name,
            (None, Some(_)) => "Signed in",
            (None, None) => "None",
        };
        self.player.set_label(player);
        // Every way to say no, so that the button never just does nothing.
        let (text, can) = match state.stop {
            _ if !launch.can_stop => (
                "Ferestre can't close this game. Use the game's menu.",
                false,
            ),
            None => ("", true),
            Some(Stop::Asked) => (
                "The game was asked to close. It may be saving, or asking you something.",
                true,
            ),
            Some(Stop::Nothing) => (
                "The game did not take the request. Try again in a moment.",
                true,
            ),
            Some(Stop::Unavailable) => (
                "The game can't be told apart from another program, so nothing was closed.",
                true,
            ),
            Some(Stop::Busy) => ("The game was asked already.", true),
            Some(Stop::NoAnswer) => ("No answer yet. The game may still close.", true),
            Some(Stop::Ended) => ("The game has ended.", false),
        };
        self.note.set_label(text);
        self.note
            .set_visible(!text.is_empty() && !self.confirm.is_visible());
        self.set_can_stop(can);
    }

    pub fn show_time(&self, played: Option<Duration>) {
        let text = played.map_or_else(|| "Unknown".into(), |time| time_text(time.as_secs()));
        self.time.set_label(&text);
    }
}

// Audio.

pub struct Audio {
    pub root: gtk::Box,
    page: gtk::Box,
    game: gtk::Label,
    percent: gtk::Label,
    scale: gtk::Scale,
    mute: gtk::Button,
    mute_icon: Icon,
    muted: Cell<bool>,
    /// The state is being shown, not changed by the player.
    showing: Cell<bool>,
    /// Until when the player's own change counts for more than what the sound
    /// server last said.
    held: Cell<Option<std::time::Instant>>,
}

impl Audio {
    pub fn new(acts: &Acts) -> Rc<Self> {
        let root = column(0);
        let page = column(4);
        page.add_css_class("body");
        page.append(&label("GAME VOLUME", "section"));
        let top = row(8);
        let game = label("", "strong");
        game.set_hexpand(true);
        let percent = label("", "strong");
        top.append(&game);
        top.append(&percent);
        page.append(&top);
        let line = row(10);
        let (mute, mute_icon) = icon_button("Mute the game", "audio", 22);
        mute.add_css_class("round");
        mute.set_valign(gtk::Align::Center);
        let scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 100.0, 5.0);
        scale.set_hexpand(true);
        scale.set_draw_value(false);
        name(&scale, "Game volume");
        line.append(&mute);
        line.append(&scale);
        page.append(&line);
        let audio = Rc::new(Audio {
            root,
            page,
            game,
            percent,
            scale,
            mute,
            mute_icon,
            muted: Cell::new(false),
            showing: Cell::new(false),
            held: Cell::new(None),
        });
        let (weak, send) = (Rc::downgrade(&audio), acts.clone());
        audio.scale.connect_value_changed(move |scale| {
            let Some(audio) = weak.upgrade() else { return };
            audio.percent.set_label(&format!("{:.0}%", scale.value()));
            if !audio.showing.get() {
                audio.hold();
                send(Act::Request(Request::SetVolume(
                    scale.value().round() / 100.0,
                )));
            }
        });
        let (weak, send) = (Rc::downgrade(&audio), acts.clone());
        audio.mute.connect_clicked(move |_| {
            let Some(audio) = weak.upgrade() else { return };
            audio.show_muted(!audio.muted.get());
            audio.hold();
            send(Act::Request(Request::SetMuted(audio.muted.get())));
        });
        audio
    }

    fn hold(&self) {
        self.held.set(Some(std::time::Instant::now()));
    }

    fn show_muted(&self, muted: bool) {
        self.muted.set(muted);
        self.mute_icon.set(if muted { "muted" } else { "audio" });
        let text = if muted {
            "Unmute the game"
        } else {
            "Mute the game"
        };
        name(&self.mute, text);
        if muted {
            self.scale.add_css_class("off");
        } else {
            self.scale.remove_css_class("off");
        }
    }

    pub fn render(&self, state: &State, acts: &Acts) {
        let again = || {
            Some(action(
                "Try again",
                acts,
                Act::Request(Request::Refresh(List::Audio)),
            ))
        };
        let page = match state.audio.as_ref().map(|audio| (&audio.status, audio)) {
            Some((AudioStatus::Ready, audio)) => {
                self.game
                    .set_label(state.launch.as_ref().map_or("Game", |launch| &launch.name));
                // Not under the player's hand.
                if self
                    .held
                    .get()
                    .is_none_or(|at| at.elapsed() > Duration::from_millis(800))
                {
                    self.showing.set(true);
                    let percent = (audio.volume * 100.0).round();
                    // Above its own level only if something set it there.
                    self.scale
                        .set_range(0.0, if percent > 100.0 { 150.0 } else { 100.0 });
                    self.scale.set_value(percent);
                    self.percent.set_label(&format!("{percent:.0}%"));
                    self.showing.set(false);
                    self.show_muted(audio.muted);
                }
                self.page.clone()
            }
            None => loading("Looking for the game's sound…"),
            Some((AudioStatus::NoMatch, _)) => message(
                "muted",
                "The game is silent",
                "Its volume shows here once it plays something.",
                None,
            ),
            Some((AudioStatus::Ambiguous, _)) => message(
                "warning",
                "Can't tell which sound is the game's",
                "Nothing is changed, so that no other program gets quieter.",
                again(),
            ),
            Some((AudioStatus::Unavailable(why), _)) => message(
                "warning",
                "The sound can't be controlled",
                if why.is_empty() {
                    "PipeWire did not answer."
                } else {
                    why
                },
                again(),
            ),
        };
        if self.root.first_child().as_ref() != Some(page.upcast_ref()) {
            clear(&self.root);
            self.root.append(&page);
        }
    }
}

// Performance.

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rate {
    pub fps: f64,
    pub frame_ms: f64,
    pub low_fps: f64,
}

/// Where the frame counter is at.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Counted {
    /// No counter in this game.
    Missing,
    Waiting,
    Stopped,
    Live(Rate),
}

impl From<Option<Reading>> for Counted {
    fn from(reading: Option<Reading>) -> Self {
        match reading {
            None => Counted::Missing,
            Some(Reading::Waiting) => Counted::Waiting,
            Some(Reading::Stale { .. }) => Counted::Stopped,
            Some(Reading::Live(stats)) => Counted::Live(Rate {
                fps: stats.fps,
                frame_ms: stats.frame_time.as_secs_f64() * 1000.0,
                low_fps: stats.low_fps(),
            }),
        }
    }
}

const STATS: [(&str, &str); 3] = [
    ("FPS", "Frames per second"),
    ("FRAME", "Time per frame"),
    ("1% LOW", "The slowest frames, as a rate"),
];

fn stat_text(index: usize, rate: Rate) -> String {
    match index {
        0 => format!("{:.0}", rate.fps),
        1 => format!("{:.1} ms", rate.frame_ms),
        _ => format!("{:.0}", rate.low_fps),
    }
}

fn stat_value(index: usize, rate: Rate) -> f64 {
    [rate.fps, rate.frame_ms, rate.low_fps][index]
}

/// The top of the graph: a round number above everything in it.
fn graph_top(highest: f64) -> f64 {
    [
        10.0, 20.0, 30.0, 40.0, 60.0, 80.0, 100.0, 120.0, 150.0, 200.0, 250.0, 300.0, 400.0, 500.0,
    ]
    .into_iter()
    .find(|top| *top >= highest * 1.05)
    .unwrap_or_else(|| (highest * 1.05 / 500.0).ceil() * 500.0)
}

/// How many of the graph's points, two a second, are missing after this long.
fn missed(since: Duration) -> usize {
    let points = since.as_millis() / 500;
    points.saturating_sub(1).min(POINTS as u128) as usize
}

pub struct Performance {
    pub root: gtk::Box,
    /// What stays on screen when it is pinned.
    pub counter: gtk::Box,
    counter_fps: gtk::Label,
    counter_time: gtk::Label,
    page: gtk::Box,
    /// Without a counter.
    missing: gtk::Box,
    /// Before the first frame.
    waiting: gtk::Box,
    stats: Vec<(gtk::Button, gtk::Label)>,
    number: gtk::Label,
    about: gtk::Label,
    graph: Graph,
    top: gtk::Label,
    chosen: Cell<usize>,
    /// Of the last minute, with gaps where nobody looked.
    history: RefCell<VecDeque<Option<Rate>>>,
    added: Cell<Option<Instant>>,
    now: Cell<Counted>,
}

impl Performance {
    pub fn new() -> Rc<Self> {
        let root = column(0);
        let page = row(0);
        let list = column(0);
        list.set_margin_top(6);
        let stats: Vec<_> = STATS
            .iter()
            .map(|(title, _)| {
                let line = row(10);
                let title = label(title, "strong");
                title.set_hexpand(true);
                let value = label("--", "value");
                value.set_width_chars(7);
                value.set_xalign(1.0);
                line.append(&title);
                line.append(&value);
                let button = gtk::Button::builder()
                    .child(&line)
                    .css_classes(["stat"])
                    .build();
                list.append(&button);
                (button, value)
            })
            .collect();
        page.append(&list);
        let right = column(0);
        right.set_hexpand(true);
        right.set_margin_start(16);
        right.set_margin_end(14);
        right.set_margin_top(8);
        right.set_margin_bottom(10);
        let head = row(0);
        let number = label("--", "number");
        number.set_hexpand(true);
        let top = label("", "note");
        top.set_valign(gtk::Align::End);
        head.append(&number);
        head.append(&top);
        let about = label("", "note");
        let graph = Graph::new();
        graph.area.set_margin_top(4);
        name(&graph.area, "The last minute");
        let foot = row(0);
        let span = label("60 SECONDS", "note");
        span.set_hexpand(true);
        foot.append(&span);
        foot.append(&label("0", "note"));
        foot.set_margin_top(3);
        right.append(&head);
        right.append(&about);
        right.append(&graph.area);
        right.append(&foot);
        page.append(&right);

        let counter = row(12);
        counter.add_css_class("panel");
        counter.add_css_class("counter");
        let (counter_fps, counter_time) = (label("", "value"), label("", "quiet"));
        counter.append(&counter_fps);
        counter.append(&counter_time);

        let missing = message(
            "performance",
            "No frame counter for this game",
            "It counts DirectX and Vulkan games, and stays out of games with anti-cheat.",
            None,
        );
        let performance = Rc::new(Performance {
            root,
            counter,
            counter_fps,
            counter_time,
            page,
            missing,
            waiting: loading("Waiting for the first frames…"),
            stats,
            number,
            about,
            graph,
            top,
            chosen: Cell::new(0),
            history: RefCell::default(),
            added: Cell::new(None),
            now: Cell::new(Counted::Waiting),
        });
        for (index, (button, _)) in performance.stats.iter().enumerate() {
            let weak = Rc::downgrade(&performance);
            button.connect_clicked(move |_| {
                if let Some(performance) = weak.upgrade() {
                    performance.chosen.set(index);
                    performance.render();
                }
            });
        }
        performance
    }

    /// For another game.
    pub fn forget(&self) {
        self.history.borrow_mut().clear();
        self.added.set(None);
        // Not Missing: nobody has looked yet.
        self.now.set(Counted::Waiting);
    }

    /// Half a second has passed, or more if nobody looked in between.
    pub fn add(&self, counted: Counted) {
        let last = self.added.replace(Some(Instant::now()));
        let missed = last.map_or(0, |last| missed(last.elapsed()));
        let mut history = self.history.borrow_mut();
        history.extend(std::iter::repeat_n(None, missed));
        history.push_back(match counted {
            Counted::Live(rate) => Some(rate),
            _ => None,
        });
        let too_old = history.len().saturating_sub(POINTS);
        history.drain(..too_old);
        drop(history);
        self.now.set(counted);
    }

    pub fn render(&self) {
        let now = self.now.get();
        let (fps, time) = match now {
            Counted::Live(rate) => (
                format!("{:.0} FPS", rate.fps),
                format!("{:.1} ms", rate.frame_ms),
            ),
            _ => ("-- FPS".into(), String::new()),
        };
        self.counter_fps.set_label(&fps);
        self.counter_time.set_label(&time);
        self.counter_time.set_visible(!time.is_empty());
        let page: &gtk::Widget = match now {
            Counted::Missing => self.missing.upcast_ref(),
            Counted::Waiting => self.waiting.upcast_ref(),
            Counted::Stopped | Counted::Live(_) => self.page.upcast_ref(),
        };
        if self.root.first_child().as_ref() != Some(page) {
            clear(&self.root);
            self.root.append(page);
        }
        let chosen = self.chosen.get();
        for (index, (button, value)) in self.stats.iter().enumerate() {
            let text = match now {
                Counted::Live(rate) => stat_text(index, rate),
                _ => "--".into(),
            };
            value.set_label(&text);
            name(button, &format!("{}: {text}", STATS[index].1));
            if index == chosen {
                button.add_css_class("on");
                self.number.set_label(&text);
            } else {
                button.remove_css_class("on");
            }
        }
        self.about.set_label(match now {
            Counted::Stopped => "No new frames",
            _ => STATS[chosen].1,
        });
        let history = self.history.borrow();
        let values = || {
            history
                .iter()
                .map(|rate| rate.map(|rate| stat_value(chosen, rate)))
        };
        let top = graph_top(values().flatten().fold(0.0, f64::max));
        self.top.set_label(&format!("{top:.0}"));
        self.graph.show(values(), top);
    }
}

// The two lists.

/// Why a list cannot be shown, and whether trying again can help.
fn trouble(status: &SocialStatus, list: List) -> Option<(&'static str, String, String, bool)> {
    let what = match list {
        List::Friends => "Friends",
        _ => "Achievements",
    };
    let (shape, title, text, again) = match status {
        SocialStatus::Loading | SocialStatus::Ready => return None,
        SocialStatus::Offline => (
            "offline",
            "Can't reach Xbox".into(),
            "Check the connection. The game goes on without it.".into(),
            true,
        ),
        SocialStatus::SignInNeeded => (
            "account",
            "Sign in to see this".into(),
            "This Player's sign-in has ended. Sign in again in Ferestre's window.".into(),
            false,
        ),
        SocialStatus::Refused => (
            "lock",
            format!("Xbox does not show {} here", what.to_lowercase()),
            "The account's privacy or family settings may not allow it.".into(),
            true,
        ),
        SocialStatus::Failed => (
            "warning",
            format!("{what} can't be shown now"),
            "Something went wrong.".into(),
            true,
        ),
        SocialStatus::TooOld => (
            "update",
            format!("{what} need a newer Xodus client"),
            "Update it in Ferestre's settings.".into(),
            false,
        ),
        SocialStatus::Throttled { retry_after_s } => (
            "waiting",
            "Xbox asks to wait".into(),
            format!("It is tried again in {}.", {
                let text = time_text(*retry_after_s);
                if *retry_after_s < 60 {
                    "less than a minute".into()
                } else {
                    text
                }
            }),
            false,
        ),
    };
    Some((shape, title, text, again))
}

/// A list with a heading, or what stands in its place.
struct Page {
    root: gtk::Box,
    list: List,
}

impl Page {
    fn new(list: List) -> Self {
        Page {
            root: column(0),
            list,
        }
    }

    fn show<T>(
        &self,
        listing: &Listing<T>,
        acts: &Acts,
        empty: (&'static str, &str, &str),
        head: impl FnOnce(&gtk::Box),
        rows: impl FnOnce(&gtk::Box),
    ) {
        let scrolled = self.scroll().map(|scroll| scroll.vadjustment().value());
        clear(&self.root);
        let again = || action("Try again", acts, Act::Request(Request::Refresh(self.list)));
        let mut trouble = trouble(&listing.status, self.list);
        if let (Some(trouble), Some(text)) = (&mut trouble, &listing.message) {
            trouble.2.clone_from(text);
        }
        if listing.items.is_empty() {
            let page = match trouble {
                Some((shape, title, text, can)) => message(shape, &title, &text, can.then(again)),
                None if listing.status == SocialStatus::Loading => loading("Loading…"),
                None => message(empty.0, empty.1, empty.2, None),
            };
            self.root.append(&page);
            return;
        }
        let top = column(6);
        top.set_margin_top(12);
        top.set_margin_bottom(10);
        top.set_margin_start(16);
        top.set_margin_end(16);
        head(&top);
        if trouble.is_some() || listing.stale {
            let why = trouble.map_or_else(|| "Not up to date".into(), |(_, title, _, _)| title);
            let when = listing
                .as_of
                .map_or(String::new(), |at| format!(" · from {}", ago(at)));
            top.append(&wrapped(&format!("{why}{when}"), "note"));
        }
        self.root.append(&top);
        let line = gtk::Box::builder().css_classes(["line"]).build();
        self.root.append(&line);
        let list = column(0);
        list.set_margin_start(6);
        list.set_margin_end(6);
        list.set_margin_top(4);
        list.set_margin_bottom(6);
        rows(&list);
        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .child(&list)
            .focusable(false)
            .build();
        self.root.append(&scroll);
        // An update must not take the player's place in the list.
        if let Some(value) = scrolled {
            let adjustment = scroll.vadjustment();
            glib::idle_add_local_once(move || adjustment.set_value(value));
        }
    }

    fn scroll(&self) -> Option<gtk::ScrolledWindow> {
        self.root.last_child().and_downcast()
    }
}

/// One line of a list. It takes the focus so that a controller can scroll.
fn list_row(accessible: &str) -> gtk::Box {
    let line = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(12)
        .css_classes(["row"])
        .focusable(true)
        .accessible_role(gtk::AccessibleRole::ListItem)
        .build();
    name(&line, accessible);
    line
}

fn more(list: &gtk::Box, count: usize) {
    if count > MAX_ROWS {
        let rest = label(&format!("And {} more", count - MAX_ROWS), "note");
        rest.set_margin_start(10);
        rest.set_margin_top(6);
        rest.set_margin_bottom(6);
        list.append(&rest);
    }
}

pub struct Achievements(Page);

impl Achievements {
    pub fn new() -> Self {
        Achievements(Page::new(List::Achievements))
    }

    pub fn root(&self) -> &gtk::Box {
        &self.0.root
    }

    pub fn render(&self, state: &State, acts: &Acts, pictures: &Pictures) {
        if state
            .launch
            .as_ref()
            .is_some_and(|launch| launch.title_id.is_none())
        {
            clear(&self.0.root);
            self.0.root.append(&message(
                "achievements",
                "Xbox games only",
                "This game does not say which Xbox title it is.",
                None,
            ));
            return;
        }
        let listing = &state.achievements;
        let items = &listing.items;
        let done = items.iter().filter(|item| item.unlocked);
        let earned: u64 = done.clone().map(|item| item.gamerscore).sum();
        let possible: u64 = items.iter().map(|item| item.gamerscore).sum();
        let done = done.count();
        let empty = (
            "achievements",
            "No achievements",
            "This game does not have any.",
        );
        self.0.show(
            listing,
            acts,
            empty,
            |top| {
                let line = row(8);
                let count = label(&format!("{done} of {} unlocked", items.len()), "strong");
                count.set_hexpand(true);
                line.append(&count);
                line.append(&label(
                    &format!("{earned} / {possible} Gamerscore"),
                    "quiet",
                ));
                top.append(&line);
                top.append(&bar(done as f64 / items.len() as f64));
            },
            |list| {
                // Nearest to done first, then the locked ones, then the rest.
                let mut sorted: Vec<_> = items.iter().collect();
                sorted.sort_by_key(|item| {
                    let percent = item.progress.as_ref().map_or(0, |p| p.percent.min(100));
                    (item.unlocked, item.secret, 100 - percent)
                });
                for item in sorted.into_iter().take(MAX_ROWS) {
                    list.append(&achievement_row(item, pictures));
                }
                more(list, items.len());
            },
        );
    }
}

fn bar(share: f64) -> gtk::ProgressBar {
    gtk::ProgressBar::builder()
        .fraction(share.clamp(0.0, 1.0))
        .css_classes(["thin"])
        .valign(gtk::Align::Center)
        .hexpand(true)
        .build()
}

fn achievement_title(item: &Achievement) -> &str {
    match &item.name {
        Some(name) => name,
        None if item.secret => "Secret achievement",
        None => "Achievement",
    }
}

fn achievement_row(item: &Achievement, pictures: &Pictures) -> gtk::Box {
    let title = achievement_title(item);
    let state = if item.unlocked { "unlocked" } else { "locked" };
    let line = list_row(&format!("{title}, {state}, {} Gamerscore", item.gamerscore));
    line.append(&tile(item, pictures));
    let text = column(2);
    text.set_hexpand(true);
    text.set_valign(gtk::Align::Center);
    text.append(&label(title, "strong"));
    let about = item.description.as_deref().unwrap_or(if item.secret {
        "Keep playing to find out"
    } else {
        ""
    });
    if !about.is_empty() {
        let about = wrapped(about, "quiet");
        about.set_lines(2);
        about.set_ellipsize(gtk::pango::EllipsizeMode::End);
        text.append(&about);
    }
    if let Some(progress) = item.progress.as_ref().filter(|_| !item.unlocked) {
        let part = row(8);
        part.append(&bar(progress.percent as f64 / 100.0));
        part.append(&label(&format!("{}%", progress.percent), "note"));
        text.append(&part);
    }
    line.append(&text);
    let score = label(&item.gamerscore.to_string(), "strong");
    score.set_valign(gtk::Align::Center);
    line.append(&score);
    line
}

/// Its picture, or a symbol until there is one. A locked one has a lock.
fn tile(item: &Achievement, pictures: &Pictures) -> gtk::Overlay {
    let tile = gtk::Overlay::builder()
        .valign(gtk::Align::Center)
        .halign(gtk::Align::Center)
        .build();
    let ground = gtk::Box::builder().css_classes(["tile"]).build();
    let shape = match item {
        item if item.unlocked => "check",
        item if item.secret => "lock",
        _ => "achievements",
    };
    if item.unlocked {
        ground.add_css_class("done");
    }
    let symbol = icon(shape, 24).area;
    symbol.set_hexpand(true);
    ground.append(&symbol);
    // Only the symbol inside it, and not the tile in its row.
    ground.set_hexpand(false);
    tile.set_child(Some(&ground));
    if let Some(url) = &item.icon {
        let picture = pictures.of(url, Place::Tile);
        if !item.unlocked {
            picture.add_css_class("locked");
        }
        tile.add_overlay(&picture);
    }
    if !item.unlocked && shape != "lock" {
        let lock = gtk::Box::builder()
            .css_classes(["lock"])
            .halign(gtk::Align::End)
            .valign(gtk::Align::End)
            .build();
        let symbol = icon("lock", 14).area;
        symbol.set_hexpand(true);
        lock.append(&symbol);
        lock.set_hexpand(false);
        tile.add_overlay(&lock);
    }
    tile
}

/// What appears when one unlocks.
pub fn unlock_notice(item: &Achievement, pictures: &Pictures) -> gtk::Box {
    let line = row(14);
    line.add_css_class("panel");
    line.add_css_class("notice");
    line.append(&tile(item, pictures));
    let text = column(1);
    text.set_valign(gtk::Align::Center);
    text.append(&label("Achievement unlocked", "quiet"));
    let title = label(
        &format!(
            "{} · {} Gamerscore",
            achievement_title(item),
            item.gamerscore
        ),
        "strong",
    );
    title.set_max_width_chars(44);
    text.append(&title);
    line.append(&text);
    line
}

pub struct Friends(Page);

impl Friends {
    pub fn new() -> Self {
        Friends(Page::new(List::Friends))
    }

    pub fn root(&self) -> &gtk::Box {
        &self.0.root
    }

    pub fn render(&self, state: &State, acts: &Acts, pictures: &Pictures) {
        let items = &state.friends.items;
        let group = |wanted| -> Vec<_> {
            let theirs = items.iter().filter(|friend| presence(friend) == wanted);
            theirs.collect()
        };
        let online = group(Presence::Online);
        let (away, others) = (group(Presence::Away), group(Presence::NotOnline));
        let empty = (
            "friends",
            "No friends on the list yet",
            "Add some in the Xbox app or on its site.",
        );
        self.0.show(
            &state.friends,
            acts,
            empty,
            |top| {
                let text = format!("{} of {} online", online.len(), items.len());
                top.append(&label(&text, "strong"));
            },
            |list| {
                let mut left = MAX_ROWS;
                for (title, group) in [
                    ("ONLINE", &online),
                    ("AWAY", &away),
                    ("NOT ONLINE", &others),
                ] {
                    if group.is_empty() || left == 0 {
                        continue;
                    }
                    let head = label(&format!("{title} ({})", group.len()), "section");
                    head.set_margin_start(10);
                    head.set_margin_top(8);
                    head.set_margin_bottom(4);
                    list.append(&head);
                    for friend in group.iter().take(left) {
                        list.append(&friend_row(friend, pictures));
                    }
                    left = left.saturating_sub(group.len());
                }
                more(list, items.len());
            },
        );
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Presence {
    Online,
    /// Signed in, and not there.
    Away,
    /// Or not shared.
    NotOnline,
}

fn presence(friend: &Friend) -> Presence {
    match friend.state.as_deref() {
        Some(state) if state.eq_ignore_ascii_case("away") => Presence::Away,
        Some(state) if !state.eq_ignore_ascii_case("offline") => Presence::Online,
        _ => Presence::NotOnline,
    }
}

fn friend_row(friend: &Friend, pictures: &Pictures) -> gtk::Box {
    let playing = friend.playing.first();
    let about = match (friend.state.as_deref(), playing) {
        (None, _) => "Status not shared".to_string(),
        (Some(_), Some(playing)) => {
            let game = playing.name.as_deref().unwrap_or("Playing");
            match playing.rich_presence.as_deref() {
                Some(more) if !more.is_empty() && more != game => format!("{game} · {more}"),
                _ => game.to_string(),
            }
        }
        (Some(state), None) => state.to_string(),
    };
    let presence = presence(friend);
    // The dot says it too, but only to the eye.
    let state = match (presence, playing) {
        (Presence::Online, Some(_)) => ", online",
        (Presence::Away, Some(_)) => ", away",
        _ => "",
    };
    let line = list_row(&format!("{}{state}, {about}", friend.gamertag));
    let face = gtk::Overlay::new();
    let letter = friend.gamertag.chars().next().unwrap_or('?');
    let initial = label(&letter.to_uppercase().to_string(), "face");
    initial.set_xalign(0.5);
    face.set_child(Some(&initial));
    if let Some(url) = &friend.picture {
        face.add_overlay(&pictures.of(url, Place::Face));
    }
    face.set_valign(gtk::Align::Center);
    let dot = gtk::Box::builder()
        .css_classes(["dot"])
        .halign(gtk::Align::End)
        .valign(gtk::Align::End)
        .build();
    match presence {
        Presence::Online => dot.add_css_class("online"),
        Presence::Away => dot.add_css_class("away"),
        Presence::NotOnline => {}
    }
    face.add_overlay(&dot);
    line.append(&face);
    let text = column(1);
    text.set_hexpand(true);
    text.set_valign(gtk::Align::Center);
    text.append(&label(&friend.gamertag, "strong"));
    text.append(&label(&about, "quiet"));
    line.append(&text);
    line
}

// Chat.

#[derive(Clone, Debug, Default, PartialEq)]
pub enum ChatPhase {
    #[default]
    Off,
    Starting,
    Ready,
    /// It is on a call for another Player than this game's.
    OtherPlayer,
    /// Its window can't be over this game, and why. A call in it goes on.
    KeptOut(&'static str),
    /// It said why, or did not start.
    Unavailable(String),
    Crashed,
    /// Its Player signed out, and what it kept is deleted.
    SignedOut,
    /// The bar was turned off, but this game keeps it.
    TurnedOff,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Call {
    pub state: CallState,
    pub site: String,
    pub muted: bool,
}

/// The frame around the chat's own window, and the controls of a call.
pub struct ChatRoom {
    pub root: gtk::Box,
    /// The chat's window goes over this.
    pub hole: gtk::Box,
    strip: gtk::Box,
}

pub fn call_text(call: &Call) -> String {
    let site = match call.site.as_str() {
        "" => "Call".to_string(),
        site => {
            let mut letters = site.chars();
            let first = letters.next().into_iter().flat_map(char::to_uppercase);
            first.chain(letters).collect()
        }
    };
    match (call.state, call.muted) {
        (CallState::Ringing, _) => format!("{site}: ringing"),
        (_, true) => format!("{site}: on a call, muted"),
        _ => format!("{site}: on a call"),
    }
}

/// Mute and hang up, for the bar and the chat.
pub fn call_buttons(call: &Call, acts: &Acts, class: &str) -> [gtk::Button; 2] {
    let muted = call.muted;
    let text = if muted {
        "Turn the microphone on"
    } else {
        "Mute the microphone"
    };
    let (mute, _) = icon_button(text, if muted { "mic-off" } else { "mic" }, 22);
    let (end, _) = icon_button("Hang up", "hang-up", 22);
    if muted {
        mute.add_css_class("on");
    }
    for (button, act) in [(&mute, Act::Mute(!muted)), (&end, Act::HangUp)] {
        button.add_css_class(class);
        let acts = acts.clone();
        button.connect_clicked(move |_| acts(act.clone()));
    }
    end.add_css_class("bad");
    [mute, end]
}

/// Over the game while somebody can hear the player and the bar is closed.
pub fn microphone_sign() -> gtk::Box {
    let sign = row(0);
    sign.set_css_classes(&["panel", "microphone"]);
    name(&sign, "The microphone is on");
    let picture = icon("mic", 18).area;
    picture.set_hexpand(true);
    sign.append(&picture);
    sign
}

impl ChatRoom {
    pub fn new() -> Self {
        let root = column(0);
        let hole = column(0);
        hole.set_vexpand(true);
        let strip = row(8);
        strip.set_visible(false);
        strip.set_margin_start(16);
        strip.set_margin_end(12);
        strip.set_margin_top(8);
        strip.set_margin_bottom(8);
        root.append(&hole);
        root.append(&strip);
        ChatRoom { root, hole, strip }
    }

    pub fn render(&self, phase: &ChatPhase, call: &Call, acts: &Acts) {
        clear(&self.hole);
        let again = |text| Some(action(text, acts, Act::RestartChat));
        match phase {
            ChatPhase::Ready => {}
            ChatPhase::Off | ChatPhase::Starting => {
                self.hole.append(&loading("Starting the chat…"))
            }
            ChatPhase::OtherPlayer => self.hole.append(&message(
                "account",
                "You are on a call as another Player",
                "This game has a Player of its own. Their chat can open once you hang up.",
                Some(action("Hang up and open the chat", acts, Act::SwitchChat)),
            )),
            ChatPhase::KeptOut(why) => self.hole.append(&message(
                "chat",
                "The chat can't open over this game",
                &if call.state == CallState::None {
                    why.to_string()
                } else {
                    format!("{why} The call goes on, and you can mute it or hang up here.")
                },
                None,
            )),
            ChatPhase::Unavailable(why) => self.hole.append(&message(
                "chat",
                "Chat is not available",
                why,
                again("Try again"),
            )),
            ChatPhase::Crashed => self.hole.append(&message(
                "warning",
                "The chat stopped",
                "The game and the rest of the bar are not affected. A call has ended.",
                again("Start it again"),
            )),
            // Without a way to start it: that would keep something again.
            ChatPhase::SignedOut => self.hole.append(&message(
                "account",
                "This Player signed out",
                "The chat has ended, and its sign-ins are removed from this computer. \
                 The next game that you start can have one again.",
                None,
            )),
            ChatPhase::TurnedOff => self.hole.append(&message(
                "chat",
                "The in-game bar was turned off",
                "This game keeps it until it ends, but the chat has ended, and a call in it.",
                again("Start it again"),
            )),
        }
        clear(&self.strip);
        self.strip.set_visible(call.state != CallState::None);
        let text = label(&call_text(call), "strong");
        text.set_hexpand(true);
        self.strip.append(&text);
        for button in call_buttons(call, acts, "round") {
            self.strip.append(&button);
        }
    }
}

// Settings.

pub struct Settings {
    pub root: gtk::Box,
    counter: gtk::Button,
    controller: gtk::Label,
    /// Only with an old client.
    client: gtk::Label,
    /// Only for a game that minimized itself.
    focus: gtk::Box,
}

impl Settings {
    pub fn new(acts: &Acts) -> Self {
        let root = column(12);
        root.add_css_class("body");
        let counter = action("", acts, Act::Pin(Kind::Performance));
        let places = action("Put widgets back in place", acts, Act::ResetPlaces);
        root.append(&label("ON SCREEN", "section"));
        root.append(&counter);
        root.append(&places);
        let line = label("CONTROLLER", "section");
        line.set_margin_top(6);
        root.append(&line);
        let controller = wrapped("", "quiet");
        root.append(&controller);
        root.append(&wrapped(
            "The in-game bar is experimental. The button and the shortcut that open it, \
             and the switch that turns it off, are in Ferestre's settings.",
            "quiet",
        ));
        let focus = column(8);
        focus.append(&wrapped(
            "This game minimized itself when the bar opened, so the bar now leaves the focus with it.",
            "quiet",
        ));
        focus.append(&action("Forget this", acts, Act::ForgetFocus));
        focus.set_visible(false);
        root.append(&focus);
        let client = wrapped("", "quiet");
        client.set_visible(false);
        root.append(&client);
        Settings {
            root,
            counter,
            controller,
            client,
            focus,
        }
    }

    /// `missing`: the widgets this client is too old for.
    pub fn render(&self, counter: bool, controller: &str, keeps_focus: bool, missing: &[&str]) {
        self.focus.set_visible(keeps_focus);
        self.client.set_visible(!missing.is_empty());
        self.client.set_label(&format!(
            "Not on the bar: {}. This needs a newer Xodus client.",
            missing.join(" and ")
        ));
        self.counter.set_label(if counter {
            "Hide the FPS counter while playing"
        } else {
            "Keep the FPS counter on screen"
        });
        self.controller.set_label(controller);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_read_well() {
        assert_eq!(time_text(30), "Less than a minute");
        assert_eq!(time_text(61), "1 min");
        assert_eq!(time_text(3 * 3600 + 125), "3 h 2 min");
        assert_eq!(age_text(59), "just now");
        assert_eq!(age_text(3 * 3600 + 125), "3 h 2 min ago");
        assert_eq!(age_text(24 * 3600), "1 day ago");
        assert_eq!(age_text(60 * 24 * 3600), "60 days ago");
    }

    #[test]
    fn the_graph_has_a_gap_where_nobody_looked() {
        assert_eq!(missed(Duration::from_millis(500)), 0);
        // The timer is late now and then.
        assert_eq!(missed(Duration::from_millis(900)), 0);
        assert_eq!(missed(Duration::from_secs(5)), 9);
        assert_eq!(missed(Duration::from_secs(3600)), POINTS);
    }

    #[test]
    fn the_graph_has_room_above_its_highest_value() {
        assert_eq!(graph_top(0.0), 10.0);
        assert_eq!(graph_top(60.0), 80.0);
        assert_eq!(graph_top(144.0), 200.0);
        assert_eq!(graph_top(980.0), 1500.0);
    }

    #[test]
    fn every_trouble_says_something() {
        for status in [
            SocialStatus::Offline,
            SocialStatus::SignInNeeded,
            SocialStatus::Refused,
            SocialStatus::Failed,
            SocialStatus::TooOld,
            SocialStatus::Throttled { retry_after_s: 90 },
        ] {
            for list in [List::Friends, List::Achievements] {
                let (_, title, text, _) = trouble(&status, list).unwrap();
                assert!(!title.is_empty() && !text.is_empty());
            }
        }
        assert!(trouble(&SocialStatus::Ready, List::Friends).is_none());
    }

    #[test]
    fn only_those_who_are_there_count_as_online() {
        let friend = |state: Option<&str>| Friend {
            state: state.map(Into::into),
            ..Friend::default()
        };
        for (state, wanted) in [
            (Some("Online"), Presence::Online),
            (Some("Away"), Presence::Away),
            (Some("Offline"), Presence::NotOnline),
            (None, Presence::NotOnline),
        ] {
            assert_eq!(presence(&friend(state)), wanted, "{state:?}");
        }
    }
}
