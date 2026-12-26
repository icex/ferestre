//! What stands beside the list: an open chat, somebody's card and the friend
//! requests.
use super::list::{icon_button, Ask, List, Wish};
use super::rows::{self, Go, Open};
use super::*;
use ferestre_core::bar::social::people::{Card, Delivery, Message, Outgoing, RecentGame};

fn text(classes: &[&str]) -> gtk::Label {
    gtk::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .css_classes(classes.to_vec())
        .visible(false)
        .build()
}

fn say(label: &gtk::Label, text: &str) {
    label.set_label(text);
    label.set_visible(!text.is_empty());
}

fn empty(parent: &gtk::Box) {
    while let Some(child) = parent.first_child() {
        parent.remove(&child);
    }
}

fn back_button(ask: &Ask) -> gtk::Button {
    let back = icon_button("go-previous-symbolic", "Back to the list");
    let ask = ask.clone();
    back.connect_clicked(move |_| ask(Wish::Back));
    back
}

/// A button with the words of an item.
fn item_button(item: &Item, ask: &Ask) -> gtk::Button {
    let button = gtk::Button::builder().label(item.label).build();
    if rows::is_grave(item.act) {
        button.add_css_class("friend-grave");
    }
    let (item, ask) = (item.clone(), ask.clone());
    button.connect_clicked(move |_| ask(Wish::Go(Go::Do(item.clone()))));
    button
}

/// Moves a page that has nothing to focus where it is read. False at its end.
fn turn(scroll: &gtk::ScrolledWindow, down: bool) -> bool {
    let adjustment = scroll.vadjustment();
    let end = adjustment.upper() - adjustment.page_size();
    let value = adjustment.value();
    if if down {
        value >= end - 1.0
    } else {
        value <= 1.0
    } {
        return false;
    }
    let step = adjustment.page_size() * 0.6;
    adjustment.set_value(value + if down { step } else { -step });
    true
}

pub(super) struct ChatPage {
    pub root: gtk::Box,
    pub scroll: gtk::ScrolledWindow,
    pub back: gtk::Button,
    face: Rc<Portrait>,
    name: gtk::Label,
    aside: gtk::Label,
    line: gtk::Label,
    profile: gtk::Button,
    more: gtk::Button,
    old: gtk::Label,
    older: gtk::Spinner,
    messages: gtk::Box,
    drawn: RefCell<Vec<Bubble>>,
    /// Below them, what the Player wrote and the chat does not have yet.
    outbox: gtk::Box,
    outgoing: RefCell<Vec<Own>>,
    ask: Ask,
    blank: Rc<BlankView>,
    pub composer: Rc<ferestre_composer::Composer>,
    why: gtk::Label,

    of: RefCell<Option<PersonId>>,
    /// Stays at the newest message, until somebody scrolls up.
    at_end: Cell<bool>,
}

struct Bubble {
    message: Message,
    time: Option<String>,
    root: gtk::Box,
}

/// One of [`View::outbox`].
struct Own {
    key: u64,
    note: String,
    root: gtk::Box,
    /// If it is stuck, the first of its buttons.
    again: Option<gtk::Button>,
}

impl ChatPage {
    pub fn new(ask: &Ask) -> Rc<ChatPage> {
        let names = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let one_line = |classes: &[&str]| {
            let label = text(classes);
            label.set_wrap(false);
            label.set_ellipsize(gtk::pango::EllipsizeMode::End);
            label
        };
        let name = one_line(&["friend-title"]);
        name.set_accessible_role(gtk::AccessibleRole::Heading);
        let aside = one_line(&["friend-aside", "dim-label"]);
        aside.set_hexpand(true);
        names.append(&name);
        names.append(&aside);
        let line = one_line(&["friend-line", "dim-label"]);
        let about = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .hexpand(true)
            .valign(gtk::Align::Center)
            .build();
        about.append(&names);
        about.append(&line);
        let messages = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .valign(gtk::Align::End)
            .vexpand(true)
            .css_classes(["friend-messages"])
            .build();
        let older = gtk::Spinner::builder()
            .halign(gtk::Align::Center)
            .margin_top(8)
            .visible(false)
            .build();
        let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
        body.append(&older);
        body.append(&messages);
        let outbox = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .css_classes(["friend-messages", "outgoing"])
            .visible(false)
            .build();
        body.append(&outbox);
        let page = Rc::new(ChatPage {
            root: gtk::Box::new(gtk::Orientation::Vertical, 0),
            scroll: gtk::ScrolledWindow::builder()
                .hscrollbar_policy(gtk::PolicyType::Never)
                .vexpand(true)
                .child(&adw::Clamp::builder().maximum_size(860).child(&body).build())
                .build(),
            back: back_button(ask),
            face: Portrait::new(40),
            name,
            aside,
            line,
            profile: gtk::Button::builder()
                .label("View profile")
                .valign(gtk::Align::Center)
                .css_classes(["flat"])
                .build(),
            more: icon_button("view-more-symbolic", "More options"),
            old: text(&["friend-old"]),
            older,
            messages,
            drawn: RefCell::default(),
            outbox,
            outgoing: RefCell::default(),
            ask: ask.clone(),
            blank: BlankView::new(ask),
            composer: {
                let ask = ask.clone();
                let composer = ferestre_composer::Composer::new();
                composer.send.connect_clicked(move |_| ask(Wish::SendText));
                composer.send.add_css_class("suggested-action");
                composer
            },
            why: text(&["caption", "dim-label"]),
            of: RefCell::default(),
            at_end: Cell::new(true),
        });
        let head = gtk::Box::builder()
            .spacing(12)
            .css_classes(["friend-head"])
            .build();
        head.append(&page.back);
        head.append(&page.face.root);
        head.append(&about);
        head.append(&page.profile);
        head.append(&page.more);
        page.why.set_justify(gtk::Justification::Center);
        page.why.set_xalign(0.5);
        let foot = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .css_classes(["friend-foot"])
            .build();
        foot.append(&page.composer.root);
        foot.append(&page.why);
        page.root.append(&head);
        page.root.append(&page.old);
        page.root.append(&page.scroll);
        page.root.append(&page.blank.root);
        page.root.append(&foot);

        let (weak, asked) = (Rc::downgrade(&page), ask.clone());
        page.profile.connect_clicked(move |_| {
            let of = weak.upgrade().and_then(|page| page.of.borrow().clone());
            if let Some(id) = of {
                asked(Wish::Go(Go::Open(Open::Card(id))));
            }
        });
        let (weak, asked) = (Rc::downgrade(&page), ask.clone());
        page.more.connect_clicked(move |more| {
            let of = weak.upgrade().and_then(|page| page.of.borrow().clone());
            if let Some(id) = of {
                asked(Wish::Menu(id, more.clone().upcast()));
            }
        });
        let adjustment = page.scroll.vadjustment();
        let weak = Rc::downgrade(&page);
        adjustment.connect_changed(move |adjustment| {
            let Some(page) = weak.upgrade() else { return };
            let end = adjustment.upper() - adjustment.page_size();
            if !page.at_end.get() || adjustment.value() >= end {
                return;
            }
            adjustment.set_value(end);
            // The view has its place already when it says this.
            glib::idle_add_local_full(glib::Priority::HIGH_IDLE, move || {
                page.scroll.queue_allocate();
                if let Some(view) = page.scroll.child() {
                    view.queue_allocate();
                }
                glib::ControlFlow::Break
            });
        });
        let (weak, asked) = (Rc::downgrade(&page), ask.clone());
        adjustment.connect_value_changed(move |adjustment| {
            let Some(page) = weak.upgrade() else { return };
            let end = adjustment.upper() - adjustment.page_size();
            page.at_end.set(adjustment.value() >= end - 4.0);
            asked(Wish::Scrolled);
        });
        page
    }

    pub fn person(&self) -> Option<PersonId> {
        self.of.borrow().clone()
    }

    pub fn more(&self) -> gtk::Widget {
        self.more.clone().upcast()
    }

    /// Whether the newest message is on the screen.
    pub fn is_at_end(&self) -> bool {
        self.at_end.get() && !self.drawn.borrow().is_empty() && self.scroll.is_mapped()
    }

    /// Whether the older messages are nearly in view.
    pub fn is_at_start(&self) -> bool {
        let adjustment = self.scroll.vadjustment();
        self.scroll.is_mapped()
            && adjustment.page_size() > 1.0
            && adjustment.value() < adjustment.page_size() * 0.5
    }

    /// For another Player: nothing of what was written stays.
    pub fn forget(&self) {
        self.of.replace(None);
        self.composer.reset();
        self.clear();
    }

    fn clear(&self) {
        self.drawn.borrow_mut().clear();
        empty(&self.messages);
        self.outgoing.borrow_mut().clear();
        empty(&self.outbox);
    }

    pub fn draw(&self, view: &View, id: &PersonId, player: &str, art: &Rc<Art>) {
        if self.of.borrow().as_ref() != Some(id) {
            self.of.replace(Some(id.clone()));
            self.at_end.set(true);
            self.clear();
        }
        let person = view.person(id);
        self.face
            .set(view.name(id), person.map_or(Badge::None, Person::badge));
        art.want(
            &self.face.picture,
            person.and_then(|person| person.picture.as_deref()),
            FACE_PX,
        );
        say(&self.name, view.name(id));
        say(&self.aside, &person.map(rows::aside).unwrap_or_default());
        let line = person.filter(|person| person.friend == Some(true));
        say(&self.line, line.map_or("", Person::line));
        self.composer.draw(view, id);
        say(
            &self.why,
            if !view.messaging {
                "Update the Xbox client to send messages."
            } else if view.can_write(id) {
                ""
            } else {
                "Messaging is unavailable for this person."
            },
        );

        let now = glib::DateTime::now_local().ok();
        let chat = view.chat.as_ref().filter(|chat| chat.person == *id);
        let blank = match chat {
            Some(chat) => rows::blank(&chat.messages, Part::Chat, player),
            None => Some(None),
        };
        let has_own = chat.is_some() && !view.outbox.is_empty();
        let is_well = |chat: &Chat| matches!(chat.messages.status, Status::Ready | Status::Loading);
        let blank = blank.filter(|_| !(has_own && chat.is_some_and(is_well)));
        self.blank.set(blank.as_ref().map(Option::as_ref));
        self.scroll.set_visible(blank.is_none() || has_own);
        let old = chat
            .zip(now.as_ref())
            .and_then(|(chat, now)| rows::old_news(&chat.messages, now));
        say(&self.old, old.as_deref().unwrap_or_default());
        let Some(chat) = chat else { return };
        self.older.set_visible(chat.loading_older);
        self.older.set_spinning(chat.loading_older);
        if let Some(now) = now {
            let is_new = self.draw_outbox(&view.outbox);
            self.draw_messages(view, &chat.messages.items, &now, is_new);
        }
    }

    /// Whether anything changed.
    fn draw_outbox(&self, outbox: &[Outgoing]) -> bool {
        let is_same = |old: &Own, own: &Outgoing| old.key == own.key() && old.note == own.note();
        let mut old = self.outgoing.take();
        if old.len() == outbox.len() && old.iter().zip(outbox).all(|(old, own)| is_same(old, own)) {
            self.outgoing.replace(old);
            return false;
        }
        // Whoever writes sees it, wherever they were reading.
        let last = old.iter().map(|own| own.key).max().unwrap_or(0);
        if outbox.iter().any(|own| own.key() > last) {
            self.at_end.set(true);
        }
        let mut drawn: Vec<Own> = Vec::with_capacity(outbox.len());
        for own in outbox {
            let known = old.iter().position(|old| is_same(old, own));
            let own = known.map(|at| old.remove(at)).unwrap_or_else(|| {
                let (root, again) = outgoing(own, &self.ask);
                self.outbox.append(&root);
                Own {
                    key: own.key(),
                    note: own.note(),
                    root,
                    again,
                }
            });
            let after = drawn.last().map(|own| &own.root);
            self.outbox.reorder_child_after(&own.root, after);
            drawn.push(own);
        }
        // Its buttons had the focus, which would go to the list.
        let focus = self.root.root().and_then(|window| window.focus());
        if focus.is_some_and(|focus| old.iter().any(|gone| focus.is_ancestor(&gone.root))) {
            self.composer.entry.grab_focus_without_selecting();
        }
        for gone in old {
            self.outbox.remove(&gone.root);
        }
        self.outbox.set_visible(!drawn.is_empty());
        self.outgoing.replace(drawn);
        true
    }

    fn draw_messages(
        &self,
        view: &View,
        messages: &[Message],
        now: &glib::DateTime,
        has_new_below: bool,
    ) {
        let times = rows::time_lines(messages, now);
        let is_same = {
            let drawn = self.drawn.borrow();
            let new = messages.iter().zip(&times);
            drawn.len() == messages.len()
                && drawn
                    .iter()
                    .zip(new)
                    .all(|(old, (message, time))| old.message == *message && old.time == *time)
        };
        if is_same && !has_new_below {
            return;
        }
        let mut old = self.drawn.take();
        // Older ones come in above, and what is read stays where it is.
        let adjustment = self.scroll.vadjustment();
        let first = old.first().and_then(|bubble| bubble.message.id.clone());
        let at = messages.iter().position(|message| message.id == first);
        let is_older = first.is_some() && at.is_some_and(|at| at > 0);
        let below = adjustment.upper() - adjustment.value();
        let mut after: Option<gtk::Box> = None;
        let mut drawn = Vec::with_capacity(messages.len());
        for (message, time) in messages.iter().zip(times) {
            let known = old
                .iter()
                .position(|old| old.message == *message && old.time == time)
                .map(|at| old.remove(at));
            let bubble = known.unwrap_or_else(|| {
                let root = bubble(view, message, time.as_deref());
                self.messages.append(&root);
                Bubble {
                    message: message.clone(),
                    time,
                    root,
                }
            });
            self.messages
                .reorder_child_after(&bubble.root, after.as_ref());
            after = Some(bubble.root.clone());
            drawn.push(bubble);
        }
        for gone in old {
            self.messages.remove(&gone.root);
        }
        self.drawn.replace(drawn);
        // Before the next layout, so that nothing jumps.
        let width = self.messages.width();
        let Some(body) = self.messages.parent().filter(|_| width > 0) else {
            return;
        };
        let height = body.measure(gtk::Orientation::Vertical, width).1;
        let upper = f64::from(height).max(adjustment.page_size());
        if self.at_end.get() {
            adjustment.set_upper(upper);
            adjustment.set_value(upper - adjustment.page_size());
        } else if is_older {
            adjustment.set_upper(upper);
            adjustment.set_value(upper - below);
        }
    }

    pub fn focus(&self) -> bool {
        self.composer.entry.grab_focus_without_selecting() || self.profile.grab_focus()
    }

    /// Up and Down in the composer read them first. Up from there goes to a
    /// message that is stuck, which has buttons, and on from the first of those.
    pub fn turn(&self, focus: &gtk::Widget, down: bool) -> bool {
        let buttons = self.outgoing.borrow();
        let mut buttons = buttons.iter().filter_map(|own| own.again.clone());
        if focus.is_ancestor(&self.outbox) {
            let first = buttons.next().and_then(|first| first.parent());
            let is_first = first.is_some_and(|row| focus.is_ancestor(&row));
            return !down && is_first && turn(&self.scroll, false);
        }
        if let Some(last) = buttons.next_back().filter(|_| !down && self.at_end.get()) {
            return focus.is_ancestor(&self.composer.root) && last.grab_focus();
        }
        focus.is_ancestor(&self.composer.root)
            && self.scroll.is_visible()
            && turn(&self.scroll, down)
    }
}

fn bubble(view: &View, message: &Message, time: Option<&str>) -> gtk::Box {
    let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
    if let Some(time) = time {
        root.add_css_class("friend-group");
        root.append(
            &gtk::Label::builder()
                .label(time)
                .css_classes(["friend-time", "dim-label"])
                .build(),
        );
    }
    let words = message.words();
    let bubble = gtk::Label::builder()
        .label(&words)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .xalign(0.0)
        .max_width_chars(52)
        .halign(if message.mine {
            gtk::Align::End
        } else {
            gtk::Align::Start
        })
        .css_classes(["friend-bubble"])
        .build();
    if message.mine {
        bubble.add_css_class("mine");
    }
    if message.deleted || message.parts.iter().any(|part| part.hidden) {
        bubble.add_css_class("gone");
    }
    let from = match &message.sender {
        _ if message.mine => "You",
        Some(sender) => view.name(sender),
        None => "Unknown name",
    };
    bubble.update_property(&[gtk::accessible::Property::Label(&format!(
        "{from}: {words}"
    ))]);
    root.append(&bubble);
    root
}

/// One that is on its way or stuck. The second one is its first button.
fn outgoing(own: &Outgoing, ask: &Ask) -> (gtk::Box, Option<gtk::Button>) {
    let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let bubble = gtk::Label::builder()
        .label(own.text())
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .xalign(0.0)
        .max_width_chars(52)
        .halign(gtk::Align::End)
        .css_classes(["friend-bubble", "mine"])
        .build();
    bubble.update_property(&[gtk::accessible::Property::Label(&format!(
        "You: {}",
        own.text()
    ))]);
    if *own.delivery() == Delivery::Sent {
        root.append(&bubble);
        return (root, None);
    }
    bubble.add_css_class("sending");
    let note = gtk::Label::builder()
        .label(own.note())
        .halign(gtk::Align::End)
        .css_classes(["friend-sent"]);
    if !own.is_stuck() {
        // Beside it, so that it takes no room of its own.
        let line = gtk::Box::builder()
            .spacing(8)
            .halign(gtk::Align::End)
            .build();
        line.append(&note.valign(gtk::Align::Center).build());
        line.append(&bubble);
        root.append(&line);
        return (root, None);
    }
    root.append(&bubble);
    let note = note
        .wrap(true)
        .xalign(1.0)
        .justify(gtk::Justification::Right)
        .accessible_role(gtk::AccessibleRole::Alert)
        .build();
    note.add_css_class("stuck");
    root.append(&note);
    let buttons = gtk::Box::builder()
        .spacing(6)
        .halign(gtk::Align::End)
        .margin_top(4)
        .css_classes(["friend-stuck"])
        .build();
    let button = |label: &str, wish: fn(u64) -> Wish| {
        let button = gtk::Button::with_label(label);
        let (key, ask) = (own.key(), ask.clone());
        button.connect_clicked(move |_| ask(wish(key)));
        buttons.append(&button);
        button
    };
    let again = button("Send again", Wish::SendAgain);
    button("Take back", Wish::TakeBack);
    root.append(&buttons);
    (root, Some(again))
}

pub(super) struct CardPage {
    pub root: gtk::Box,
    pub scroll: gtk::ScrolledWindow,
    pub back: gtk::Button,
    face: Rc<Portrait>,
    name: gtk::Label,
    aside: gtk::Label,
    line: gtk::Label,
    party: gtk::Label,
    numbers: gtk::Label,
    bio: gtk::Label,
    place: gtk::Label,
    busy: gtk::Spinner,
    buttons: gtk::Box,
    items: RefCell<(Vec<Item>, bool)>,
    trouble: Rc<BlankView>,
    games: gtk::Box,
    drawn: RefCell<Option<(Vec<RecentGame>, String)>>,
    of: RefCell<Option<PersonId>>,
    ask: Ask,
}

impl CardPage {
    pub fn new(ask: &Ask) -> Rc<CardPage> {
        let name = text(&["friend-card-name"]);
        name.set_accessible_role(gtk::AccessibleRole::Heading);
        let page = Rc::new(CardPage {
            root: gtk::Box::new(gtk::Orientation::Vertical, 0),
            scroll: gtk::ScrolledWindow::builder()
                .hscrollbar_policy(gtk::PolicyType::Never)
                .vexpand(true)
                .build(),
            back: back_button(ask),
            face: Portrait::new(96),
            name,
            aside: text(&["dim-label"]),
            line: text(&[]),
            party: text(&["friend-party"]),
            numbers: text(&["dim-label"]),
            bio: text(&[]),
            place: text(&["dim-label"]),
            busy: gtk::Spinner::builder().valign(gtk::Align::Start).build(),
            buttons: gtk::Box::new(gtk::Orientation::Vertical, 8),
            items: RefCell::default(),
            trouble: BlankView::new(ask),
            games: gtk::Box::new(gtk::Orientation::Vertical, 6),
            drawn: RefCell::default(),
            of: RefCell::default(),
            ask: ask.clone(),
        });
        let who = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(2)
            .hexpand(true)
            .valign(gtk::Align::Center)
            .build();
        for label in [&page.name, &page.aside, &page.line, &page.party] {
            who.append(label);
        }
        let top = gtk::Box::new(gtk::Orientation::Horizontal, 18);
        top.append(&page.face.root);
        top.append(&who);
        top.append(&page.busy);
        let body = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(16)
            .css_classes(["friend-card"])
            .build();
        body.append(&top);
        body.append(&page.numbers);
        body.append(&page.bio);
        body.append(&page.place);
        body.append(&page.buttons);
        body.append(&page.trouble.root);
        body.append(&page.games);
        page.scroll.set_child(Some(
            &adw::Clamp::builder().maximum_size(720).child(&body).build(),
        ));
        let head = gtk::Box::builder()
            .spacing(12)
            .css_classes(["friend-head", "bare"])
            .build();
        head.append(&page.back);
        page.back
            .bind_property("visible", &head, "visible")
            .sync_create()
            .build();
        page.root.append(&head);
        page.root.append(&page.scroll);
        page
    }

    pub fn draw(&self, view: &View, id: &PersonId, narrow: bool, art: &Rc<Art>) {
        let is_another = self.of.replace(Some(id.clone())).as_ref() != Some(id);
        if is_another {
            self.scroll.vadjustment().set_value(0.0);
        }
        let person = view.person(id);
        self.face
            .set(view.name(id), person.map_or(Badge::None, Person::badge));
        art.want(
            &self.face.picture,
            person.and_then(|person| person.picture.as_deref()),
            FACE_PX,
        );
        say(&self.name, view.name(id));
        // The whole gamertag, also of a friend: this page is about who it is.
        let whole = [
            person.and_then(Person::suffix),
            person.and_then(|person| person.real_name.as_deref()),
        ];
        let whole: Vec<&str> = whole.into_iter().flatten().collect();
        say(&self.aside, &whole.join("  "));
        say(
            &self.line,
            person.map_or("", |person| rows::standing(view, person)),
        );
        let party = person.filter(|person| person.in_party == Some(true));
        say(
            &self.party,
            &party.map_or(String::new(), |person| {
                let count = person.party.as_ref().and_then(|party| party.count);
                let what = if person.has_open_party() {
                    "In a party you can join"
                } else {
                    "In a party"
                };
                match count {
                    Some(count) => format!("{what} · {count} in it"),
                    None => what.into(),
                }
            }),
        );

        let card = view.card.as_ref().filter(|card| card.person == *id);
        let about = card.map(|card| card.about.clone()).unwrap_or_default();
        let number =
            |n: Option<u64>, what: &str| n.map(|n| format!("{} {what}", details_ui::thousands(n)));
        let numbers = [
            number(person.and_then(|person| person.gamerscore), "gamerscore"),
            number(about.friends, "friends"),
            number(about.followers, "followers"),
            number(about.following, "following"),
        ];
        let numbers: Vec<String> = numbers.into_iter().flatten().collect();
        say(&self.numbers, &numbers.join("  ·  "));
        say(&self.bio, about.bio.as_deref().unwrap_or_default());
        say(&self.place, about.location.as_deref().unwrap_or_default());

        let is_busy = view.busy.contains(id);
        self.busy.set_visible(is_busy);
        self.busy.set_spinning(is_busy);
        // As in a row: buttons stay while one of them is at work, but never
        // those of somebody else.
        if is_another || !is_busy || self.items.borrow().0.is_empty() {
            let items: Vec<Item> = view.card_menu(id).into_iter().flatten().collect();
            self.draw_buttons(items, narrow);
        }
        let failure = card.and_then(|card| card.failure.map(|failure| (failure, card.status)));
        let trouble = failure.map(|(failure, status)| rows::trouble(failure, status, ""));
        let is_loading = card.is_none_or(|card| card.status == Status::Loading);
        self.trouble.set(match &trouble {
            Some(trouble) => Some(Some(trouble)),
            None if is_loading => Some(None),
            None => None,
        });
        self.draw_games(card, art);
    }

    fn draw_buttons(&self, items: Vec<Item>, narrow: bool) {
        if *self.items.borrow() == (items.clone(), narrow) {
            return;
        }
        let buttons = self.all_buttons();
        let on = buttons.iter().position(|button| button.has_focus());
        let had = on.and_then(|at| buttons[at].label());
        if on.is_some() {
            // Away from what goes, without a jump to the top of the window.
            self.scroll.set_focusable(true);
            self.scroll.grab_focus();
        }
        empty(&self.buttons);
        for pair in items.chunks(if narrow { 1 } else { 2 }) {
            let line = gtk::Box::builder().spacing(8).homogeneous(true).build();
            for item in pair {
                let button = item_button(item, &self.ask);
                button.set_hexpand(true);
                line.append(&button);
            }
            self.buttons.append(&line);
        }
        self.items.replace((items, narrow));
        if on.is_some() {
            let buttons = self.all_buttons();
            let same = buttons.iter().find(|button| button.label() == had);
            if !same.is_some_and(WidgetExt::grab_focus) {
                self.focus();
            }
            self.scroll.set_focusable(false);
        }
    }

    fn all_buttons(&self) -> Vec<gtk::Button> {
        let mut found = Vec::new();
        let mut line = self.buttons.first_child();
        while let Some(row) = line {
            let mut button = row.first_child();
            while let Some(widget) = button {
                button = widget.next_sibling();
                found.extend(widget.downcast::<gtk::Button>());
            }
            line = row.next_sibling();
        }
        found
    }

    fn draw_games(&self, card: Option<&Card>, art: &Rc<Art>) {
        let ready = card.filter(|card| card.status == Status::Ready);
        let games = ready.map_or(&[][..], |card| &card.recent_games);
        let none = match ready {
            Some(card) if games.is_empty() => match card.games_failure {
                Some(Failure::Forbidden) => "This person does not share their games.".into(),
                Some(failure) => format!("{}.", failure.message().trim_end_matches('.')),
                None => "No games yet.".into(),
            },
            _ => String::new(),
        };
        let new = Some((games.to_vec(), none.clone()));
        if *self.drawn.borrow() == new {
            return;
        }
        self.drawn.replace(new);
        empty(&self.games);
        if ready.is_none() {
            return;
        }
        let heading = text(&["friend-heading"]);
        heading.set_accessible_role(gtk::AccessibleRole::Heading);
        say(&heading, "Recent games");
        self.games.append(&heading);
        let nothing = text(&["dim-label"]);
        say(&nothing, &none);
        self.games.append(&nothing);
        let now = glib::DateTime::now_local().ok();
        for game in games {
            self.games.append(&game_row(game, now.as_ref(), art));
        }
    }

    /// Onto the first button that changes nothing: whoever comes here with one
    /// press too many must not answer a request with it.
    pub fn focus(&self) -> bool {
        let buttons = self.all_buttons();
        let items = self.items.borrow();
        let mut all = buttons.iter().zip(&items.0);
        let calm = all.find(|(_, item)| !item.is_change());
        calm.is_some_and(|(button, _)| button.grab_focus()) || self.back.grab_focus()
    }

    /// Below the buttons is only something to read.
    pub fn turn(&self, focus: &gtk::Widget, down: bool) -> bool {
        if !focus.is_ancestor(&self.buttons) {
            return false;
        }
        let is_last = self
            .buttons
            .last_child()
            .is_some_and(|line| focus.is_ancestor(&line));
        let is_away = focus
            .compute_bounds(&self.scroll)
            .is_some_and(|bounds| bounds.y() < 0.0);
        if down {
            is_last && turn(&self.scroll, true)
        } else {
            is_away && turn(&self.scroll, false)
        }
    }
}

fn game_row(game: &RecentGame, now: Option<&glib::DateTime>, art: &Rc<Art>) -> gtk::Box {
    let image = gtk::Image::builder()
        .icon_name("applications-games-symbolic")
        .pixel_size(48)
        .css_classes(["sidebar-icon"])
        .build();
    let picture = Picture::new(Target::Image(image.clone()));
    art.want(&picture, game.picture.as_deref(), ICON_PX);
    let words = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .valign(gtk::Align::Center)
        .build();
    let name = text(&["friend-name"]);
    say(&name, game.name.as_deref().unwrap_or("Unknown game"));
    let progress = game.achievements.clone().unwrap_or_default();
    let achievements = match (progress.unlocked, progress.total) {
        (Some(unlocked), Some(total)) if total > 0 => {
            Some(format!("{unlocked} of {total} achievements"))
        }
        (Some(1), _) => Some("1 achievement".into()),
        (Some(unlocked), _) => Some(format!("{unlocked} achievements")),
        _ => None,
    };
    let score = match (progress.gamerscore, progress.possible_gamerscore) {
        (Some(has), Some(of)) if of > 0 => Some(format!(
            "{} of {} G",
            details_ui::thousands(has),
            details_ui::thousands(of)
        )),
        _ => None,
    };
    let last = game.last_played.as_deref().zip(now);
    let last = last.and_then(|(at, now)| rows::when(at, now));
    let said = [
        last.map(|last| format!("Played {last}")),
        achievements,
        score,
    ];
    let said: Vec<String> = said.into_iter().flatten().collect();
    let line = text(&["friend-line", "dim-label"]);
    say(&line, &said.join("  ·  "));
    words.append(&name);
    words.append(&line);
    let row = gtk::Box::builder()
        .spacing(12)
        .css_classes(["friend-game"])
        .build();
    row.append(&image);
    row.append(&words);
    // Alive for as long as its row is.
    row.connect_destroy(move |_| {
        let _ = &picture;
    });
    row
}

pub(super) struct RequestsPage {
    pub root: gtk::Box,
    pub back: gtk::Button,
    pub list: Rc<List>,
    old: gtk::Label,
    blank: Rc<BlankView>,
}

impl RequestsPage {
    pub fn new(art: &Rc<Art>, ask: &Ask) -> RequestsPage {
        let page = RequestsPage {
            root: gtk::Box::new(gtk::Orientation::Vertical, 0),
            back: back_button(ask),
            list: List::new(art, ask),
            old: text(&["friend-old"]),
            blank: BlankView::new(ask),
        };
        let title = text(&["friend-title"]);
        title.set_accessible_role(gtk::AccessibleRole::Heading);
        title.set_wrap(false);
        say(&title, "Friend requests");
        let head = gtk::Box::builder()
            .spacing(12)
            .css_classes(["friend-head"])
            .build();
        head.append(&page.back);
        head.append(&title);
        page.root.append(&head);
        page.root.append(&page.old);
        page.root.append(&page.list.scroll);
        page.root.append(&page.blank.root);
        page
    }

    pub fn draw(&self, view: &View, player: &str) {
        let now = glib::DateTime::now_local().ok();
        let old = now.and_then(|now| rows::old_news(&view.requests, &now));
        say(&self.old, old.as_deref().unwrap_or_default());
        self.list.show(rows::requests(view));
        let blank = rows::blank(&view.requests, Part::Requests, player);
        self.blank.set(blank.as_ref().map(Option::as_ref));
        self.list.scroll.set_visible(blank.is_none());
    }
}
