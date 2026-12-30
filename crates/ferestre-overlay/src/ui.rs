//! The bar and its widgets, as one page over the game: what is shown where,
//! what has the focus, and what a key or a pad's button does.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::Duration;

use ferestre_core::bar::social::people::Support;
use gtk::prelude::*;
use gtk::{gdk, glib, graphene};

use crate::chat::{CallState, ToChat};
use crate::draw::{self, icon, Icon, Tip};
use crate::game::Rect;
use crate::games::Games;
use crate::keyboard::{Keyboard, ENTER, ERASE};
use crate::layout::{self, Kind, Store, Tab};
use crate::nav::{self, Way};
use crate::pads::{Family, Press};
use crate::people::{self, People, Seen};
use crate::pictures::Pictures;
use crate::state::{List, Request, SocialStatus, State, Update};
use crate::widgets::{
    self, action, call_buttons, call_text, icon_button, label, name, Act, Acts, Call, ChatPhase,
    Counted,
};

/// One step of a widget that is moved with a controller or the arrow keys.
const STEP: i32 = 24;

/// Whether a controller can be used in the bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PadSupport {
    Yes,
    /// The game would see it too. Whether it is Wine that reads it so.
    Refused {
        wine: bool,
    },
    /// SDL is not there.
    NoLibrary,
}

/// What the player used last, for the hints.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hand {
    Keyboard,
    Pad(Family),
}

struct Frame {
    root: gtk::Box,
    title_bar: gtk::CenterBox,
    body: gtk::Widget,
    grip: gtk::Box,
    buttons: gtk::Box,
    pin: Option<(gtk::Button, Icon)>,
}

impl Frame {
    fn new(kind: Kind, body: &impl IsA<gtk::Widget>, acts: &Acts) -> Self {
        let root = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .css_classes(["panel", "widget"])
            .overflow(gtk::Overflow::Hidden)
            .accessible_role(gtk::AccessibleRole::Group)
            .build();
        name(&root, kind.title());
        let title = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        title.append(&icon(kind.icon(), 18).area);
        title.append(&label(kind.title(), "title"));
        let grip = gtk::Box::builder()
            .css_classes(["grip"])
            .valign(gtk::Align::Start)
            .margin_top(4)
            .build();
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 2);
        buttons.set_valign(gtk::Align::Center);
        let pin = kind.can_pin().then(|| {
            let (button, icon) = icon_button("", "pin", 18);
            let acts = acts.clone();
            button.connect_clicked(move |_| acts(Act::Pin(kind)));
            buttons.append(&button);
            (button, icon)
        });
        let (close, _) = icon_button(&format!("Close {}", kind.title()), "close", 18);
        let send = acts.clone();
        close.connect_clicked(move |_| send(Act::Hide(kind)));
        buttons.append(&close);
        let title_bar = gtk::CenterBox::builder()
            .css_classes(["title-bar"])
            .start_widget(&title)
            .center_widget(&grip)
            .end_widget(&buttons)
            .build();
        body.set_vexpand(true);
        root.append(&title_bar);
        root.append(body);
        Frame {
            root,
            title_bar,
            body: body.clone().upcast(),
            grip,
            buttons,
            pin,
        }
    }

    /// Without its buttons and its handle, where nobody can use them.
    fn set_usable(&self, on: bool) {
        self.buttons.set_visible(on);
        self.grip.set_opacity(if on { 1.0 } else { 0.0 });
    }

    fn show_pinned(&self, kind: Kind, pinned: bool) {
        let Some((button, icon)) = &self.pin else {
            return;
        };
        icon.set(if pinned { "pinned" } else { "pin" });
        let text = if pinned {
            format!("Unpin {}", kind.title())
        } else {
            format!("Pin {}, to keep it on screen", kind.title())
        };
        name(button, &text);
        set_class(button, "on", pinned);
    }
}

/// A label that is never cut: its parent only gets the room it must have.
fn whole(text: &str, class: &str) -> gtk::Label {
    let label = label(text, class);
    label.set_ellipsize(gtk::pango::EllipsizeMode::None);
    label
}

/// Shows a widget in this size. In this order: GTK keeps what it measured of a
/// hidden one, and a widget from a smaller page would not get narrower.
fn show_as(widget: &gtk::Box, width: i32, height: i32) {
    widget.set_visible(true);
    widget.set_size_request(width, height);
}

fn set_class(widget: &impl IsA<gtk::Widget>, class: &str, on: bool) {
    if on {
        widget.add_css_class(class);
    } else {
        widget.remove_css_class(class);
    }
}

/// Where the focus is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Region {
    Home,
    Menu,
    Keyboard,
    Widget(Kind),
}

pub struct Ui {
    pub root: gtk::Fixed,
    acts: Acts,
    pub state: RefCell<State>,
    store: RefCell<Store>,
    /// The game's part of the window.
    area: Cell<Rect>,
    home: gtk::Box,
    tabs: BTreeMap<Tab, gtk::Button>,
    menu_button: gtk::Button,
    resume: gtk::Button,
    calls: gtk::Box,
    clock: gtk::Label,
    battery: gtk::Box,
    battery_text: gtk::Label,
    battery_level: Rc<Cell<(u8, bool)>>,
    frames: BTreeMap<Kind, Frame>,
    menu: gtk::Box,
    hints: gtk::Box,
    keyboard: Rc<Keyboard>,
    /// Says what the icon under the pointer or with the focus is. A tooltip
    /// would be a window of its own, and could take a click's release.
    tip: Tip,
    session: Rc<widgets::Session>,
    pub games: Rc<Games>,
    audio: Rc<widgets::Audio>,
    performance: Rc<widgets::Performance>,
    achievements: widgets::Achievements,
    /// Friends, and what is there while it has nobody's.
    people: Rc<People>,
    friends: widgets::Friends,
    pub pictures: Rc<Pictures>,
    chat_room: widgets::ChatRoom,
    settings: widgets::Settings,
    hand: Cell<Hand>,
    pads: Cell<PadSupport>,
    moving: Cell<Option<(Kind, (i32, i32))>>,
    /// The chat's own window has the input.
    in_chat: Cell<bool>,
    /// The chat has a text field that a keyboard would type into.
    wants_keyboard: Cell<bool>,
    /// The player closed the keyboard, although the chat still wants it.
    put_away: Cell<bool>,
    /// The keyboard on the screen is for the search in Friends.
    searching: Cell<bool>,
    pub chat_phase: RefCell<ChatPhase>,
    pub call: RefCell<Call>,
    /// The frames that are in windows of their own while the bar is closed.
    away: RefCell<Vec<Kind>>,
    shown: Cell<bool>,
    /// Something moved: the shape and the chat's place have to follow.
    pub changed: OnceCell<Box<dyn Fn()>>,
}

impl Ui {
    pub fn new(store: Store, acts: Acts) -> Rc<Self> {
        let root = gtk::Fixed::builder().css_classes(["bar-content"]).build();
        let session = widgets::Session::new(&acts);
        let audio = widgets::Audio::new(&acts);
        let performance = widgets::Performance::new();
        let achievements = widgets::Achievements::new();
        let friends = widgets::Friends::new();
        let chat_room = widgets::ChatRoom::new();
        let settings = widgets::Settings::new(&acts);
        let pictures = Pictures::new(&acts);
        let people = People::new(&acts, &pictures);
        let games = Games::new(&acts, &pictures);
        let friends_body = widgets::column(0);
        for body in [
            friends.root.upcast_ref::<gtk::Widget>(),
            people.root.upcast_ref(),
        ] {
            body.set_vexpand(true);
            friends_body.append(body);
        }
        people.root.set_visible(false);
        let frames: BTreeMap<_, _> = [
            (Kind::Session, session.root.clone()),
            (Kind::Games, games.root.clone()),
            (Kind::Audio, audio.root.clone()),
            (Kind::Performance, performance.root.clone()),
            (Kind::Achievements, achievements.root.clone()),
            (Kind::Friends, friends_body),
            (Kind::Discord, chat_room.root.clone()),
            (Kind::Settings, settings.root.clone()),
        ]
        .into_iter()
        .map(|(kind, body)| (kind, Frame::new(kind, &body, &acts)))
        .collect();

        let home = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .css_classes(["panel", "home"])
            .accessible_role(gtk::AccessibleRole::Toolbar)
            .height_request(layout::BAR_HEIGHT)
            .build();
        name(&home, "Ferestre bar");
        let send = |button: &gtk::Button, act: Act| {
            let acts = acts.clone();
            button.connect_clicked(move |_| acts(act.clone()));
        };
        let face = gtk::Box::new(gtk::Orientation::Horizontal, 2);
        face.set_halign(gtk::Align::Center);
        face.append(&icon("mark", 26).area);
        face.append(&icon("chevron", 14).area);
        let menu_button = gtk::Button::builder()
            .child(&face)
            .css_classes(["menu"])
            .build();
        name(&menu_button, "Menu");
        send(&menu_button, Act::Menu);
        let (resume, _) = icon_button("Back to game", "play", 22);
        send(&resume, Act::Close("resume"));
        home.append(&menu_button);
        home.append(&resume);
        let strip = gtk::Box::builder().css_classes(["tabs"]).build();
        let tabs: BTreeMap<_, _> = Tab::ALL
            .iter()
            .map(|tab| {
                let face = gtk::Overlay::new();
                face.set_child(Some(&icon(tab.icon(), 23).area));
                let line = gtk::Box::builder()
                    .css_classes(["tab-line"])
                    .halign(gtk::Align::Center)
                    .valign(gtk::Align::End)
                    .build();
                face.add_overlay(&line);
                let button = gtk::Button::builder().child(&face).build();
                name(&button, tab.title());
                send(&button, Act::Toggle(*tab));
                if tab.kind() != Kind::Settings {
                    strip.append(&button);
                }
                (*tab, button)
            })
            .collect();
        home.append(&strip);
        let calls = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        home.append(&calls);
        let clock = whole("", "clock");
        home.append(&clock);
        let battery = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        battery.add_css_class("battery");
        let battery_level = Rc::new(Cell::new((0, false)));
        let battery_text = whole("", "battery-text");
        battery.append(&draw::battery(battery_level.clone()));
        battery.append(&battery_text);
        battery.set_visible(false);
        home.append(&battery);
        home.append(&tabs[&Tab::Of(Kind::Settings)]);

        let menu = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .css_classes(["panel", "menu"])
            .accessible_role(gtk::AccessibleRole::Menu)
            .width_request(230)
            .visible(false)
            .build();
        name(&menu, "Menu");
        let hints = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(16)
            .css_classes(["hints"])
            // Over a small game they cover a card's last button.
            .can_target(false)
            .build();
        let typed = acts.clone();
        let keyboard = Keyboard::new(move |text| {
            typed(Act::Type(text.into()));
        });

        // The first is the furthest back.
        for frame in frames.values() {
            frame.root.set_visible(false);
            root.put(&frame.root, 0.0, 0.0);
        }
        root.put(&home, 0.0, 0.0);
        root.put(&hints, 0.0, 0.0);
        root.put(&menu, 0.0, 0.0);
        root.put(&keyboard.root, 0.0, 0.0);
        let tip = Tip::new();
        root.put(&tip, 0.0, 0.0);

        let ui = Rc::new(Ui {
            root,
            acts,
            state: RefCell::default(),
            store: RefCell::new(store),
            area: Cell::default(),
            home,
            tabs,
            menu_button,
            resume,
            calls,
            clock,
            battery,
            battery_text,
            battery_level,
            frames,
            menu,
            hints,
            keyboard,
            tip,
            session,
            games,
            audio,
            performance,
            achievements,
            friends,
            people,
            pictures,
            chat_room,
            settings,
            hand: Cell::new(Hand::Keyboard),
            pads: Cell::new(PadSupport::NoLibrary),
            moving: Cell::new(None),
            in_chat: Cell::new(false),
            wants_keyboard: Cell::new(false),
            put_away: Cell::new(false),
            searching: Cell::new(false),
            chat_phase: RefCell::default(),
            call: RefCell::default(),
            away: RefCell::default(),
            shown: Cell::new(false),
            changed: OnceCell::new(),
        });
        ui.connect();
        ui
    }

    fn connect(self: &Rc<Self>) {
        for (kind, frame) in &self.frames {
            let kind = *kind;
            let drag = gtk::GestureDrag::new();
            // Where it was taken hold of, on the page, and where the widget was.
            let hold = Rc::new(Cell::new(None));
            let on_page = |ui: &Ui, drag: &gtk::GestureDrag, x: f64, y: f64| {
                let point = graphene::Point::new(x as f32, y as f32);
                drag.widget()?.compute_point(&ui.root, &point)
            };
            let (ui, held) = (Rc::downgrade(self), hold.clone());
            drag.connect_drag_begin(move |drag, x, y| {
                if let Some(ui) = ui.upgrade() {
                    ui.raise(kind);
                    held.set(on_page(&ui, drag, x, y).map(|at| (at, ui.place_of(kind))));
                }
            });
            let ui = Rc::downgrade(self);
            drag.connect_drag_update(move |drag, x, y| {
                let Some(ui) = ui.upgrade().filter(|ui| !layout::is_compact(ui.area.get())) else {
                    return;
                };
                // The title bar moves along, so the offset is no help.
                let start = drag.start_point().unwrap_or_default();
                let now = on_page(&ui, drag, start.0 + x, start.1 + y);
                if let (Some((from, place)), Some(now)) = (hold.get(), now) {
                    let by = |from: f32, to: f32| (to - from).round() as i32;
                    ui.place(
                        kind,
                        (
                            place.0 + by(from.x(), now.x()),
                            place.1 + by(from.y(), now.y()),
                        ),
                    );
                }
            });
            let ui = Rc::downgrade(self);
            drag.connect_drag_end(move |_, x, y| {
                if let Some(ui) = ui.upgrade().filter(|_| x != 0.0 || y != 0.0) {
                    ui.store.borrow().save();
                }
            });
            frame.title_bar.add_controller(drag);
        }
        for part in &self.session.extra {
            let ui = Rc::downgrade(self);
            part.connect_visible_notify(move |_| {
                // Friends makes room.
                if let Some(ui) = ui.upgrade().filter(|ui| ui.shown.get()) {
                    ui.apply();
                }
            });
        }
        let motion = gtk::EventControllerMotion::new();
        let ui = Rc::downgrade(self);
        motion.connect_motion(move |_, x, y| {
            if let Some(ui) = ui.upgrade() {
                ui.show_tip(ui.root.pick(x, y, gtk::PickFlags::DEFAULT));
            }
        });
        self.root.add_controller(motion);
        let ui = Rc::downgrade(self);
        self.keyboard.on_hide(move || {
            if let Some(ui) = ui.upgrade() {
                ui.hide_keyboard();
            }
        });
    }

    /// Follows the focus, once the page is in its window.
    pub fn follow_focus(self: &Rc<Self>, window: &gtk::Window) {
        let ui = Rc::downgrade(self);
        window.connect_focus_widget_notify(move |_| {
            if let Some(ui) = ui.upgrade().filter(|ui| ui.shown.get()) {
                ui.mark_current();
                ui.render_hints();
                let by_pad = matches!(ui.hand.get(), Hand::Pad(_));
                ui.show_tip(ui.focus().filter(|_| by_pad));
            }
        });
    }

    /// The tip for an icon's button. Anything else has none.
    fn show_tip(&self, on: Option<gtk::Widget>) {
        let text = on.and_then(|on| {
            let button = match on.downcast::<gtk::Button>() {
                Ok(button) => button,
                Err(on) => on.ancestor(gtk::Button::static_type())?.downcast().ok()?,
            };
            let words = button.label().is_some()
                || button.has_css_class("stat")
                || button.has_css_class("entry");
            // A widget that is open says its name itself.
            let open = button.has_css_class("shown-tab") || !button.is_sensitive();
            (!words && !open).then(|| (button.widget_name(), button))
        });
        let place = text.and_then(|(text, button)| {
            // Before the first layout there is no place for it.
            let at = button
                .compute_bounds(&self.root)
                .filter(|at| at.width() > 1.0)?;
            let (width, height) = self.tip.set_text(&text);
            let area = self.area.get();
            let x = at.x() as i32 + at.width() as i32 / 2 - width / 2;
            let most = (area.x + area.width - width - 4).max(area.x + 4);
            let x = x.clamp(area.x + 4, most);
            let y = at.y() + at.height() + 6.0;
            Some(graphene::Rect::new(
                x as f32,
                y.floor(),
                width as f32,
                height as f32,
            ))
        });
        if self.tip.place() != place {
            self.tip.set_place(place);
            self.tell_change();
        }
    }

    fn window(&self) -> Option<gtk::Window> {
        self.root.root().and_downcast()
    }

    fn focus(&self) -> Option<gtk::Widget> {
        GtkWindowExt::focus(&self.window()?)
    }

    // What is on screen.

    /// Whether Friends has somebody's to show.
    fn has_people(&self) -> bool {
        has_people(&self.state.borrow())
    }

    /// Whether the player is in it then.
    fn in_people(&self) -> bool {
        self.region() == Some(Region::Widget(Kind::Friends)) && self.has_people()
    }

    /// Whether the Xodus client is too old for this widget. It has no place on
    /// the bar then.
    fn is_left_out(&self, kind: Kind) -> bool {
        let state = self.state.borrow();
        match kind {
            Kind::Friends => state.has_no_friends,
            Kind::Achievements => state.achievements.status == SocialStatus::TooOld,
            _ => false,
        }
    }

    /// Which icon stands for a widget now. Friends has two.
    fn tab_of(&self, kind: Kind) -> Tab {
        if kind == Kind::Friends && self.people.is_on_chats() {
            Tab::Chats
        } else {
            Tab::Of(kind)
        }
    }

    fn tab(&self, kind: Kind) -> &gtk::Button {
        &self.tabs[&self.tab_of(kind)]
    }

    fn is_lit(&self, tab: Tab) -> bool {
        self.visible().contains(&tab.kind()) && self.tab_of(tab.kind()) == tab
    }

    fn mark_tabs(&self) {
        for (tab, button) in &self.tabs {
            let lit = self.is_lit(*tab);
            button.set_visible(!self.is_left_out(tab.kind()));
            set_class(button, "shown-tab", lit);
            button.update_state(&[gtk::accessible::State::Expanded(Some(lit))]);
        }
    }

    /// The widgets on the page now, in the order of the bar.
    pub fn visible(&self) -> Vec<Kind> {
        let area = self.area.get();
        let mut store = self.store.borrow_mut();
        let screen = store.screen(area);
        let mut kinds: Vec<_> = if layout::is_compact(area) {
            screen.current.into_iter().collect()
        } else {
            screen.open.iter().copied().collect()
        };
        kinds.retain(|kind| !self.is_left_out(*kind));
        kinds
    }

    pub fn pinned(&self) -> Vec<Kind> {
        let store = self.store.borrow();
        let pinned = store.saved.pinned.iter().copied();
        pinned.filter(|kind| !self.is_left_out(*kind)).collect()
    }

    /// Whether anybody can see this widget, now or once the bar is closed.
    pub fn is_watched(&self, kind: Kind) -> bool {
        if self.shown.get() {
            self.visible().contains(&kind)
                || (kind == Kind::Performance && self.pinned().contains(&kind))
        } else {
            self.pinned().contains(&kind)
        }
    }

    fn place_of(&self, kind: Kind) -> (i32, i32) {
        let area = self.area.get();
        let place = if layout::is_compact(area) {
            None
        } else {
            let mut store = self.store.borrow_mut();
            store.screen(area).places.get(&kind).copied()
        };
        let place = place.unwrap_or_else(|| layout::default_place(kind, area));
        layout::keep_inside(place, layout::size(kind, area), area)
    }

    fn place(&self, kind: Kind, place: (i32, i32)) {
        let area = self.area.get();
        let place = layout::keep_inside(place, layout::size(kind, area), area);
        self.store
            .borrow_mut()
            .screen(area)
            .places
            .insert(kind, place);
        self.root.move_(
            &self.frames[&kind].root,
            f64::from(area.x + place.0),
            f64::from(area.y + place.1),
        );
        self.tell_change();
    }

    fn tell_change(&self) {
        if let Some(changed) = self.changed.get() {
            changed();
        }
    }

    /// Prepares the page for a game's part of the window.
    pub fn open(&self, area: Rect, pads: PadSupport, family: Option<Family>) {
        self.area.set(area);
        self.pads.set(pads);
        self.moving.set(None);
        self.in_chat.set(false);
        self.menu.set_visible(false);
        self.tip.set_place(None);
        self.session.stop_asking();
        self.games.open();
        self.state.borrow_mut().stop = None;
        self.pictures.scale.set(self.root.scale_factor());
        self.pictures.retry();
        // With a pad connected, it most likely is what opened the bar.
        self.hand.set(family.map_or(Hand::Keyboard, Hand::Pad));
        self.shown.set(true);
        self.show_clock();
        self.render_all();
        self.apply();
        self.watch();
    }

    pub fn fade_in(&self) {
        self.root.add_css_class("shown");
        if let Some(window) = self.window() {
            window.set_focus_visible(true);
        }
        self.mark_current();
        self.render_hints();
    }

    pub fn fade_out(&self) {
        self.root.remove_css_class("shown");
    }

    pub fn closed(&self) {
        self.shown.set(false);
        self.in_chat.set(false);
        self.stop_moving(true);
        self.drop_keyboard();
        self.watch();
    }

    /// Puts everything where it goes.
    fn apply(&self) {
        let area = self.area.get();
        let visible = self.visible();
        if !visible.contains(&Kind::Friends) {
            self.stop_typing();
        }
        self.mark_tabs();
        for (kind, frame) in &self.frames {
            if self.away.borrow().contains(kind) {
                continue;
            }
            let shown = visible.contains(kind);
            if shown {
                let at = self.rect_of(*kind);
                show_as(&frame.root, at.width, at.height);
                let (x, y) = (area.x + at.x, area.y + at.y);
                self.root.move_(&frame.root, f64::from(x), f64::from(y));
            }
            frame.root.set_visible(shown);
        }
        let home_x = f64::from(self.centred(&self.home));
        let top = area.y + layout::BAR_TOP.min(area.height / 20);
        self.root.move_(&self.home, home_x, f64::from(top));
        let below = f64::from(top + layout::BAR_HEIGHT + 6);
        self.root.move_(&self.menu, home_x, below);
        self.place_keyboard();
        self.place_hints();
        self.tell_change();
    }

    /// Where a widget is on the area, and how large. Friends uses what
    /// Achievements leaves under it, and makes room for Session.
    fn rect_of(&self, kind: Kind) -> Rect {
        let area = self.area.get();
        let (width, mut height) = layout::size(kind, area);
        let (x, mut y) = self.place_of(kind);
        if kind == Kind::Friends {
            let at_home = |kind| self.place_of(kind) == layout::default_place(kind, area);
            let below = self.visible().contains(&Kind::Achievements) && at_home(Kind::Achievements);
            if self.has_people() && !layout::is_compact(area) && at_home(kind) && !below {
                height = layout::tall_friends(area);
            }
            let taken = self.taken_from_friends();
            (y, height) = (y + taken, height - taken);
        }
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    /// Session is taller while it says or asks something. Friends, just under
    /// it, gives it that much, if the player moved neither.
    fn taken_from_friends(&self) -> i32 {
        let area = self.area.get();
        let at_home = |kind| self.place_of(kind) == layout::default_place(kind, area);
        if layout::is_compact(area)
            || !self.visible().contains(&Kind::Session)
            || !at_home(Kind::Session)
            || !at_home(Kind::Friends)
        {
            return 0;
        }
        let (width, height) = layout::size(Kind::Session, area);
        let session = &self.frames[&Kind::Session].root;
        session.set_size_request(width, height);
        let needed = session.measure(gtk::Orientation::Vertical, width).0;
        (needed - height).max(0)
    }

    fn centred(&self, widget: &impl IsA<gtk::Widget>) -> i32 {
        let area = self.area.get();
        // What GtkFixed gives it.
        area.x + (area.width - widget.measure(gtk::Orientation::Horizontal, -1).0) / 2
    }

    fn put_at_bottom(&self, widget: &impl IsA<gtk::Widget>, margin: i32) {
        let area = self.area.get();
        let height = widget.measure(gtk::Orientation::Vertical, -1).0;
        let y = area.y + area.height - height - margin;
        self.root
            .move_(widget, f64::from(self.centred(widget)), f64::from(y));
    }

    fn place_keyboard(&self) {
        self.put_at_bottom(&self.keyboard.root, 62);
        let typed_in = if self.searching.get() {
            Kind::Friends
        } else {
            Kind::Discord
        };
        if !self.keyboard.is_shown() || !self.visible().contains(&typed_in) {
            return;
        }
        let area = self.area.get();
        let keys = &self.keyboard.root;
        let measure = |way| keys.measure(way, -1).0;
        let (width, height) = (
            measure(gtk::Orientation::Horizontal),
            measure(gtk::Orientation::Vertical),
        );
        let wanted = Rect {
            x: (area.width - width) / 2,
            y: area.height - height - 62,
            width,
            height,
        };
        let chat = self.rect_of(typed_in);
        let (left, height) = layout::beside_chat(wanted, chat, area);
        self.root
            .move_(keys, f64::from(area.x + left), f64::from(area.y + wanted.y));
        self.frames[&typed_in]
            .root
            .set_size_request(chat.width, height);
    }

    fn place_hints(&self) {
        let compact = layout::is_compact(self.area.get());
        self.put_at_bottom(&self.hints, if compact { 12 } else { 24 });
    }

    /// The parts of the page that are there, in the window's coordinates.
    pub fn rects(&self) -> Vec<graphene::Rect> {
        let mut parts: Vec<&gtk::Widget> = vec![
            self.home.upcast_ref(),
            self.hints.upcast_ref(),
            self.menu.upcast_ref(),
            self.keyboard.root.upcast_ref(),
        ];
        for frame in self.frames.values() {
            parts.push(frame.root.upcast_ref());
        }
        parts
            .into_iter()
            .filter(|part| part.is_mapped() && part.is_ancestor(&self.root))
            .filter_map(|part| part.compute_bounds(&self.window()?))
            .chain(self.tip.place())
            .collect()
    }

    /// Session's Suspend, while it is on screen.
    pub fn suspend_button(&self) -> Option<gtk::Widget> {
        self.session.suspend_button().cloned().map(Cast::upcast)
    }

    /// The bar itself, and the buttons on it by name.
    pub fn home(&self) -> (gtk::Widget, Vec<(&'static str, gtk::Widget)>) {
        let mut buttons = vec![
            ("Menu", self.menu_button.clone().upcast()),
            ("Back to game", self.resume.clone().upcast()),
        ];
        for (tab, button) in &self.tabs {
            buttons.push((tab.title(), button.clone().upcast()));
        }
        (self.home.clone().upcast(), buttons)
    }

    pub fn frame(&self, kind: Kind) -> gtk::Widget {
        self.frames[&kind].root.clone().upcast()
    }

    /// Where the chat's window goes, if there is a place for it.
    pub fn chat_place(&self) -> Option<graphene::Rect> {
        let hole = &self.chat_room.hole;
        (self.shown.get()
            && self.visible().contains(&Kind::Discord)
            && *self.chat_phase.borrow() == ChatPhase::Ready)
            .then(|| hole.compute_bounds(&self.window()?))
            .flatten()
            .filter(|place| place.width() > 1.0 && place.height() > 1.0)
    }

    fn raise(&self, kind: Kind) {
        let frame = &self.frames[&kind].root;
        // Over the other widgets, and under the bar. Doing it only when
        // needed keeps a button that is being pressed in place.
        if self.home.prev_sibling().as_ref() != Some(frame.upcast_ref()) {
            frame.insert_before(&self.root, Some(&self.home));
        }
    }

    fn mark_current(&self) {
        let current = match self.region() {
            Some(Region::Widget(kind)) => Some(kind),
            _ => None,
        };
        for (kind, frame) in &self.frames {
            set_class(&frame.root, "current", current == Some(*kind));
        }
        if let Some(kind) = current {
            self.raise(kind);
        }
    }

    // Pinned widgets, in windows of their own while the bar is closed.

    /// Takes the pinned widgets off the page. Each comes with its place.
    pub fn take_pins(&self) -> Vec<(Kind, gtk::Widget, Rect)> {
        let area = self.area.get();
        let margin = layout::margin(area);
        let mut pins = Vec::new();
        for kind in self.pinned() {
            let (width, height) = layout::size(kind, area);
            // The place it has among the others, on a small screen too: the
            // middle is where the game is.
            let (x, y) = if layout::is_compact(area) {
                let wide = Rect {
                    x: 0,
                    y: 0,
                    width: area.width.max(1500),
                    height: area.height.max(800),
                };
                let (x, y) = layout::default_place(kind, wide);
                (
                    if 2 * x > wide.width {
                        area.width - margin - width
                    } else {
                        margin
                    },
                    if 2 * y > wide.height {
                        area.height - margin - height
                    } else {
                        margin
                    },
                )
            } else {
                self.place_of(kind)
            };
            let frame = Rect {
                x,
                y,
                width,
                height,
            };
            self.render(kind);
            let (widget, at) = if kind == Kind::Performance {
                let counter: gtk::Widget = self.performance.counter.clone().upcast();
                // Wide enough for three digits, so that it stays put.
                let size = (184, 40);
                counter.set_size_request(size.0, size.1);
                let (x, y) = layout::shrink(frame, size, area);
                (
                    counter,
                    Rect {
                        x,
                        y,
                        width: size.0,
                        height: size.1,
                    },
                )
            } else {
                let parts = &self.frames[&kind];
                parts.set_usable(false);
                parts.root.remove_css_class("current");
                show_as(&parts.root, width, height);
                self.root.remove(&parts.root);
                self.away.borrow_mut().push(kind);
                (parts.root.clone().upcast(), frame)
            };
            let on_window = Rect {
                x: at.x + area.x,
                y: at.y + area.y,
                ..at
            };
            pins.push((kind, widget, on_window));
        }
        pins
    }

    /// The windows of the pinned widgets are gone: back on the page.
    pub fn give_back_pins(&self) {
        for kind in self.away.take() {
            let frame = &self.frames[&kind];
            frame.set_usable(true);
            frame.root.set_visible(false);
            self.root.put(&frame.root, 0.0, 0.0);
            self.raise(kind);
        }
    }

    // What the widgets show.

    pub fn update(&self, update: Update) {
        if let Some(picture) = update.picture {
            self.pictures.hear(picture);
        }
        let lists = [Kind::Achievements, Kind::Friends];
        let left_out = lists.map(|kind| self.is_left_out(kind));
        let mut state = self.state.borrow_mut();
        let mut touched = Vec::new();
        let had_people = has_people(&state);
        let another = update.launch.as_ref().is_some_and(|launch| {
            state.launch.as_ref().map(|before| &before.id) != Some(&launch.id)
        });
        if another {
            // Nothing of one game may be shown for another.
            *state = State {
                battery: state.battery,
                has_no_friends: state.has_no_friends,
                games: state.games.take(),
                ..State::default()
            };
            touched.extend(Kind::ALL);
        }
        if update.launch.is_some() {
            state.launch = update.launch;
            touched.extend([Kind::Session, Kind::Audio, Kind::Achievements]);
        }
        if update.player_name.is_some() {
            state.player_name = update.player_name;
            touched.push(Kind::Session);
        }
        let shown = state.launch.as_ref().map(|launch| &launch.id);
        let is_shown = update.stop_of.is_none() || update.stop_of.as_ref() == shown;
        if update.stop.is_some() && is_shown {
            state.stop = update.stop;
            touched.extend([Kind::Session, Kind::Games]);
        }
        if update.games.is_some() && update.games != state.games {
            state.games = update.games;
            touched.push(Kind::Games);
        }
        if let Some(aside) = update.aside {
            state.aside = aside;
            touched.push(Kind::Games);
        }
        if update.played_s.is_some() {
            state.played_s = update.played_s;
            touched.push(Kind::Session);
        }
        if update.audio.is_some() && update.audio != state.audio {
            state.audio = update.audio;
            touched.push(Kind::Audio);
        }
        if let Some(nobody) = update.nobody.filter(|nobody| *nobody != state.nobody) {
            state.nobody = nobody;
            touched.push(Kind::Friends);
        }
        if update.people_gone {
            state.people = None;
            touched.push(Kind::Friends);
        }
        if let Some(view) = update.people {
            match view.support {
                Support::TooOld => state.has_no_friends = true,
                Support::Ready => state.has_no_friends = false,
                // The client has not answered, or was not asked.
                Support::Asking | Support::Trouble(_) => {}
            }
            state.people = Some(view);
            touched.push(Kind::Friends);
        }
        if let Some(list) = update
            .achievements
            .filter(|list| *list != state.achievements)
        {
            state.achievements = list;
            touched.push(Kind::Achievements);
        }
        if update.battery.is_some() {
            state.battery = update.battery;
        }
        let turned = had_people != has_people(&state);
        drop(state);
        if another {
            self.performance.forget();
            self.pictures.forget();
            self.games.reset();
        }
        if another || update.people_gone {
            self.people.reset();
        }
        if let Some(notice) = update.said {
            self.people.hear(&notice);
        }
        if let Some(stays) = update.stays {
            self.games.hear(stays);
        }
        for kind in touched {
            if self.is_watched(kind) {
                self.render(kind);
            }
        }
        if self.shown.get() {
            if turned || left_out != lists.map(|kind| self.is_left_out(kind)) {
                self.make_room();
            }
            self.show_clock();
        }
    }

    /// One of the lists went from the bar, or came back.
    fn make_room(&self) {
        let gone = match self.region() {
            Some(Region::Widget(kind)) => self.is_left_out(kind),
            Some(Region::Home) => self.focus().is_some_and(|focus| {
                self.tabs
                    .iter()
                    .any(|(tab, button)| focus == *button && self.is_left_out(tab.kind()))
            }),
            _ => false,
        };
        if gone {
            self.focus_first();
        }
        self.apply();
        self.watch();
        if self.visible().contains(&Kind::Settings) {
            self.render(Kind::Settings);
        }
    }

    /// What the game's frame counter says, every half second while somebody
    /// looks at it.
    pub fn count(&self, counted: Counted) {
        self.performance.add(counted);
        self.render(Kind::Performance);
    }

    /// Shows a widget's news. What had the focus may be gone after that, and
    /// GTK would look for something else on the whole page. The player stays at
    /// the same place in the widget.
    fn render(&self, kind: Kind) {
        if kind == Kind::Friends && self.has_people() {
            // It keeps the focus with whom it was on.
            let was_inside = self.region() == Some(Region::Widget(kind));
            self.draw(kind);
            if was_inside && self.focus().is_none_or(|focus| !focus.is_mapped()) {
                self.people.enter();
            }
            return;
        }
        let body = &self.frames[&kind].body;
        let inside = || self.focus().filter(|focus| focus.is_ancestor(body));
        let place = inside().map(|focus| {
            let all = nav::focusable(body);
            all.iter().position(|widget| *widget == focus).unwrap_or(0)
        });
        self.draw(kind);
        if let Some(place) = place.filter(|_| inside().is_none()) {
            let all = nav::focusable(body);
            if let Some(widget) = all.get(place).or(all.last()) {
                widget.grab_focus();
            } else {
                self.tab(kind).grab_focus();
                if kind == Kind::Discord {
                    // It is there now, and the player was waiting in it. Its
                    // window first has to be told where to go.
                    self.later(|ui| {
                        let tab = ui.tab(Kind::Discord).upcast_ref::<gtk::Widget>();
                        if ui.focus().as_ref() == Some(tab) {
                            ui.enter(Kind::Discord);
                        }
                    });
                }
            }
        }
    }

    fn draw(&self, kind: Kind) {
        let state = self.state.borrow();
        match kind {
            Kind::Session => {
                self.session.render(&state);
                self.show_time(&state);
            }
            Kind::Games => self.games.render(&state),
            Kind::Audio => self.audio.render(&state, &self.acts),
            Kind::Performance => self.performance.render(),
            Kind::Achievements => self.achievements.render(&state, &self.acts, &self.pictures),
            Kind::Friends => {
                let people = state.people.as_ref().filter(|_| has_people(&state));
                self.people.root.set_visible(people.is_some());
                self.friends.root.set_visible(people.is_none());
                match people {
                    Some(view) => self.people.render(view, self.people_seen()),
                    None => self.friends.render(&state, &self.acts),
                }
            }
            Kind::Discord => {
                self.chat_room
                    .render(&self.chat_phase.borrow(), &self.call.borrow(), &self.acts)
            }
            Kind::Settings => {
                let pads = match self.pads.get() {
                    PadSupport::Yes => {
                        "The game does not see the controller while the bar is open."
                    }
                    PadSupport::Refused { wine: false } => {
                        "This game reads the controller in a way that the bar can't hold back, so \
                         the bar is for the keyboard and mouse here."
                    }
                    PadSupport::Refused { wine: true } => {
                        "This game's Proton reads the controller in a way that the bar can't hold \
                         back, so the bar is for the keyboard and mouse here."
                    }
                    PadSupport::NoLibrary => {
                        "SDL is missing, so the bar is for the keyboard and mouse."
                    }
                };
                let counter = self
                    .store
                    .borrow()
                    .saved
                    .pinned
                    .contains(&Kind::Performance);
                let keeps_focus = state
                    .launch
                    .as_ref()
                    .is_some_and(|launch| self.needs_keep_focus(&launch.product_id, &launch.id));
                let old = [Kind::Friends, Kind::Achievements]
                    .into_iter()
                    .filter(|kind| self.is_left_out(*kind))
                    .map(Kind::title);
                self.settings
                    .render(counter, pads, keeps_focus, &old.collect::<Vec<_>>());
            }
        }
        let pinned = self.store.borrow().saved.pinned.contains(&kind);
        self.frames[&kind].show_pinned(kind, pinned);
    }

    fn render_all(&self) {
        for kind in self.visible() {
            self.render(kind);
        }
        self.render_call();
    }

    fn show_time(&self, state: &State) {
        let played = state.played_s.map(Duration::from_secs).or_else(|| {
            let launch = state.launch.as_ref()?;
            let away = Duration::from_secs(launch.away);
            Some(running_for(launch.start_time)?.saturating_sub(away))
        });
        self.session.show_time(played);
    }

    /// The time, the battery and the play time, once a second or less.
    pub fn show_clock(&self) {
        let now = glib::DateTime::now_local();
        let text = now.and_then(|now| now.format("%H:%M")).unwrap_or_default();
        if self.clock.label() != text {
            self.clock.set_label(&text);
            self.clock
                .update_property(&[gtk::accessible::Property::Label(&format!("Time {text}"))]);
            let state = self.state.borrow();
            self.show_time(&state);
            let level = state
                .battery
                .or_else(|| battery(std::path::Path::new("/sys/class/power_supply")));
            drop(state);
            self.show_battery(level);
        } else if let Some(level) = self.state.borrow().battery {
            self.show_battery(Some(level));
        }
    }

    fn show_battery(&self, level: Option<(u8, bool)>) {
        let before = self.battery.is_visible();
        self.battery.set_visible(level.is_some());
        if let Some((percent, charging)) = level {
            self.battery_level.set((percent, charging));
            self.battery_text.set_label(&format!("{percent}%"));
            let more = if charging { ", charging" } else { "" };
            name(&self.battery, &format!("Battery {percent}%{more}"));
            self.battery.queue_draw();
            if let Some(picture) = self.battery.first_child() {
                picture.queue_draw();
            }
        }
        if before != level.is_some() && self.shown.get() {
            self.apply();
        }
    }

    pub fn render_call(&self) {
        while let Some(child) = self.calls.first_child() {
            self.calls.remove(&child);
        }
        let call = self.call.borrow().clone();
        if call.state != CallState::None {
            for button in call_buttons(&call, &self.acts, "call") {
                self.calls.append(&button);
            }
            name(&self.calls, &call_text(&call));
        }
        if self.is_watched(Kind::Discord) {
            self.render(Kind::Discord);
        }
        if self.shown.get() {
            self.apply();
        }
    }

    /// Tells the workers what is being looked at.
    fn watch(&self) {
        for (list, kind) in [
            (List::Audio, Kind::Audio),
            (List::Friends, Kind::Friends),
            (List::Achievements, Kind::Achievements),
            (List::Games, Kind::Games),
        ] {
            let has_own = kind == Kind::Friends && self.has_people();
            let on = self.is_watched(kind) && !has_own;
            (self.acts)(Act::Request(Request::Watch(list, on)));
        }
        self.people.watch(self.people_seen());
    }

    fn people_seen(&self) -> Seen {
        match (self.is_watched(Kind::Friends), self.shown.get()) {
            // Also before it is known whether there is somebody's.
            (true, true) => Seen::Open,
            (true, false) => Seen::Pinned,
            _ => Seen::No,
        }
    }

    // What the player does.

    pub fn toggle(&self, tab: Tab) {
        self.tip.set_place(None);
        if self.is_lit(tab) {
            return self.hide(tab.kind());
        }
        self.show_tab(tab);
        if tab == Tab::Chats {
            // To all of them, whichever was open the last time.
            self.people.turn_to(true);
            // It has to be on screen before it can have the focus.
            self.later(|ui| {
                if ui.is_lit(Tab::Chats) && ui.has_people() {
                    ui.people.enter_chats();
                }
            });
        }
    }

    /// Shows what an icon is for. Friends stays on its page if that is one of
    /// the icon's.
    fn show_tab(&self, tab: Tab) {
        let kind = tab.kind();
        if self.tab_of(kind) != tab {
            self.stop_typing();
            self.people.turn_to(tab == Tab::Chats);
        }
        self.show(kind);
    }

    pub fn show(&self, kind: Kind) {
        let area = self.area.get();
        {
            let mut store = self.store.borrow_mut();
            let screen = store.screen(area);
            screen.current = Some(kind);
            screen.open.insert(kind);
            store.save();
        }
        self.moving.set(None);
        self.render(kind);
        self.apply();
        self.raise(kind);
        self.watch();
    }

    pub fn hide(&self, kind: Kind) {
        let area = self.area.get();
        {
            let mut store = self.store.borrow_mut();
            let screen = store.screen(area);
            screen.open.remove(&kind);
            screen.current = screen.current.filter(|current| *current != kind);
            store.save();
        }
        if self.region() == Some(Region::Widget(kind)) {
            self.tab(kind).grab_focus();
        }
        self.apply();
        self.watch();
    }

    pub fn pin(&self, kind: Kind) {
        if !kind.can_pin() {
            return;
        }
        {
            let mut store = self.store.borrow_mut();
            if !store.saved.pinned.remove(&kind) {
                store.saved.pinned.insert(kind);
            }
            store.save();
        }
        for shown in self.visible() {
            if shown == kind || shown == Kind::Settings {
                self.render(shown);
            }
        }
        self.watch();
    }

    pub fn reset_places(&self) {
        let area = self.area.get();
        {
            let mut store = self.store.borrow_mut();
            store.screen(area).places.clear();
            store.save();
        }
        self.apply();
    }

    pub fn needs_keep_focus(&self, product: &str, launch: &str) -> bool {
        self.store.borrow().saved.needs_keep_focus(product, launch)
    }

    pub fn saw_minimize(&self, product: &str, launch: &str) {
        let mut store = self.store.borrow_mut();
        store.saved.saw_minimize(product, launch);
        store.save();
    }

    pub fn forget_minimize(&self, product: &str) {
        {
            let mut store = self.store.borrow_mut();
            store.saved.forget_minimize(product);
            store.save();
        }
        if self.region() == Some(Region::Widget(Kind::Settings)) {
            // Its button goes away.
            self.tab(Kind::Settings).grab_focus();
        }
        self.render(Kind::Settings);
    }

    /// Opens or closes the menu.
    pub fn menu(&self) {
        if self.menu.is_visible() {
            self.menu.set_visible(false);
            self.menu_button.grab_focus();
            self.tell_change();
            return;
        }
        while let Some(child) = self.menu.first_child() {
            self.menu.remove(&child);
        }
        let stop = self
            .state
            .borrow()
            .launch
            .as_ref()
            .is_some_and(|launch| launch.can_stop);
        let mut items = vec![("Back to game", Act::Close("resume"))];
        if stop {
            items.push(("Stop game…", Act::AskStop));
        }
        items.push(("Put widgets back in place", Act::ResetPlaces));
        items.push(("Settings", Act::Open(Kind::Settings)));
        for (text, act) in items {
            let button = action(text, &self.acts, act);
            button.set_css_classes(&["item"]);
            if let Some(label) = button.child().and_downcast::<gtk::Label>() {
                label.set_xalign(0.0);
            }
            button.set_accessible_role(gtk::AccessibleRole::MenuItem);
            self.menu.append(&button);
        }
        self.menu.set_visible(true);
        if let Some(first) = self.menu.first_child() {
            first.grab_focus();
        }
        self.tell_change();
    }

    /// Anything done from the menu closes it.
    pub fn close_menu(&self) {
        if self.menu.is_visible() {
            self.menu();
        }
    }

    pub fn ask_stop(&self) {
        self.show(Kind::Session);
        self.session.ask();
    }

    fn region(&self) -> Option<Region> {
        let focus = self.focus()?;
        let inside = |root: &gtk::Widget| focus == *root || focus.is_ancestor(root);
        if inside(self.home.upcast_ref()) {
            Some(Region::Home)
        } else if inside(self.menu.upcast_ref()) {
            Some(Region::Menu)
        } else if inside(self.keyboard.root.upcast_ref()) {
            Some(Region::Keyboard)
        } else {
            self.frames
                .iter()
                .find(|(_, frame)| inside(frame.root.upcast_ref()))
                .map(|(kind, _)| Region::Widget(*kind))
        }
    }

    /// The widget the player is in, or the last one shown.
    fn current(&self) -> Option<Kind> {
        if self.in_chat.get() {
            return Some(Kind::Discord);
        }
        match self.region() {
            Some(Region::Widget(kind)) => Some(kind),
            _ => None,
        }
    }

    /// Puts the focus where a player starts.
    pub fn focus_first(&self) {
        self.resume.grab_focus();
    }

    /// The window can drop the focus while it is being shown.
    pub fn keep_focus(&self) {
        if self.focus().is_none_or(|focus| !focus.is_mapped()) {
            self.focus_first();
        }
    }

    pub fn home_width(&self) -> i32 {
        self.home.width()
    }

    fn enter(&self, kind: Kind) {
        self.raise(kind);
        if kind == Kind::Discord && *self.chat_phase.borrow() == ChatPhase::Ready {
            (self.acts)(Act::FocusChat);
            return;
        }
        if kind == Kind::Friends && self.has_people() {
            return self.people.enter();
        }
        let frame = &self.frames[&kind];
        let inside = nav::focusable(frame.root.upcast_ref());
        // What the widget is for comes before its title's buttons.
        let first = inside
            .iter()
            .find(|widget| !widget.is_ancestor(&frame.title_bar))
            .or(inside.first());
        match first {
            Some(widget) => widget.grab_focus(),
            None => self.tab(kind).grab_focus(),
        };
    }

    /// To the next widget, or the one before.
    fn cycle(&self, by: isize) {
        self.people.close_over();
        let kinds = self.visible();
        let current = self.current();
        if layout::is_compact(self.area.get()) {
            let mut all = Tab::ALL.to_vec();
            all.retain(|tab| !self.is_left_out(tab.kind()));
            let now = current.or(kinds.first().copied());
            let now = now.map(|now| self.tab_of(now));
            let next = match now.and_then(|now| all.iter().position(|tab| *tab == now)) {
                Some(at) => (at as isize + by).rem_euclid(all.len() as isize) as usize,
                None => 0,
            };
            self.show_tab(all[next]);
            let ui_kind = all[next].kind();
            // It has to be on screen before it can have the focus.
            self.later(move |ui| ui.enter(ui_kind));
            return;
        }
        // The bar itself is one of the stops.
        let count = kinds.len() as isize + 1;
        let at = current
            .and_then(|now| kinds.iter().position(|kind| *kind == now))
            .map_or(0, |at| at as isize + 1);
        match (at + by).rem_euclid(count) {
            0 => {
                let tab = current.map_or(&self.resume, |kind| self.tab(kind));
                tab.grab_focus();
            }
            next => self.enter(kinds[next as usize - 1]),
        }
    }

    /// After the next layout.
    fn later(&self, act: impl Fn(&Ui) + 'static) {
        self.after(Duration::from_millis(30), act);
    }

    fn after(&self, time: Duration, act: impl Fn(&Ui) + 'static) {
        let acts = self.acts.clone();
        let act: Rc<dyn Fn(&Ui)> = Rc::new(act);
        glib::timeout_add_local_once(time, move || {
            acts(Act::Later(Later(act.clone())));
        });
    }

    fn go(&self, way: Way) {
        self.show_focus();
        let Some(focus) = self.focus().filter(|focus| focus.is_mapped()) else {
            self.focus_first();
            return;
        };
        if let Some(scale) = focus.downcast_ref::<gtk::Scale>() {
            if matches!(way, Way::Left | Way::Right) {
                scale.set_value(scale.value() + 5.0 * f64::from(way.step().0));
                return;
            }
        }
        let region = self.region();
        let root: gtk::Widget = match region {
            Some(Region::Home) => self.home.clone().upcast(),
            Some(Region::Menu) => self.menu.clone().upcast(),
            Some(Region::Keyboard) => self.keyboard.root.clone().upcast(),
            Some(Region::Widget(kind)) => self.frame(kind),
            None => return self.focus_first(),
        };
        // A menu or a question of Friends keeps the focus.
        let over = self.people.over_root().filter(|_| self.in_people());
        if way == Way::Up && self.in_people() && self.people.waits_at_top() {
            return;
        }
        // Rows that are scrolled away lie behind the buttons above and below.
        let page = self.people.scrolled_root(&focus);
        let inner = over.as_ref().or(page.as_ref());
        if inner.is_some_and(|inner| nav::step(inner, &focus, way)) || over.is_some() {
            return;
        }
        if nav::step(&root, &focus, way) {
            return;
        }
        match region {
            Some(Region::Home) if way == Way::Down => {
                let visible = self.visible();
                let own = self
                    .tabs
                    .iter()
                    .find(|(_, button)| **button == focus)
                    .map(|(tab, _)| tab.kind())
                    .filter(|kind| visible.contains(kind));
                if let Some(kind) = own.or(visible.first().copied()) {
                    self.enter(kind);
                }
            }
            Some(Region::Widget(kind)) => {
                let others: Vec<_> = self
                    .visible()
                    .into_iter()
                    .filter(|other| *other != kind)
                    .filter_map(|other| {
                        Some((other, self.frame(other).compute_bounds(&self.root)?))
                    })
                    .collect();
                let boxes: Vec<_> = others.iter().map(|(_, bounds)| *bounds).collect();
                let next = root
                    .compute_bounds(&self.root)
                    .and_then(|from| nav::target(from, &boxes, way));
                match next {
                    Some(index) => self.enter(others[index].0),
                    None if way == Way::Up => {
                        self.tab(kind).grab_focus();
                    }
                    None => {}
                }
            }
            _ => {}
        }
    }

    fn show_focus(&self) {
        if let Some(window) = self.window() {
            window.set_focus_visible(true);
        }
    }

    fn scroll(&self, way: Way) {
        let Some(kind) = self.current().or(self.visible().first().copied()) else {
            return;
        };
        fn find(widget: &gtk::Widget) -> Option<gtk::ScrolledWindow> {
            if !widget.is_mapped() {
                return None;
            }
            if let Some(scroll) = widget.downcast_ref::<gtk::ScrolledWindow>() {
                return Some(scroll.clone());
            }
            let mut child = widget.first_child();
            while let Some(widget) = child {
                if let Some(found) = find(&widget) {
                    return Some(found);
                }
                child = widget.next_sibling();
            }
            None
        }
        if let Some(scroll) = find(&self.frame(kind)) {
            let adjustment = scroll.vadjustment();
            let by = adjustment.page_size() * 0.8 * f64::from(way.step().1);
            adjustment.set_value(adjustment.value() + by);
        }
    }

    fn start_moving(&self) {
        if layout::is_compact(self.area.get()) {
            return;
        }
        let Some(kind) = self.current() else { return };
        // It would stay where the widget was.
        self.tip.set_place(None);
        self.tell_change();
        self.moving.set(Some((kind, self.place_of(kind))));
        self.frames[&kind].root.add_css_class("moving");
        self.render_hints();
    }

    fn stop_moving(&self, keep: bool) {
        let Some((kind, before)) = self.moving.take() else {
            return;
        };
        self.frames[&kind].root.remove_css_class("moving");
        if !keep {
            self.place(kind, before);
        }
        self.store.borrow().save();
        self.render_hints();
    }

    fn move_by(&self, kind: Kind, way: Way) {
        let ((x, y), (dx, dy)) = (self.place_of(kind), way.step());
        self.place(kind, (x + dx * STEP, y + dy * STEP));
    }

    /// Puts the keyboard away if it is there for Friends. The focus stays with
    /// what the player pressed.
    fn stop_typing(&self) -> bool {
        let typed = self.searching.replace(false);
        if typed {
            self.keyboard.show(false);
            self.people.set_typing(false);
            self.render_hints();
        }
        typed
    }

    fn hide_keyboard(&self) {
        if self.stop_typing() {
            self.apply();
            // To what was found.
            self.people.enter();
            self.render_hints();
            return;
        }
        // The chat does not hear of this, and will not ask again for the same
        // field: see bring_back_keyboard.
        self.put_away.set(self.wants_keyboard.get());
        self.keyboard.show(false);
        self.render_hints();
        self.apply();
        if self.visible().contains(&Kind::Discord) {
            self.enter(Kind::Discord);
        }
    }

    /// Without going back to the chat: the bar closes, or the chat is gone.
    pub fn drop_keyboard(&self) {
        self.wants_keyboard.set(false);
        self.put_away.set(false);
        if self.searching.get() {
            if !self.shown.get() {
                self.stop_typing();
            }
            return;
        }
        if self.keyboard.is_shown() {
            self.keyboard.show(false);
            if self.shown.get() {
                self.tab(Kind::Discord).grab_focus();
                self.render_hints();
                self.apply();
            }
        }
    }

    /// Shows the keyboard that the player closed, if its text field is still
    /// the one in use.
    fn bring_back_keyboard(&self) -> bool {
        let wanted = self.in_chat.get() && self.put_away.get() && self.wants_keyboard.get();
        if wanted {
            self.want_keyboard(true);
        }
        wanted
    }

    /// The chat asks for a keyboard. A player with a real one has it.
    pub fn want_keyboard(&self, on: bool) {
        self.wants_keyboard.set(on);
        self.put_away.set(false);
        let on = on && matches!(self.hand.get(), Hand::Pad(_)) && self.shown.get();
        if self.searching.get() || on == self.keyboard.is_shown() {
            return;
        }
        if !on {
            return self.hide_keyboard();
        }
        (self.acts)(Act::LeaveChat);
        self.show_keyboard();
    }

    fn show_keyboard(&self) {
        self.keyboard.show(true);
        self.apply();
        self.render_hints();
        // The focus is there once the keyboard has a size.
        self.later(|ui| {
            if let Some(first) = nav::focusable(ui.keyboard.root.upcast_ref()).get(10) {
                first.grab_focus();
            }
        });
    }

    /// To the search of Friends. A controller gets the keyboard for it.
    fn search(&self) {
        self.people.start_search();
        self.edit_field();
    }

    fn edit_field(&self) {
        if matches!(self.hand.get(), Hand::Pad(_)) && !self.searching.replace(true) {
            self.people.set_typing(true);
            self.show_keyboard();
        }
        self.render_hints();
    }

    /// From the keyboard on the screen. False if it is for the chat.
    pub fn type_text(&self, text: &str) -> bool {
        if !self.searching.get() {
            return false;
        }
        if text == ENTER {
            self.hide_keyboard();
        } else {
            self.people.type_text(text);
        }
        true
    }

    /// Friends shows something else.
    pub fn turned(&self) {
        self.mark_tabs();
        self.render_hints();
        self.tell_change();
    }

    /// One step back. False if there is nothing to go back from, and the bar
    /// is to close.
    fn back(&self) -> bool {
        if self.moving.get().is_some() {
            self.stop_moving(false);
        } else if self.keyboard.is_shown() {
            self.hide_keyboard();
        } else if self.menu.is_visible() {
            self.menu();
        } else if (self.in_people() && self.people.back())
            || (self.visible().contains(&Kind::Games) && self.games.back())
        {
        } else if !self.session.stop_asking() {
            return false;
        }
        true
    }

    pub fn set_in_chat(&self, on: bool) {
        if self.in_chat.replace(on) == on {
            return;
        }
        if !on {
            // To where the player came from.
            self.tab(Kind::Discord).grab_focus();
        }
        self.render_hints();
    }

    /// This is known only once the pads that are there were looked at, and
    /// another one can be connected later.
    pub fn set_pads(&self, pads: PadSupport) {
        if self.pads.replace(pads) == pads {
            return;
        }
        if pads != PadSupport::Yes {
            self.hand.set(Hand::Keyboard);
        }
        self.render_hints();
        self.render(Kind::Settings);
    }

    pub fn is_in_chat(&self) -> bool {
        self.in_chat.get()
    }

    /// A key. True if it was the bar's own.
    pub fn key(&self, key: gdk::Key, modifiers: gdk::ModifierType) -> bool {
        if self.hand.replace(Hand::Keyboard) != Hand::Keyboard {
            self.render_hints();
        }
        let control = modifiers.contains(gdk::ModifierType::CONTROL_MASK);
        if let Some((kind, _)) = self.moving.get() {
            match (Way::of_key(key), key) {
                (Some(way), _) => self.move_by(kind, way),
                (_, gdk::Key::Return | gdk::Key::KP_Enter | gdk::Key::space) => {
                    self.stop_moving(true);
                }
                (_, gdk::Key::Escape) => self.stop_moving(false),
                _ => {}
            }
            return true;
        }
        match key {
            gdk::Key::Escape => self.back(),
            gdk::Key::Tab | gdk::Key::ISO_Left_Tab if control => {
                let back = modifiers.contains(gdk::ModifierType::SHIFT_MASK);
                self.show_focus();
                self.cycle(if back { -1 } else { 1 });
                true
            }
            gdk::Key::Page_Up | gdk::Key::Page_Down => {
                self.scroll(if key == gdk::Key::Page_Up {
                    Way::Up
                } else {
                    Way::Down
                });
                true
            }
            gdk::Key::m | gdk::Key::M if control => {
                self.start_moving();
                true
            }
            gdk::Key::f | gdk::Key::F if control && self.in_people() => {
                self.search();
                true
            }
            gdk::Key::Menu | gdk::Key::F10
                if (key == gdk::Key::Menu || modifiers.contains(gdk::ModifierType::SHIFT_MASK))
                    && self.in_people() =>
            {
                self.show_focus();
                self.people.open_menu()
            }
            // Move the caret in the focused field.
            gdk::Key::Left | gdk::Key::Right if self.in_text_field() => false,
            _ => match Way::of_key(key) {
                Some(way) => {
                    self.go(way);
                    true
                }
                None => {
                    self.show_focus();
                    false
                }
            },
        }
    }

    /// A button of a pad.
    pub fn press(&self, family: Family, press: Press) {
        if self.hand.replace(Hand::Pad(family)) != Hand::Pad(family) {
            self.render_hints();
        }
        let way = match press {
            Press::Up => Some(Way::Up),
            Press::Down => Some(Way::Down),
            Press::Left => Some(Way::Left),
            Press::Right => Some(Way::Right),
            _ => None,
        };
        if let Some((kind, _)) = self.moving.get() {
            match (way, press) {
                (Some(way), _) => self.move_by(kind, way),
                (_, Press::A | Press::Menu) => self.stop_moving(true),
                (_, Press::B) => self.stop_moving(false),
                _ => {}
            }
            return;
        }
        if self.in_chat.get() {
            self.press_in_chat(press);
            return;
        }
        if self.keyboard.is_shown() {
            match press {
                Press::X => return self.keyboard.send(ERASE),
                Press::Y => return self.keyboard.send(" "),
                Press::Menu => return self.keyboard.send(ENTER),
                _ => {}
            }
        }
        self.show_focus();
        match press {
            Press::A => {
                if self.in_text_field() {
                    self.edit_field();
                } else if let Some(focus) = self.focus().filter(|focus| focus.is_mapped()) {
                    // A button would first show itself pressed for a while.
                    match focus.downcast_ref::<gtk::Button>() {
                        Some(button) => button.emit_clicked(),
                        None => {
                            focus.activate();
                        }
                    }
                }
            }
            Press::B => {
                if self.back() {
                } else if let Some(kind) = self.current() {
                    self.tab(kind).grab_focus();
                } else {
                    (self.acts)(Act::Close("back"));
                }
            }
            Press::X => {
                if let Some(kind) = self.current() {
                    self.pin(kind);
                }
            }
            Press::Y if self.in_people() => self.search(),
            Press::Y => {
                if let Some(kind) = self.current() {
                    self.hide(kind);
                }
            }
            Press::Lb => self.cycle(-1),
            Press::Rb => self.cycle(1),
            Press::Menu if self.in_people() && self.people.has_menu() => {
                self.people.open_menu();
            }
            Press::Menu if self.in_people() && self.people.over_root().is_some() => {
                self.people.close_over();
            }
            Press::Menu => self.start_moving(),
            Press::View => self.menu(),
            Press::PageUp => self.scroll(Way::Up),
            Press::PageDown => self.scroll(Way::Down),
            _ => {
                if let Some(way) = way {
                    self.go(way);
                }
            }
        }
    }

    fn in_text_field(&self) -> bool {
        self.has_people()
            && self
                .focus()
                .is_some_and(|focus| self.people.is_text_field(&focus))
    }

    fn press_in_chat(&self, press: Press) {
        let nav = |key| (self.acts)(Act::Chat(ToChat::Nav { key }));
        match press {
            // The way out, whatever the site does with the rest.
            Press::B => (self.acts)(Act::LeaveChat),
            Press::Lb | Press::Rb => {
                (self.acts)(Act::LeaveChat);
                self.tab(Kind::Discord).grab_focus();
                self.in_chat.set(true);
                self.cycle(if press == Press::Lb { -1 } else { 1 });
                self.in_chat.set(false);
            }
            Press::A => {
                (self.acts)(Act::Chat(ToChat::Click));
                if self.put_away.get() {
                    // If that was in the text field again. The chat says so
                    // within this time if it was not.
                    self.after(Duration::from_millis(600), |ui| {
                        ui.bring_back_keyboard();
                    });
                }
            }
            Press::X => nav("x"),
            Press::Y => {
                if !self.bring_back_keyboard() {
                    nav("y");
                }
            }
            Press::Up | Press::PageUp => nav("up"),
            Press::Down | Press::PageDown => nav("down"),
            Press::Left => nav("left"),
            Press::Right => nav("right"),
            _ => {}
        }
    }

    fn render_hints(&self) {
        while let Some(child) = self.hints.first_child() {
            self.hints.remove(&child);
        }
        let moving = self.moving.get().is_some();
        let movable = !layout::is_compact(self.area.get());
        let region = self.region();
        let in_widget = matches!(region, Some(Region::Widget(_)));
        let pinnable = matches!(region, Some(Region::Widget(kind)) if kind.can_pin());
        let in_people = self.in_people();
        let has_menu = in_people && self.people.has_menu();
        let is_over = in_people && self.people.over_root().is_some();
        let mut hints: Vec<(Vec<&str>, &str)> = Vec::new();
        match self.hand.get() {
            Hand::Pad(family) => {
                let key = |press| family.label(press);
                if moving {
                    hints.push((vec!["D-pad"], "Move"));
                    hints.push((vec![key(Press::A)], "Done"));
                    hints.push((vec![key(Press::B)], "Cancel"));
                } else if self.in_chat.get() {
                    hints.push((vec!["L"], "Pointer"));
                    hints.push((vec![key(Press::A)], "Click"));
                    hints.push((vec![key(Press::Y)], "Keyboard"));
                    hints.push((vec![key(Press::B)], "Leave Discord"));
                } else if self.keyboard.is_shown() {
                    hints.push((vec![key(Press::A)], "Type"));
                    hints.push((vec![key(Press::X)], "Erase"));
                    hints.push((vec![key(Press::Y)], "Space"));
                    hints.push((vec![key(Press::Menu)], "Enter"));
                    hints.push((vec![key(Press::B)], "Hide"));
                } else {
                    hints.push((vec![key(Press::A)], "Select"));
                    let back = if in_widget || self.menu.is_visible() {
                        "Back"
                    } else {
                        "Close"
                    };
                    hints.push((vec![key(Press::B)], if is_over { "Close" } else { back }));
                    if has_menu {
                        hints.push((vec![key(Press::Menu)], "More options"));
                    }
                    if in_people && !is_over {
                        hints.push((vec![key(Press::Y)], "Search"));
                    }
                    hints.push((vec![key(Press::Lb), key(Press::Rb)], "Widgets"));
                    if pinnable {
                        hints.push((vec![key(Press::X)], "Pin"));
                    }
                    if in_widget && movable && !has_menu && !is_over {
                        hints.push((vec![key(Press::Menu)], "Move"));
                    }
                }
            }
            Hand::Keyboard if moving => {
                hints.push((vec!["Arrows"], "Move"));
                hints.push((vec!["Enter"], "Done"));
                hints.push((vec!["Esc"], "Cancel"));
            }
            Hand::Keyboard => {
                let goes_back = in_people && !is_over && self.people.can_go_back();
                hints.push((vec!["Esc"], if goes_back { "Back" } else { "Close" }));
                if has_menu {
                    hints.push((vec!["Shift", "F10"], "More options"));
                }
                if in_people && !is_over {
                    hints.push((vec!["Ctrl", "F"], "Search"));
                }
                hints.push((vec!["Ctrl", "Tab"], "Widgets"));
                if in_widget && movable {
                    hints.push((vec!["Ctrl", "M"], "Move"));
                }
            }
        }
        for (keys, text) in hints {
            let part = gtk::Box::new(gtk::Orientation::Horizontal, 5);
            for key in keys {
                let cap = whole(key, "key");
                cap.set_xalign(0.5);
                cap.set_valign(gtk::Align::Center);
                set_class(&cap, "wide", key.chars().count() > 1);
                part.append(&cap);
            }
            part.append(&whole(text, "hint"));
            self.hints.append(&part);
        }
        if self.pads.get() != PadSupport::Yes && self.hand.get() == Hand::Keyboard {
            let text = match self.pads.get() {
                PadSupport::Refused { wine: true } => {
                    "This controller can't be used in the bar with this game's Proton"
                }
                PadSupport::Refused { wine: false } => {
                    "This controller can't be used in the bar with this game"
                }
                _ => "Controllers need SDL",
            };
            self.hints.append(&whole(text, "quiet"));
        }
        if self.shown.get() {
            self.place_hints();
            self.tell_change();
        }
    }
}

/// Whether Friends has somebody's to show.
fn has_people(state: &State) -> bool {
    let people = state.people.as_ref();
    people.is_some_and(|view| people::is_for(view))
}

/// Something to do once the page has been laid out again.
#[derive(Clone)]
pub struct Later(Rc<dyn Fn(&Ui)>);

impl Later {
    pub fn run(&self, ui: &Ui) {
        (self.0)(ui);
    }
}

impl std::fmt::Debug for Later {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Later")
    }
}

impl PartialEq for Later {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

/// How long a process that started at this many ticks has been running. They
/// are of the machine's clock. `/proc/uptime` can be a container's.
fn running_for(start_ticks: u64) -> Option<Duration> {
    let mut now = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // Safety: it writes the time there and does nothing else.
    if unsafe { libc::clock_gettime(libc::CLOCK_BOOTTIME, &mut now) } != 0 {
        return None;
    }
    let now = Duration::new(now.tv_sec.try_into().ok()?, now.tv_nsec.try_into().ok()?);
    // Safety: a plain question to the C library.
    let second = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    let started = Duration::try_from_secs_f64(start_ticks as f64 / second as f64).ok()?;
    now.checked_sub(started)
}

/// The first battery that powers the system, in percent, and whether it
/// charges.
fn battery(supplies: &std::path::Path) -> Option<(u8, bool)> {
    let mut entries: Vec<_> = std::fs::read_dir(supplies)
        .ok()?
        .filter_map(|entry| Some(entry.ok()?.path()))
        .collect();
    entries.sort();
    entries.into_iter().find_map(|dir| {
        let read = |name: &str| {
            let text = std::fs::read_to_string(dir.join(name)).ok()?;
            Some(text.trim().to_string())
        };
        // A pad's or a mouse's has the scope Device.
        if read("type")? != "Battery" || read("scope").is_some_and(|scope| scope == "Device") {
            return None;
        }
        let percent = read("capacity")?.parse::<u8>().ok()?.min(100);
        Some((percent, read("status")? == "Charging"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_battery_is_the_systems_and_not_the_pads() {
        let root = std::env::temp_dir().join(format!("overlay-power-{}", std::process::id()));
        let supply = |name: &str, files: &[(&str, &str)]| {
            std::fs::create_dir_all(root.join(name)).unwrap();
            for (file, text) in files {
                std::fs::write(root.join(name).join(file), format!("{text}\n")).unwrap();
            }
        };
        supply("AC", &[("type", "Mains")]);
        supply(
            "a-pad",
            &[
                ("type", "Battery"),
                ("scope", "Device"),
                ("capacity", "20"),
                ("status", "Discharging"),
            ],
        );
        assert_eq!(battery(&root), None);
        supply(
            "BAT0",
            &[
                ("type", "Battery"),
                ("capacity", "81"),
                ("status", "Charging"),
            ],
        );
        assert_eq!(battery(&root), Some((81, true)));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn play_time_counts_from_the_start_of_the_process() {
        let own = ferestre_core::bar::start_time(std::path::Path::new("/proc"), std::process::id());
        assert!(running_for(own.unwrap()).unwrap() < Duration::from_secs(600));
        assert_eq!(running_for(u64::MAX), None);
    }
}
