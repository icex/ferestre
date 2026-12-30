//! The Friends page: friends, friend requests, chats and parties of the Player,
//! from [`ferestre_core::bar::social::people`], which the in-game bar shows too.
//!
//! The page is made once and kept beside the other content, which `render`
//! empties: rows, focus, scrolling and an open chat outlast a redraw. In a wide
//! window the list is at the left and a chat, a card or the friend requests at
//! the right; in a narrow one and on a handheld there is one of them at a time.
//!
//! Nothing is read before the page was opened, and only while it is shown and
//! the window is in use. Everything belongs to one Player: [`Page::set_player`]
//! drops all of it at once.
mod detail;
mod list;
mod rows;

use super::*;
use detail::{CardPage, ChatPage, RequestsPage};
use ferestre_core::bar::social::people::{
    Act, Badge, Chat, Command, Config, Id, Item, News, Notice, Part, People, Person, PersonId,
    Query, Support, View,
};
use ferestre_core::bar::social::{Failure, Status, FACE_PX, ICON_PX};
use futures_util::StreamExt;
use list::{Ask, List, Wish};
use rows::{Blank, Fix, Go, Open};
use std::cell::OnceCell;
use std::rc::Weak;

/// The class of a row's menu button, which the arrows go past.
pub(super) const MORE: &str = "friend-more";

/// Whose friends these are.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Whose {
    /// The client is being asked who its account is.
    Asking,
    /// The file with the chosen accounts cannot be read.
    Unreadable,
    Nobody,
    Player(String),
}

/// Somebody signs out. Until this is dropped the page does not go back to them:
/// the client still answers for them, and that would be read and kept again.
/// The account is still chosen all that time, and stays so.
pub(super) struct Leaving {
    page: Rc<Page>,
}

impl Drop for Leaving {
    fn drop(&mut self) {
        self.page.leaving.replace(None);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tab {
    Friends,
    Chats,
}

/// The part of the page a widget is in, for the arrows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Pane {
    List,
    Detail,
}

pub(super) struct Page {
    pub root: gtk::Box,
    ui: OnceCell<Ui>,
    people: RefCell<Option<Rc<People>>>,
    view: RefCell<Arc<View>>,
    whose: RefCell<Whose>,
    /// Who signs out right now, if somebody does: see [`Leaving`]. `None` in it
    /// is an account the window cannot name, and then nobody is shown.
    leaving: RefCell<Option<Option<String>>>,
    /// The Player's name, before the view has it.
    label: RefCell<Option<String>>,
    /// Counts the questions about the client's own account.
    asked: Cell<u64>,
    tab: Cell<Tab>,
    /// The pages beside the list, the one that is seen last.
    open: RefCell<Vec<Open>>,
    /// What the worker was told is open and on the screen.
    chat_told: RefCell<Option<PersonId>>,
    card_told: RefCell<Option<PersonId>>,
    parts_told: RefCell<Vec<Part>>,
    read_told: RefCell<Option<Id>>,
    names_told: RefCell<Vec<PersonId>>,
    /// What Xbox was last searched for, while the text is still that one.
    search_told: RefCell<Option<Query>>,
    /// Older messages were asked for since the last view, and by itself when
    /// there were this many.
    older_told: Cell<bool>,
    older_at: Cell<usize>,
    narrow: Cell<bool>,
    menu: RefCell<Option<Menu>>,
    question: RefCell<Option<adw::AlertDialog>>,
    /// The notifications with this Player's friends in them.
    said: RefCell<Vec<String>>,
    focus: RefCell<glib::WeakRef<gtk::Widget>>,
    /// The focus waits for the first friends.
    waits: Cell<bool>,
    art: Rc<Art>,

    all: adw::BreakpointBin,
    whole: Rc<BlankView>,
    list_side: adw::Clamp,
    detail_side: gtk::Box,
    line: gtk::Separator,
    face: Rc<Portrait>,
    name: gtk::Label,
    search: gtk::SearchEntry,
    tabs: [gtk::Button; 2],
    unread: gtk::Label,
    old: gtk::Label,
    list: Rc<List>,
    blank: Rc<BlankView>,
    chat: Rc<ChatPage>,
    card: Rc<CardPage>,
    requests: RequestsPage,
    nothing: Rc<BlankView>,
}

/// The menu of a person that is open.
struct Menu {
    popover: gtk::Popover,
    inside: gtk::Box,
    person: PersonId,
    asked: Option<&'static str>,
    items: Vec<Vec<Item>>,
    from_list: bool,
}

impl Page {
    pub fn new() -> Rc<Page> {
        Rc::new_cyclic(|weak: &Weak<Page>| {
            let ask = |from_list: bool| -> Ask {
                let page = weak.clone();
                Rc::new(move |wish| {
                    if let Some(page) = page.upgrade() {
                        page.answer(wish, from_list);
                    }
                })
            };
            let wants = weak.clone();
            let art = Rc::new(Art {
                fetch: Box::new(move |url, px| {
                    let people = wants
                        .upgrade()
                        .and_then(|page| page.people.borrow().clone());
                    if let Some(people) = people {
                        people.send(Command::Picture {
                            url: url.into(),
                            px,
                        });
                    }
                }),
                known: RefCell::default(),
                wanted: RefCell::default(),
            });
            Page::build(art, &ask(true), &ask(false))
        })
    }

    fn build(art: Rc<Art>, list_ask: &Ask, ask: &Ask) -> Page {
        let face = Portrait::new(40);
        let name = gtk::Label::builder()
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .css_classes(["friend-title"])
            .build();
        let who = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .hexpand(true)
            .valign(gtk::Align::Center)
            .build();
        who.append(&name);
        who.append(
            &gtk::Label::builder()
                .label("Player")
                .xalign(0.0)
                .css_classes(["friend-line", "dim-label"])
                .build(),
        );
        let change = gtk::Button::builder()
            .label("Change Player")
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .build();
        let own = gtk::Box::builder()
            .spacing(12)
            .css_classes(["friend-own"])
            .build();
        own.append(&face.root);
        own.append(&who);
        own.append(&change);
        let search = gtk::SearchEntry::builder()
            .placeholder_text("Search friends")
            .css_classes(["search-pill"])
            .margin_start(12)
            .margin_end(12)
            .build();
        let unread = gtk::Label::builder()
            .css_classes(["nav-count"])
            .valign(gtk::Align::Center)
            .accessible_role(gtk::AccessibleRole::Presentation)
            .visible(false)
            .build();
        let tab = |label: &str, count: Option<&gtk::Label>| {
            let inside = gtk::Box::builder()
                .spacing(8)
                .halign(gtk::Align::Center)
                .build();
            inside.append(&gtk::Label::new(Some(label)));
            if let Some(count) = count {
                inside.append(count);
            }
            let tab = gtk::Button::builder().child(&inside).hexpand(true).build();
            tab.update_property(&[gtk::accessible::Property::Label(&format!("{label} tab"))]);
            tab
        };
        let tabs = [tab("Friends", None), tab("Chats", Some(&unread))];
        let tab_row = gtk::Box::builder()
            .spacing(4)
            .homogeneous(true)
            .margin_start(12)
            .margin_end(12)
            .css_classes(["library-tabs"])
            .build();
        for tab in &tabs {
            tab_row.append(tab);
        }
        let old = gtk::Label::builder()
            .xalign(0.0)
            .wrap(true)
            .css_classes(["friend-old"])
            .visible(false)
            .build();
        let list = List::new(&art, list_ask);
        let blank = BlankView::new(ask);
        let side = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(10)
            .css_classes(["friend-side"])
            .build();
        side.append(&own);
        side.append(&search);
        side.append(&tab_row);
        side.append(&old);
        side.append(&list.scroll);
        side.append(&blank.root);
        let list_side = adw::Clamp::builder().maximum_size(760).child(&side).build();

        let chat = ChatPage::new(ask);
        let card = CardPage::new(ask);
        let requests = RequestsPage::new(&art, ask);
        let nothing = BlankView::new(ask);
        let detail_side = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .hexpand(true)
            .css_classes(["friend-detail"])
            .build();
        for page in [&chat.root, &card.root, &requests.root, &nothing.root] {
            detail_side.append(page);
        }
        let line = gtk::Separator::new(gtk::Orientation::Vertical);
        let split = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        split.append(&list_side);
        split.append(&line);
        split.append(&detail_side);
        let all = adw::BreakpointBin::builder()
            .width_request(300)
            .height_request(200)
            .vexpand(true)
            .child(&split)
            .build();
        let whole = BlankView::new(ask);
        let root = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .vexpand(true)
            .visible(false)
            .accessible_role(gtk::AccessibleRole::Region)
            .build();
        root.update_property(&[gtk::accessible::Property::Label("Friends page")]);
        root.append(&all);
        root.append(&whole.root);
        change.connect_clicked({
            let ask = ask.clone();
            move |_| ask(Wish::Fix(Fix::Accounts))
        });
        Page {
            root,
            ui: OnceCell::new(),
            people: RefCell::default(),
            view: RefCell::default(),
            whose: RefCell::new(Whose::Asking),
            leaving: RefCell::default(),
            label: RefCell::default(),
            asked: Cell::new(0),
            tab: Cell::new(Tab::Friends),
            open: RefCell::default(),
            chat_told: RefCell::default(),
            card_told: RefCell::default(),
            parts_told: RefCell::default(),
            read_told: RefCell::default(),
            names_told: RefCell::default(),
            search_told: RefCell::default(),
            older_told: Cell::new(false),
            older_at: Cell::new(0),
            narrow: Cell::new(false),
            menu: RefCell::default(),
            question: RefCell::default(),
            said: RefCell::default(),
            focus: RefCell::default(),
            waits: Cell::new(false),
            art,
            all,
            whole,
            list_side,
            detail_side,
            line,
            face,
            name,
            search,
            tabs,
            unread,
            old,
            list,
            blank,
            chat,
            card,
            requests,
            nothing,
        }
    }

    fn ui(&self) -> &Ui {
        self.ui.get().expect("installed with the window")
    }

    fn is_shown(&self) -> bool {
        self.ui().model.borrow().section == Section::Friends
    }

    /// Shown, and somebody is there to see it.
    fn is_used(&self) -> bool {
        self.is_shown() && self.ui().window.is_active() && !*self.ui().closing.borrow()
    }

    fn view(&self) -> Arc<View> {
        self.view.borrow().clone()
    }

    fn send(&self, command: Command) {
        if let Some(people) = &*self.people.borrow() {
            people.send(command);
        }
    }

    fn player(&self) -> String {
        let name = self.view().player.clone();
        name.or_else(|| self.label.borrow().clone())
            .unwrap_or_else(|| "This Player".into())
    }

    fn is_one_at_a_time(&self) -> bool {
        self.narrow.get() || self.ui().window.has_css_class(handheld::CLASS)
    }

    // The Player.

    fn start(self: &Rc<Self>) {
        if self.people.borrow().is_some() {
            return;
        }
        let config = {
            let model = self.ui().model.borrow();
            let (Some(client), Some(paths)) = (model.xodus_cli(), model.paths.as_ref()) else {
                return;
            };
            Config {
                client,
                player: None,
                cache: paths.cache_dir().into(),
                state: paths.state_dir().into(),
                language: None,
                ahead: false,
            }
        };
        let (send, mut updates) = futures_channel::mpsc::unbounded();
        let started = People::start(config, move |update| {
            let _ = send.unbounded_send(update);
        });
        let people = match started {
            Ok(people) => Rc::new(people),
            Err(error) => {
                let sorry = format!("Could not start reading friends: {error}");
                self.ui().toasts.add_toast(toast(sorry));
                return;
            }
        };
        self.people.replace(Some(people.clone()));
        let page = self.clone();
        glib::spawn_future_local(async move {
            while let Some(update) = updates.next().await {
                match people.take(update) {
                    Some(News::View(view)) => page.receive(view),
                    Some(News::Notice(notice)) => page.tell(notice),
                    Some(News::Picture { url, path }) => page.art.arrived(url, path),
                    None => {}
                }
            }
        });
    }

    fn is_leaving(&self, player: &str) -> bool {
        let leaving = self.leaving.borrow();
        let is_them = |who: &Option<String>| who.as_deref().is_none_or(|who| who == player);
        leaving.as_ref().is_some_and(is_them)
    }

    /// Everything of the one before goes, on the screen and in what waits.
    fn set_player(self: &Rc<Self>, mut whose: Whose, mut label: Option<String>) {
        if matches!(&whose, Whose::Player(id) if self.is_leaving(id)) {
            (whose, label) = (Whose::Nobody, None);
        }
        if label.is_some() {
            self.label.replace(label);
        }
        let is_same = *self.whose.borrow() == whose;
        let player = match &whose {
            Whose::Player(id) => Some(id.clone()),
            _ => None,
        };
        if is_same {
            // Signed in again, perhaps.
            if matches!(self.view().support, Support::Trouble(_)) || self.is_signed_out() {
                self.send(Command::Refresh);
            }
            self.draw();
            return;
        }
        self.whose.replace(whose);
        if player.is_none() {
            self.label.replace(None);
        }
        if let Some(people) = &*self.people.borrow() {
            people.set_player(player);
        }
        self.forget();
    }

    fn is_signed_out(&self) -> bool {
        let failure = self.view().friends.failure;
        failure.is_some_and(rows::stops_all)
    }

    fn forget(self: &Rc<Self>) {
        self.close_menu();
        if let Some(question) = self.question.take() {
            question.force_close();
        }
        self.view.replace(Arc::default());
        self.open.borrow_mut().clear();
        self.chat.forget();
        self.chat_told.replace(None);
        self.card_told.replace(None);
        self.read_told.replace(None);
        self.names_told.borrow_mut().clear();
        self.search_told.replace(None);
        self.older_told.set(false);
        self.older_at.set(0);
        self.tab.set(Tab::Friends);
        self.search.set_text("");
        self.list.restart();
        self.art.forget();
        self.ui().toasts.forget(&self.said.take());
        self.draw();
        self.tell_parts();
    }

    // What comes in.

    fn receive(self: &Rc<Self>, view: Arc<View>) {
        self.view.replace(view);
        self.older_told.set(false);
        self.draw();
        // Once the new rows have their place.
        let page = self.clone();
        glib::timeout_add_local_once(std::time::Duration::from_millis(200), move || {
            page.scrolled(true);
            page.tell_names();
        });
    }

    fn tell(&self, notice: Notice) {
        let mut text = notice.text;
        // The model speaks to the bar as well, which has no accounts page.
        if !notice.good {
            text = text.replace("from the Library", "in Accounts");
        }
        let toast = toast(&text);
        toast.set_timeout(if notice.good { 5 } else { 10 });
        if !notice.good {
            toast.set_priority(adw::ToastPriority::High);
        }
        self.said.borrow_mut().push(text);
        match notice.person {
            Some(_) => self.ui().toasts.add_toast(toast),
            None => self.ui().toasts.add_toast_replacing(XBOX_PAGE, toast),
        }
    }

    // What goes out.

    fn answer(self: &Rc<Self>, wish: Wish, from_list: bool) {
        match wish {
            Wish::Go(Go::Open(open)) => self.go(open, from_list),
            Wish::Go(Go::Do(item)) => self.press(item, from_list),
            Wish::Go(Go::Search(query)) => self.look_up(query),
            Wish::Menu(person, at) => self.open_menu(person, &at),
            Wish::Back => {
                self.back();
            }
            Wish::SendText => {
                if let Some(command) = self.chat.composer.submit(&self.view()) {
                    self.send(command);
                }
            }
            Wish::SendAgain(key) => {
                if let Some(command) = self.chat.composer.send_again(key) {
                    self.send(command);
                }
            }
            Wish::TakeBack(key) => {
                if let Some(command) = self.chat.composer.take_back(&self.view(), key) {
                    self.send(command);
                }
            }
            Wish::Scrolled => self.scrolled(false),
            Wish::Listed => self.tell_names(),
            Wish::Fix(Fix::Accounts) => accounts_ui::open(self.ui()),
            Wish::Fix(Fix::Update) => app_updates::refresh(self.ui(), true),
            Wish::Fix(Fix::Reset) => reset_account_roles(self.ui()),
            Wish::Fix(Fix::TryAgain) => {
                if self.people.borrow().is_none() {
                    follow(self.ui(), true);
                }
                self.send(Command::Refresh);
            }
        }
    }

    /// Asks Xbox for players with such a name.
    fn look_up(&self, query: Query) {
        self.search_told.replace(Some(query.clone()));
        self.send(Command::Search(query));
    }

    /// There is another text in the search. Xbox is not asked for that before
    /// somebody says so, and what it had for the old one goes.
    fn searched(self: &Rc<Self>) {
        let query = self.view().query(&self.search.text());
        let told = self.search_told.borrow().clone();
        if told.is_some() && told != query {
            self.search_told.replace(None);
            self.send(Command::CloseSearch);
        }
        self.list.restart();
        self.draw();
    }

    fn press(self: &Rc<Self>, item: Item, from_list: bool) {
        match (item.act, item.person.clone()) {
            (Act::ViewChat, Some(id)) => return self.go(Open::Chat(id), from_list),
            (Act::ViewProfile, Some(id)) => return self.go(Open::Card(id), from_list),
            // Its button stays while another change is under way.
            (Act::Change(_), Some(id)) if self.view().busy.contains(&id) => return,
            _ => {}
        }
        let Some(question) = item.question.clone() else {
            self.press_now(&item);
            return;
        };
        let dialog = adw::AlertDialog::new(Some(&question.title), Some(&question.text));
        dialog.add_response("cancel", "Cancel");
        dialog.add_response("yes", question.yes);
        dialog.set_response_appearance(
            "yes",
            if rows::is_grave(item.act) {
                adw::ResponseAppearance::Destructive
            } else {
                adw::ResponseAppearance::Suggested
            },
        );
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        let page = self.clone();
        dialog.connect_response(None, move |_, response| {
            page.question.replace(None);
            if response == "yes" {
                page.press_now(&item);
            }
        });
        self.question.replace(Some(dialog.clone()));
        dialog.present(Some(&self.ui().window));
    }

    fn press_now(&self, item: &Item) {
        if let Some(people) = &*self.people.borrow() {
            people.press(item);
        }
        if item.act == Act::OnXbox {
            let opening = toast("Opening Xbox's page in your browser");
            self.ui().toasts.add_toast_replacing(XBOX_PAGE, opening);
        }
    }

    /// Opens a page beside the list. One from the list is the only one, and
    /// one from another page leads back there.
    fn go(self: &Rc<Self>, page: Open, from_list: bool) {
        self.close_menu();
        {
            let mut open = self.open.borrow_mut();
            if from_list {
                open.clear();
            }
            if let Some(at) = open.iter().position(|known| *known == page) {
                open.truncate(at);
            }
            open.push(page);
        }
        self.tell_open();
        self.draw();
        self.focus_detail();
    }

    /// Whether there was a page to go back from.
    pub fn back(self: &Rc<Self>) -> bool {
        if !self.is_shown() || !self.all.is_visible() {
            return false;
        }
        let (count, one) = (self.open.borrow().len(), self.is_one_at_a_time());
        if count > 1 || (one && count == 1) {
            let left = self.open.borrow_mut().pop();
            self.tell_open();
            self.draw();
            if count > 1 {
                self.focus_detail();
            } else {
                self.focus_row_of(left.as_ref());
            }
            return true;
        }
        // Beside the list the page stays open.
        holds_focus(&self.detail_side) && self.focus_list()
    }

    fn focus_row_of(&self, page: Option<&Open>) -> bool {
        let key = page.map(|page| match page {
            Open::Chat(id) | Open::Card(id) => rows::Key::Person(id.clone()),
            Open::Requests => rows::Key::Requests,
        });
        key.is_some_and(|key| self.list.focus_on(&key)) || self.focus_list()
    }

    /// Tells the worker what is open.
    fn tell_open(&self) {
        let open = self.open.borrow();
        let last = |of: &dyn Fn(&Open) -> Option<PersonId>| open.iter().rev().find_map(of);
        let chat = last(&|page| match page {
            Open::Chat(id) => Some(id.clone()),
            _ => None,
        });
        let card = last(&|page| match page {
            Open::Card(id) => Some(id.clone()),
            _ => None,
        });
        if *self.chat_told.borrow() != chat {
            self.read_told.replace(None);
            self.older_at.set(0);
            self.send(match &chat {
                Some(id) => Command::OpenChat(id.clone()),
                None => Command::CloseChat,
            });
            self.chat_told.replace(chat);
        }
        if *self.card_told.borrow() != card {
            self.send(match &card {
                Some(id) => Command::OpenCard(id.clone()),
                None => Command::CloseCard,
            });
            self.card_told.replace(card);
        }
        drop(open);
        self.tell_parts();
    }

    /// Tells the worker what is on the screen, and so what to read again.
    fn tell_parts(&self) {
        let mut parts = Vec::new();
        if self.is_used() {
            // The chats also for their number, and the parties for the menus.
            parts.extend([Part::Friends, Part::Requests, Part::Chats]);
            parts.extend([Part::Parties, Part::Invites]);
            if matches!(self.open.borrow().last(), Some(Open::Chat(_))) {
                parts.push(Part::Chat);
            }
        }
        if *self.parts_told.borrow() != parts {
            self.send(Command::Show(parts.clone()));
            self.parts_told.replace(parts);
        }
    }

    /// Tells the worker whose names are missing on the screen: they are looked
    /// up first.
    fn tell_names(&self) {
        if !self.is_used() {
            return;
        }
        let view = self.view();
        let mut names = self.list.in_sight();
        names.retain(|id| view.person(id).is_none());
        if *self.names_told.borrow() != names {
            self.send(Command::Names(names.clone()));
            self.names_told.replace(names);
        }
    }

    /// The chat's newest message was seen, or its first ones are near.
    fn scrolled(&self, by_itself: bool) {
        let view = self.view();
        let is_seen = matches!(self.open.borrow().last(), Some(Open::Chat(_)));
        let Some(chat) = view.chat.as_ref().filter(|_| is_seen && self.is_used()) else {
            return;
        };
        if self.chat.person().as_ref() != Some(&chat.person) {
            return;
        }
        let newest = chat.messages.items.last().and_then(|last| last.id.clone());
        if chat.unread && self.chat.is_at_end() && *self.read_told.borrow() != newest {
            self.read_told.replace(newest);
            self.send(Command::MarkRead);
        }
        let count = chat.messages.items.len();
        let may = chat.has_older && !chat.loading_older && !self.older_told.get();
        // A short chat asks by itself, and not again if that failed.
        if may && self.chat.is_at_start() && !(by_itself && self.older_at.get() == count) {
            self.older_told.set(true);
            self.older_at.set(count);
            self.send(Command::OlderMessages);
        }
    }

    fn turn_to(self: &Rc<Self>, tab: Tab) {
        if self.tab.replace(tab) != tab {
            self.search.set_text("");
            self.list.restart();
            self.draw();
        }
    }

    // Drawing.

    /// What stands in place of everything.
    fn whole_blank(&self, view: &View) -> Option<Option<Blank>> {
        let trouble = |failure| {
            let status = view.friends.status;
            Some(Some(rows::trouble(failure, status, &self.player())))
        };
        match &*self.whose.borrow() {
            Whose::Unreadable => return Some(Some(rows::unreadable())),
            _ if self.people.borrow().is_none() => return trouble(Failure::ClientMissing),
            Whose::Asking => return Some(None),
            Whose::Nobody if self.leaving.borrow().is_some() => return Some(None),
            Whose::Nobody => return trouble(Failure::NoPlayer),
            Whose::Player(_) => {}
        }
        match view.support {
            Support::TooOld => return trouble(Failure::ClientTooOld),
            Support::Trouble(failure) if rows::stops_all(failure) => return trouble(failure),
            _ => {}
        }
        view.friends
            .failure
            .filter(|failure| rows::stops_all(*failure))
            .and_then(trouble)
    }

    fn draw(self: &Rc<Self>) {
        let ui = self.ui();
        let view = self.view();
        let had_focus = holds_focus(&self.root);
        show_count(ui);
        self.update_menu(&view);
        let whole = self.whole_blank(&view);
        self.whole.set(whole.as_ref().map(Option::as_ref));
        self.all.set_visible(whole.is_none());
        if whole.is_some() {
            self.close_menu();
            // Not even behind the sentence.
            self.list.show(Vec::new());
            self.requests.list.show(Vec::new());
        } else {
            self.draw_list(&view);
            self.draw_detail(&view);
        }
        let focus = GtkWindowExt::focus(&ui.window);
        let is_lost = !focus.is_some_and(|focus| focus.is_mapped());
        if self.waits.get() && !self.is_loading() {
            self.waits.set(false);
            // Not where it waited.
            self.focus.take();
            self.focus();
        } else if had_focus && is_lost && self.is_shown() && ui.window.visible_dialog().is_none() {
            self.focus();
        }
    }

    fn draw_list(&self, view: &View) {
        let one = self.is_one_at_a_time();
        let open = self.open.borrow().last().cloned();
        self.list_side.set_visible(!one || open.is_none());
        self.list_side.set_hexpand(one);
        self.list_side.set_width_request(if one { -1 } else { 360 });
        self.line.set_visible(!one);

        let player = self.player();
        self.face.set(&player, Badge::None);
        self.name.set_label(&player);
        {
            let model = self.ui().model.borrow();
            let is_split = model.roles.as_ref().is_some_and(|roles| roles.split());
            // The picture the window has is the Store account's.
            match model.avatar.as_ref().filter(|_| !is_split) {
                Some(path) => self.face.picture.show(path),
                None => self.face.picture.clear(),
            }
        }
        let tab = self.tab.get();
        for (button, of) in self.tabs.iter().zip([Tab::Friends, Tab::Chats]) {
            if of == tab {
                button.add_css_class("active");
            } else {
                button.remove_css_class("active");
            }
        }
        let unread = view.unread_chats();
        self.unread.set_label(&unread.to_string());
        self.unread.set_visible(unread > 0);
        let [friends, chats] = &self.tabs;
        let shown = |is: bool| if is { "Shown" } else { "" };
        friends.update_property(&[gtk::accessible::Property::Description(shown(
            tab == Tab::Friends,
        ))]);
        let about = [
            shown(tab == Tab::Chats).to_string(),
            rows::waiting(0, unread),
        ];
        let about: Vec<String> = about.into_iter().filter(|part| !part.is_empty()).collect();
        chats.update_property(&[gtk::accessible::Property::Description(&about.join(", "))]);
        self.search.set_placeholder_text(Some(match tab {
            Tab::Friends => "Search friends",
            Tab::Chats => "Search chats",
        }));

        let search = self.search.text();
        // One page at a time, none of the rows is the one beside.
        let open = open.filter(|_| !one);
        let now = glib::DateTime::now_local().ok();
        let (mut rows, blank, old) = match tab {
            Tab::Friends => (
                rows::friends(view, &search, open.as_ref()),
                rows::blank(&view.friends, Part::Friends, &player),
                now.and_then(|now| rows::old_news(&view.friends, &now)),
            ),
            Tab::Chats => (
                now.as_ref().map_or_else(Vec::new, |now| {
                    rows::chats(view, &search, open.as_ref(), now)
                }),
                rows::blank(&view.chats, Part::Chats, &player),
                now.and_then(|now| rows::old_news(&view.chats, &now)),
            ),
        };
        let at_xbox = rows::at_xbox(view, &search, open.as_ref(), &rows);
        let found = rows.iter().any(|row| !row.is_heading());
        let blank = match blank {
            // There is more to find than what is not here.
            blank if !at_xbox.is_empty() => {
                rows.extend(at_xbox);
                // That there are no friends yet has nothing to press.
                blank.filter(|blank| blank.as_ref().is_none_or(|blank| blank.fix.is_some()))
            }
            None if !found && !search.trim().is_empty() => {
                rows.clear();
                Some(Some(rows::not_found(&search)))
            }
            blank => blank,
        };
        self.old.set_label(old.as_deref().unwrap_or_default());
        self.old.set_visible(old.is_some());
        // What waits is there also without a friend.
        self.list.scroll.set_visible(!rows.is_empty());
        self.list.scroll.set_vexpand(blank.is_none());
        self.list
            .scroll
            .set_propagate_natural_height(blank.is_some());
        self.list.show(rows);
        self.blank.set(blank.as_ref().map(Option::as_ref));
    }

    fn draw_detail(&self, view: &View) {
        let one = self.is_one_at_a_time();
        let open = self.open.borrow().clone();
        let last = open.last();
        self.detail_side.set_visible(!one || last.is_some());
        let has_back = one || open.len() > 1;
        for back in [&self.chat.back, &self.card.back, &self.requests.back] {
            back.set_visible(has_back);
        }
        let player = self.player();
        match last {
            Some(Open::Chat(id)) => self.chat.draw(view, id, &player, &self.art),
            Some(Open::Card(id)) => self.card.draw(view, id, self.narrow.get(), &self.art),
            Some(Open::Requests) => self.requests.draw(view, &player),
            None => {}
        }
        let is_chat = matches!(last, Some(Open::Chat(_)));
        self.chat.root.set_visible(is_chat);
        self.card
            .root
            .set_visible(matches!(last, Some(Open::Card(_))));
        self.requests
            .root
            .set_visible(last == Some(&Open::Requests));
        let hint = Blank {
            icon: "friends-chat-symbolic",
            title: "Choose a friend".into(),
            text: "Their chat opens here. The menu beside a name has the rest.".into(),
            fix: None,
        };
        // Without a list there is nobody to choose.
        let is_hint = last.is_none() && !self.blank.root.get_visible();
        self.nothing.set(is_hint.then_some(Some(&hint)));
    }

    // The menu of a person.

    fn open_menu(self: &Rc<Self>, person: PersonId, at: &gtk::Widget) {
        self.close_menu();
        let Some(bounds) = at.compute_bounds(&self.root) else {
            return;
        };
        let view = self.view();
        let items = view.menu(&person);
        let inside = gtk::Box::new(gtk::Orientation::Vertical, 2);
        let popover = gtk::Popover::builder()
            .child(&inside)
            .css_classes(["glass-menu", "friend-menu"])
            .pointing_to(&gdk::Rectangle::new(
                bounds.x() as i32,
                bounds.y() as i32,
                bounds.width() as i32,
                bounds.height() as i32,
            ))
            .build();
        popover.set_parent(&self.root);
        let (page, opener) = (Rc::downgrade(self), at.downgrade());
        popover.connect_closed(move |popover| {
            // At once: with the next frame GTK gives the focus of a widget that
            // went to the first one in the window.
            if let Some(page) = page.upgrade() {
                page.leave_menu(popover, &opener);
            }
            let popover = popover.clone();
            let (page, opener) = (page.clone(), opener.clone());
            glib::idle_add_local_once(move || {
                popover.unparent();
                let Some(page) = page.upgrade() else { return };
                let is_this = page
                    .menu
                    .borrow()
                    .as_ref()
                    .is_some_and(|menu| menu.popover == popover);
                if is_this {
                    page.menu.replace(None);
                }
                // The row may have been drawn anew since.
                page.leave_menu(&popover, &opener);
            });
        });
        let from_list = self.pane(at) == Some(Pane::List);
        let asked = view.asked(&person);
        self.fill_menu(&inside, asked, &items, from_list);
        self.menu.replace(Some(Menu {
            popover: popover.clone(),
            inside,
            person,
            asked,
            items,
            from_list,
        }));
        popover.popup();
        self.focus_menu(None);
    }

    /// Gives the focus of a closed menu back to what opened it, unless it went
    /// somewhere else by then.
    fn leave_menu(&self, popover: &gtk::Popover, opener: &glib::WeakRef<gtk::Widget>) {
        let window = &self.ui().window;
        let is_free = GtkWindowExt::focus(window)
            .is_none_or(|focus| !focus.is_mapped() || focus == self.root || focus == *popover);
        if !is_free || !self.is_shown() || window.visible_dialog().is_some() {
            return;
        }
        let opener = opener.upgrade();
        if !opener.is_some_and(|at| at.is_mapped() && at.grab_focus()) {
            self.focus();
        }
    }

    fn fill_menu(
        self: &Rc<Self>,
        inside: &gtk::Box,
        asked: Option<&str>,
        items: &[Vec<Item>],
        from_list: bool,
    ) {
        while let Some(old) = inside.first_child() {
            inside.remove(&old);
        }
        if let Some(asked) = asked {
            let label = gtk::Label::builder()
                .label(asked)
                .xalign(0.0)
                .css_classes(["friend-asked", "dim-label"])
                .build();
            inside.append(&label);
        }
        for (at, group) in items.iter().enumerate() {
            if at > 0 {
                inside.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
            }
            for item in group {
                let button = gtk::Button::builder()
                    .child(&gtk::Label::builder().label(item.label).xalign(0.0).build())
                    .css_classes(["flat"])
                    .build();
                button.update_property(&[gtk::accessible::Property::Label(item.label)]);
                let (page, item) = (Rc::downgrade(self), item.clone());
                button.connect_clicked(move |_| {
                    if let Some(page) = page.upgrade() {
                        page.close_menu();
                        page.press(item.clone(), from_list);
                    }
                });
                inside.append(&button);
            }
        }
    }

    /// The menu that is open says what is possible by now.
    fn update_menu(self: &Rc<Self>, view: &View) {
        let (inside, asked, items, from_list) = {
            let menu = self.menu.borrow();
            let Some(menu) = &*menu else { return };
            if view.busy.contains(&menu.person) {
                return;
            }
            let items = view.menu(&menu.person);
            let asked = view.asked(&menu.person);
            if items == menu.items && asked == menu.asked {
                return;
            }
            (menu.inside.clone(), asked, items, menu.from_list)
        };
        let mut on = self.menu_buttons().into_iter();
        let on = on.find(|(button, _)| button.has_focus());
        self.fill_menu(&inside, asked, &items, from_list);
        if let Some(menu) = &mut *self.menu.borrow_mut() {
            (menu.asked, menu.items) = (asked, items);
        }
        if let Some((_, item)) = on {
            self.focus_menu(Some(&item));
        }
    }

    /// The buttons of the open menu, each with what it does.
    fn menu_buttons(&self) -> Vec<(gtk::Widget, Item)> {
        let menu = self.menu.borrow();
        let Some(menu) = &*menu else {
            return Vec::new();
        };
        let children = std::iter::successors(menu.inside.first_child(), |c| c.next_sibling());
        let buttons = children.filter(|child| child.is::<gtk::Button>());
        let items = menu.items.iter().flatten().cloned();
        buttons.zip(items).collect()
    }

    /// Onto this item if it is still there, or else onto one that changes
    /// nothing: the press that is on its way was not for it.
    fn focus_menu(&self, on: Option<&Item>) {
        let buttons = self.menu_buttons();
        let mut items = buttons.iter();
        let same = on.and_then(|on| items.find(|(_, item)| item.label == on.label));
        let calm = || buttons.iter().find(|(_, item)| !item.is_change());
        if let Some((button, _)) = same.or_else(calm) {
            button.grab_focus();
        }
    }

    fn close_menu(&self) {
        // `closed` asks for the menu.
        let menu = self.menu.take();
        if let Some(menu) = menu {
            menu.popover.popdown();
        }
    }

    // The focus, for the controller and the keys.

    fn focus_list(&self) -> bool {
        self.list_side.is_visible() && (self.list.focus() || self.focus_tab())
    }

    fn focus_tab(&self) -> bool {
        let [friends, chats] = &self.tabs;
        match self.tab.get() {
            Tab::Friends => friends.grab_focus(),
            Tab::Chats => chats.grab_focus(),
        }
    }

    fn focus_detail(&self) -> bool {
        if !self.detail_side.is_visible() {
            return false;
        }
        match self.open.borrow().last() {
            Some(Open::Chat(_)) => self.chat.focus(),
            Some(Open::Card(_)) => self.card.focus(),
            Some(Open::Requests) => {
                self.requests.list.focus()
                    || self.requests.back.is_visible() && self.requests.back.grab_focus()
            }
            None => false,
        }
    }

    /// Where it was last, or where one would start.
    pub fn focus(&self) -> bool {
        if self.whole.root.is_visible() {
            return self.whole.focus();
        }
        let last = self.focus.take().upgrade();
        if last.is_some_and(|last| last.is_mapped() && last.is_sensitive() && last.grab_focus()) {
            return true;
        }
        if self.is_one_at_a_time() && self.focus_detail() {
            return true;
        }
        self.focus_list()
    }

    fn is_loading(&self) -> bool {
        self.whole.is_busy() || self.all.is_visible() && self.blank.is_busy()
    }

    /// The focus was sent here before there is anything to put it on: it goes
    /// on when there is, unless somebody has moved it by then.
    pub fn wait(&self) {
        self.waits.set(self.is_loading());
    }

    pub fn pane(&self, widget: &gtk::Widget) -> Option<Pane> {
        if widget.is_ancestor(&self.list_side) {
            Some(Pane::List)
        } else {
            widget
                .is_ancestor(&self.detail_side)
                .then_some(Pane::Detail)
        }
    }

    /// Reads on in what the focus cannot go into.
    pub fn read_on(&self, focus: &gtk::Widget, down: bool) -> bool {
        self.pane(focus) == Some(Pane::Detail)
            && (self.chat.root.is_visible() && self.chat.turn(focus, down)
                || self.card.root.is_visible() && self.card.turn(focus, down))
    }

    /// From one side to the other, where there are two.
    pub fn cross(&self, focus: &gtk::Widget, right: bool) -> bool {
        match (self.pane(focus), right) {
            (Some(Pane::List), true) => self.focus_detail(),
            (Some(Pane::Detail), false) => self.focus_list(),
            _ => false,
        }
    }

    /// The menu of the person the focus is on.
    pub fn options(self: &Rc<Self>) -> bool {
        let on = if holds_focus(&self.chat.root) {
            self.chat.person().map(|person| (person, self.chat.more()))
        } else {
            self.list.focused().or_else(|| self.requests.list.focused())
        };
        let Some((person, at)) = on.filter(|_| self.is_shown()) else {
            return false;
        };
        self.open_menu(person, &at);
        true
    }

    /// The other tab, with the focus on its list.
    pub fn turn_tab(self: &Rc<Self>) {
        if self.is_one_at_a_time() && !self.open.borrow().is_empty() {
            self.open.borrow_mut().clear();
            self.tell_open();
        }
        self.turn_to(match self.tab.get() {
            Tab::Friends => Tab::Chats,
            Tab::Chats => Tab::Friends,
        });
        self.focus_list();
    }

    pub fn focus_search(self: &Rc<Self>) -> bool {
        if self.is_one_at_a_time() && !self.open.borrow().is_empty() {
            self.open.borrow_mut().clear();
            self.tell_open();
            self.draw();
        }
        self.all.is_visible() && self.search.grab_focus()
    }

    /// A page up or down of what the focus is in.
    pub fn jump(&self, down: bool) {
        let scroll = if holds_focus(&self.chat.root) {
            &self.chat.scroll
        } else if holds_focus(&self.card.root) {
            &self.card.scroll
        } else if holds_focus(&self.requests.root) {
            return self.requests.list.jump(down);
        } else {
            return self.list.jump(down);
        };
        let adjustment = scroll.vadjustment();
        let step = adjustment.page_size() * 0.8;
        adjustment.set_value(adjustment.value() + if down { step } else { -step });
    }

    /// What follows the window's size.
    pub fn adjustments(&self) -> [gtk::Adjustment; 2] {
        [
            self.list.scroll.vadjustment(),
            self.chat.scroll.vadjustment(),
        ]
    }
}

/// One notification at a time about opening Xbox's page.
const XBOX_PAGE: &str = "friends-xbox-page";

pub(super) fn install(ui: &Ui) {
    let page = ui.friends.clone();
    if page.ui.set(ui.clone()).is_err() {
        return;
    }
    let narrow = adw::Breakpoint::new(
        adw::BreakpointCondition::parse("max-width: 700sp").expect("valid breakpoint"),
    );
    for is_narrow in [true, false] {
        let page = page.clone();
        let changed = move |_: &adw::Breakpoint| {
            page.narrow.set(is_narrow);
            let page = page.clone();
            // This is in the middle of a layout.
            glib::idle_add_local_full(glib::Priority::HIGH_IDLE, move || {
                page.draw();
                glib::ControlFlow::Break
            });
        };
        if is_narrow {
            narrow.connect_apply(changed);
        } else {
            narrow.connect_unapply(changed);
        }
    }
    page.all.add_breakpoint(narrow);
    for (button, tab) in page.tabs.iter().zip([Tab::Friends, Tab::Chats]) {
        let page = page.clone();
        button.connect_clicked(move |_| page.turn_to(tab));
    }
    let searched = page.clone();
    page.search
        .connect_search_changed(move |_| searched.searched());
    let asked = page.clone();
    page.search.connect_activate(move |search| {
        if let Some(query) = asked.view().query(&search.text()) {
            asked.look_up(query);
        }
    });
    let used = page.clone();
    ui.window
        .connect_is_active_notify(move |_| used.tell_parts());
    ui.window.connect_focus_widget_notify(move |window| {
        page.waits.set(false);
        let Some(focus) = GtkWindowExt::focus(window) else {
            return;
        };
        if page.pane(&focus).is_some() {
            page.focus.replace(focus.downgrade());
        }
    });
}

/// The page is the one to be seen, or no longer.
pub(super) fn render(ui: &Ui, is_shown: bool) {
    let page = &ui.friends;
    page.root.set_visible(is_shown);
    if is_shown {
        page.start();
        // The first time, and when the accounts were changed elsewhere.
        let roles = ui.model.borrow().roles.clone();
        let is_new = match (&*page.whose.borrow(), roles) {
            (Whose::Player(id), Some(roles)) => *id != roles.player,
            (Whose::Asking, _) => page.asked.get() == 0,
            (Whose::Unreadable, _) => ui.model.borrow().roles_error.is_none(),
            (_, Some(_)) => true,
            _ => ui.model.borrow().roles_error.is_some(),
        };
        if is_new {
            follow(ui, false);
        } else {
            page.draw();
        }
    } else {
        page.close_menu();
    }
    page.tell_parts();
}

/// Shows whoever is the Player now. `again`: somebody signed in or out, so ask
/// again about the same one too. Nothing before the page was opened once.
pub(super) fn follow(ui: &Ui, again: bool) {
    let page = ui.friends.clone();
    if !page.is_shown() && page.people.borrow().is_none() {
        return;
    }
    page.start();
    let (roles, profiles, client, unreadable) = {
        let model = ui.model.borrow();
        (
            model.roles.clone(),
            model.profiles.clone(),
            model.xodus_cli(),
            model.roles_error.is_some(),
        )
    };
    // An answer still on its way is about who it was before.
    let asked = page.asked.get() + 1;
    page.asked.set(asked);
    if unreadable {
        page.set_player(Whose::Unreadable, None);
        return;
    }
    if let Some(roles) = roles {
        let label = profiles.as_ref().and_then(|profiles| {
            let mut all = profiles.profiles.iter();
            all.find(|profile| profile.id == roles.player)
                .map(|profile| profile.label.clone())
        });
        let is_other = *page.whose.borrow() != Whose::Player(roles.player.clone());
        if is_other || again {
            page.set_player(Whose::Player(roles.player), label);
        }
        return;
    }
    let Some(client) = client else {
        page.draw();
        return;
    };
    glib::spawn_future_local(async move {
        let answer = gio::spawn_blocking(move || fetch_profiles(&client).ok()).await;
        if page.asked.get() != asked {
            return;
        }
        // Without an answer the lists say what is wrong.
        let Ok(Some(profiles)) = answer else {
            if *page.whose.borrow() == Whose::Asking {
                page.set_player(Whose::Nobody, None);
            }
            return;
        };
        match ferestre_core::presence::player(&profiles, None) {
            Some(player) => {
                let whose = Whose::Player(player.id.clone());
                page.set_player(whose, Some(player.label.clone()));
            }
            None => page.set_player(Whose::Nobody, None),
        }
    });
}

/// This account signs out, or with `None` the client's own. [`follow`] when
/// that has ended, however it did.
pub(super) fn signs_out(ui: &Ui, player: Option<String>) -> Leaving {
    let page = &ui.friends;
    if let Some(people) = &*page.people.borrow() {
        // Before the page switches to nobody: that is this one's end, too.
        people.signed_out(player.as_deref());
    }
    page.leaving.replace(Some(player));
    let leaving = Leaving { page: page.clone() };
    let Whose::Player(shown) = page.whose.borrow().clone() else {
        return leaving;
    };
    if !page.is_leaving(&shown) {
        return leaving;
    }
    page.asked.set(page.asked.get() + 1);
    page.whose.replace(Whose::Nobody);
    page.label.replace(None);
    page.forget();
    leaving
}

/// The number beside Friends in the navigation: what waits, as it was last
/// read. Nothing is read for it.
pub(super) fn show_count(ui: &Ui) {
    let view = ui.friends.view();
    let requests = view.requests_received.unwrap_or(0) as usize;
    let count = requests + view.unread_chats();
    let about = rows::waiting(requests, view.unread_chats());
    let title = Section::Friends.title();
    let label = if count > 99 {
        "99+".to_string()
    } else {
        count.to_string()
    };
    let set = |root: &gtk::Widget, name: String, is_place: bool| {
        if let Some(badge) = named_widget(root, &name).and_downcast::<gtk::Label>() {
            badge.set_label(&label);
            badge.set_visible(count > 0 && is_place);
        }
    };
    let sidebar = ui.sidebar.upcast_ref();
    set(sidebar, format!("nav-count-{title}"), !ui.compact.get());
    set(sidebar, format!("nav-rail-count-{title}"), ui.compact.get());
    let tabs = ui.fullscreen_nav.upcast_ref();
    set(tabs, format!("tab-count-{title}"), true);
    let row = named_widget(sidebar, &format!("navigation-{title}"));
    let tab = named_widget(tabs, &format!("fullscreen-nav-{title}"));
    for widget in [row, tab].into_iter().flatten() {
        if count > 0 {
            widget.set_tooltip_text(Some(&format!("{title} · {about}")));
            widget.update_property(&[gtk::accessible::Property::Description(&about)]);
        } else {
            widget.set_tooltip_text(Some(title));
            widget.reset_property(gtk::AccessibleProperty::Description);
        }
    }
}

fn holds_focus(widget: &impl IsA<gtk::Widget>) -> bool {
    let focus = widget.as_ref().root().and_then(|root| root.focus());
    focus.is_some_and(|focus| focus == *widget.as_ref() || focus.is_ancestor(widget))
}

// Pictures.

enum Target {
    Avatar(adw::Avatar),
    Image(gtk::Image),
}

/// A widget for a picture that has to be fetched.
struct Picture {
    target: Target,
    url: RefCell<Option<String>>,
}

impl Picture {
    fn new(target: Target) -> Rc<Picture> {
        Rc::new(Picture {
            target,
            url: RefCell::default(),
        })
    }

    fn show(&self, path: &Path) {
        match &self.target {
            Target::Avatar(avatar) => textures::set_avatar(avatar, path, textures::Size::Avatar),
            Target::Image(image) => textures::set_image(image, path, textures::Size::Icon),
        }
    }

    fn clear(&self) {
        if let Target::Avatar(avatar) = &self.target {
            avatar.set_custom_image(None::<&gdk::Paintable>);
        }
    }
}

/// Fetches the picture of an address, this many pixels wide.
type Fetch = Box<dyn Fn(&str, u32)>;

/// The pictures that were asked for, and the widgets that wait for them.
struct Art {
    fetch: Fetch,
    known: RefCell<std::collections::HashMap<String, Option<PathBuf>>>,
    wanted: RefCell<Vec<Weak<Picture>>>,
}

impl Art {
    fn want(&self, picture: &Rc<Picture>, url: Option<&str>, px: u32) {
        if picture.url.borrow().as_deref() == url {
            return;
        }
        picture.clear();
        picture.url.replace(url.map(String::from));
        let Some(url) = url else { return };
        let known = self.known.borrow().get(url).cloned();
        match known {
            Some(Some(path)) => return picture.show(&path),
            Some(None) => {}
            None => {
                self.known.borrow_mut().insert(url.into(), None);
                (self.fetch)(url, px);
            }
        }
        let mut wanted = self.wanted.borrow_mut();
        wanted.retain(|other| {
            other
                .upgrade()
                .is_some_and(|other| !Rc::ptr_eq(&other, picture))
        });
        wanted.push(Rc::downgrade(picture));
    }

    fn arrived(&self, url: String, path: Option<PathBuf>) {
        if let Some(path) = &path {
            for picture in self.wanted.borrow().iter().filter_map(Weak::upgrade) {
                if picture.url.borrow().as_ref() == Some(&url) {
                    picture.show(path);
                }
            }
        }
        self.known.borrow_mut().insert(url, path);
    }

    fn forget(&self) {
        self.known.borrow_mut().clear();
    }
}

/// A person's picture with the mark on it.
struct Portrait {
    root: gtk::Overlay,
    avatar: adw::Avatar,
    mark: gtk::Image,
    picture: Rc<Picture>,
}

impl Portrait {
    fn new(size: i32) -> Rc<Portrait> {
        let avatar = adw::Avatar::new(size, None, true);
        // The name stands beside it.
        avatar.set_accessible_role(gtk::AccessibleRole::Presentation);
        let mark = gtk::Image::builder()
            .halign(gtk::Align::End)
            .valign(gtk::Align::End)
            .pixel_size(if size > 60 { 16 } else { 10 })
            .css_classes(["friend-mark"])
            .visible(false)
            .build();
        let root = gtk::Overlay::builder()
            .child(&avatar)
            .valign(gtk::Align::Center)
            .build();
        root.add_overlay(&mark);
        Rc::new(Portrait {
            root,
            mark,
            picture: Picture::new(Target::Avatar(avatar.clone())),
            avatar,
        })
    }

    fn set(&self, name: &str, badge: Badge) {
        self.avatar.set_text(Some(name));
        let is_favorite = matches!(badge, Badge::Favorite | Badge::FavoriteOnline);
        let is_online = matches!(badge, Badge::Online | Badge::FavoriteOnline);
        self.mark.set_icon_name(Some(if is_favorite {
            "friends-star-symbolic"
        } else {
            "object-select-symbolic"
        }));
        if is_online {
            self.mark.add_css_class("online");
        } else {
            self.mark.remove_css_class("online");
        }
        self.mark.set_visible(badge != Badge::None);
    }
}

/// A sentence in place of what is not there, and what to do about it.
struct BlankView {
    root: gtk::Box,
    icon: gtk::Image,
    busy: gtk::Spinner,
    title: gtk::Label,
    text: gtk::Label,
    button: gtk::Button,
    fix: Cell<Option<Fix>>,
}

impl BlankView {
    fn new(ask: &Ask) -> Rc<BlankView> {
        let label = |class: &str| {
            gtk::Label::builder()
                .wrap(true)
                .justify(gtk::Justification::Center)
                .max_width_chars(60)
                .css_classes([class])
                .build()
        };
        let blank = Rc::new(BlankView {
            root: gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .spacing(10)
                .valign(gtk::Align::Center)
                .halign(gtk::Align::Center)
                .vexpand(true)
                .css_classes(["friend-blank"])
                .visible(false)
                .build(),
            icon: gtk::Image::builder().pixel_size(48).build(),
            busy: gtk::Spinner::builder()
                .width_request(28)
                .height_request(28)
                .accessible_role(gtk::AccessibleRole::ProgressBar)
                .build(),
            title: label("friend-title"),
            text: label("dim-label"),
            button: gtk::Button::builder()
                .halign(gtk::Align::Center)
                .margin_top(6)
                .css_classes(["pill"])
                .build(),
            fix: Cell::new(None),
        });
        blank
            .busy
            .update_property(&[gtk::accessible::Property::Label("Loading")]);
        for part in [
            blank.icon.upcast_ref::<gtk::Widget>(),
            blank.busy.upcast_ref(),
            blank.title.upcast_ref(),
            blank.text.upcast_ref(),
            blank.button.upcast_ref(),
        ] {
            blank.root.append(part);
        }
        let (weak, ask) = (Rc::downgrade(&blank), ask.clone());
        blank.button.connect_clicked(move |_| {
            if let Some(fix) = weak.upgrade().and_then(|blank| blank.fix.get()) {
                ask(Wish::Fix(fix));
            }
        });
        blank
    }

    /// `Some(None)`: on its way.
    fn set(&self, what: Option<Option<&Blank>>) {
        self.root.set_visible(what.is_some());
        let blank = what.flatten();
        self.busy.set_visible(blank.is_none());
        self.busy.set_spinning(what.is_some() && blank.is_none());
        self.icon.set_visible(blank.is_some());
        self.title.set_visible(blank.is_some());
        self.text.set_visible(blank.is_some());
        self.fix.set(blank.and_then(|blank| blank.fix));
        if let Some(fix) = self.fix.get() {
            self.button.set_label(fix.label());
        }
        self.button.set_visible(self.fix.get().is_some());
        if let Some(blank) = blank {
            self.icon.set_icon_name(Some(blank.icon));
            self.title.set_label(&blank.title);
            self.text.set_label(&blank.text);
        }
    }

    fn is_busy(&self) -> bool {
        self.root.is_visible() && self.busy.is_visible()
    }

    fn focus(&self) -> bool {
        self.button.is_visible() && self.button.grab_focus()
    }
}
