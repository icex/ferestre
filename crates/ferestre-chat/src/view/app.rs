//! Everything together: the two tabs, the microphone question, calls, and
//! what the bar asks for.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use ferestre_chat::capture::Streams;
use ferestre_chat::protocol::{send, CallState, Command, Event, Key, Output};
use ferestre_chat::sites::{Site, SITES};
use ferestre_chat::storage::Storage;
use futures_channel::mpsc::unbounded;
use futures_util::StreamExt;
use gtk::prelude::*;
use gtk::{gdk, glib};
use webkit2gtk::{MediaCaptureState, PermissionRequest, PermissionRequestExt, WebViewExt};

use crate::notice::{Action, Call, Notice};
use crate::page::{self, Page, PageEvent};
use crate::window::Frame;
use crate::{input, lock};

/// A page that switches to another microphone lets go of the first one for a
/// moment. The call goes on for this long without one.
const CALL_GAP: Duration = Duration::from_secs(3);

const CSS: &str = "
window.chat { background: #262628; color: #f3f3f4; }
.chat label { color: #f3f3f4; }
.chat .row { padding: 8px; background: #262628; }
.chat button { background: #3c3c3e; color: #f3f3f4; border: none; box-shadow: none;
    text-shadow: none; border-radius: 4px; padding: 6px 14px; }
.chat button:hover, .chat button.over { background: #49494b; }
.chat button.chosen { background: #f3f3f4; }
.chat button.chosen label { color: #262628; }
.chat button:focus { outline: 2px solid #ffffff; outline-offset: -2px; }
.chat .prompt { background: #1c1c1e; }
.chat .note { color: #b9b9be; }
";

struct Tab {
    site: &'static Site,
    button: gtk::Button,
    page: RefCell<Option<Rc<Page>>>,
    /// Whether the page has the microphone, or had it a moment ago.
    calling: Cell<bool>,
    /// Whether the page's process was given the microphone. It may take it
    /// again without asking.
    given: Cell<bool>,
    /// Counts up with each change, for the timer that ends a call.
    change: Cell<u32>,
}

pub struct App {
    frame: Frame,
    storage: Storage,
    tabs: Vec<Tab>,
    chosen: Cell<Option<usize>>,
    /// The chooser and the sites.
    stack: gtk::Stack,
    note: gtk::Label,
    prompt: gtk::Box,
    prompt_text: gtk::Label,
    allow: gtk::Button,
    refuse: gtk::Button,
    mute: gtk::Button,
    hangup: gtk::Button,
    /// The requests the player is being asked about, all of one address.
    asking: RefCell<Vec<PermissionRequest>>,
    asked_for: RefCell<String>,
    asked_by: Cell<usize>,
    /// The tab that got the microphone last.
    given_last: Cell<usize>,
    pointer: Cell<Option<(f64, f64)>>,
    pointer_layer: gtk::DrawingArea,
    /// The player's wish. It outlasts a call that the page ended, and goes with
    /// the page's process.
    muted: Cell<bool>,
    /// Muted by WebKit too, not only in the sound server.
    closed: Cell<bool>,
    locked: Cell<bool>,
    /// The last call event sent.
    said: RefCell<(Option<&'static str>, bool)>,
    wants_keyboard: Cell<bool>,
    notice: RefCell<Option<Rc<Notice>>>,
    streams: Arc<Streams>,
    streams_changed: mpsc::Sender<()>,
    /// Since when a page in a call has no recording stream.
    quiet: Cell<Option<Instant>>,
    ending: Cell<bool>,
}

/// Looks at the recording streams, away from the main loop, for as long as a
/// page could have one: often after a change, and now and then otherwise. Says
/// how many there are.
fn mind_streams(streams: &Streams, changed: &mpsc::Receiver<()>, tell: impl Fn(Option<usize>)) {
    // A new stream takes a moment to appear, and the sound server may have
    // remembered a mute from an earlier call. One that starts during a mute
    // must not be open for long.
    let looks_now = || if streams.muted() { 40 } else { 4 };
    while changed.recv().is_ok() {
        let mut looks = looks_now();
        let mut found = 0;
        while looks > 0 || streams.watched() {
            let muted = streams.muted();
            let wait = match looks {
                1.. if muted => 50,
                0 if !muted || found == 0 => 2000,
                _ => 500,
            };
            match changed.recv_timeout(Duration::from_millis(wait)) {
                Ok(()) => looks = looks_now(),
                Err(mpsc::RecvTimeoutError::Timeout) => looks -= looks.min(1),
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            }
            let now = streams.look_again();
            if now == Some(0) && found > 0 {
                // Perhaps the end of the call.
                looks = looks.max(8);
            }
            found = now.unwrap_or(0);
            tell(now);
        }
    }
}

fn row(class: &str) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    row.style_context().add_class(class);
    row.style_context().add_class("row");
    row
}

impl App {
    pub fn new(frame: Frame, storage: Storage) -> Result<Rc<Self>> {
        let css = gtk::CssProvider::new();
        css.load_from_data(CSS.as_bytes())?;
        gtk::StyleContext::add_provider_for_screen(
            &gdk::Screen::default().context("no display")?,
            &css,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
        frame.window.style_context().add_class("chat");

        let top = row("tabs");
        let tabs: Vec<_> = SITES
            .iter()
            .map(|site| Tab {
                site,
                button: gtk::Button::with_label(site.name),
                page: RefCell::default(),
                calling: Cell::new(false),
                given: Cell::new(false),
                change: Cell::new(0),
            })
            .collect();
        for tab in &tabs {
            top.add(&tab.button);
        }
        let mute = gtk::Button::with_label("Mute");
        let hangup = gtk::Button::with_label("Hang up");
        top.pack_end(&hangup, false, false, 0);
        top.pack_end(&mute, false, false, 0);

        let prompt = gtk::Box::new(gtk::Orientation::Vertical, 8);
        prompt.style_context().add_class("prompt");
        prompt.style_context().add_class("row");
        let prompt_text = gtk::Label::new(None);
        prompt_text.set_line_wrap(true);
        prompt_text.set_xalign(0.0);
        let answers = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let allow = gtk::Button::with_label("Allow");
        let refuse = gtk::Button::with_label("Not now");
        answers.add(&allow);
        answers.add(&refuse);
        prompt.add(&prompt_text);
        prompt.add(&answers);

        let chooser = gtk::Box::new(gtk::Orientation::Vertical, 12);
        chooser.set_valign(gtk::Align::Center);
        chooser.set_border_width(24);
        chooser.add(&gtk::Label::new(Some("Pick a chat above.")));
        let note = gtk::Label::new(None);
        note.set_line_wrap(true);
        note.set_justify(gtk::Justification::Center);
        note.style_context().add_class("note");
        chooser.add(&note);
        let stack = gtk::Stack::new();
        stack.add(&chooser);

        let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
        column.add(&top);
        column.add(&prompt);
        column.pack_start(&stack, true, true, 0);
        let pointer_layer = gtk::DrawingArea::new();
        let layers = gtk::Overlay::new();
        layers.add(&column);
        layers.add_overlay(&pointer_layer);
        layers.set_overlay_pass_through(&pointer_layer, true);
        frame.window.add(&layers);
        layers.show_all();
        for hidden in [
            prompt.upcast_ref::<gtk::Widget>(),
            mute.upcast_ref(),
            hangup.upcast_ref(),
        ] {
            hidden.hide();
        }
        pointer_layer.hide();

        let streams = Arc::new(Streams::default());
        let (streams_changed, changed) = mpsc::channel();
        let minded = streams.clone();
        let (tell, mut told) = unbounded();
        std::thread::spawn(move || {
            mind_streams(&minded, &changed, |found| {
                let _ = tell.unbounded_send(found);
            });
        });
        let app = Rc::new(App {
            frame,
            storage,
            tabs,
            chosen: Cell::new(None),
            stack,
            note,
            prompt,
            prompt_text,
            allow,
            refuse,
            mute,
            hangup,
            asking: RefCell::default(),
            asked_for: RefCell::default(),
            asked_by: Cell::new(0),
            given_last: Cell::new(0),
            pointer: Cell::new(None),
            pointer_layer,
            muted: Cell::new(false),
            closed: Cell::new(false),
            locked: Cell::new(false),
            said: RefCell::default(),
            wants_keyboard: Cell::new(false),
            notice: RefCell::default(),
            streams,
            streams_changed,
            quiet: Cell::new(None),
            ending: Cell::new(false),
        });
        app.connect();
        let weak = Rc::downgrade(&app);
        glib::spawn_future_local(async move {
            while let Some(found) = told.next().await {
                let Some(app) = weak.upgrade() else { return };
                app.found_streams(found);
            }
        });
        Ok(app)
    }

    /// Runs with the app on a signal, as long as it is there.
    fn on<T>(self: &Rc<Self>, act: impl Fn(&Rc<App>) + 'static) -> impl Fn(&T) + 'static {
        let app = Rc::downgrade(self);
        move |_| {
            if let Some(app) = app.upgrade() {
                act(&app);
            }
        }
    }

    fn connect(self: &Rc<Self>) {
        for (number, tab) in self.tabs.iter().enumerate() {
            tab.button
                .connect_clicked(self.on(move |app| app.choose(number)));
        }
        self.mute
            .connect_clicked(self.on(|app| app.set_muted(!app.muted.get())));
        self.hangup
            .connect_clicked(self.on(|app| app.hang_up(true)));
        self.allow.connect_clicked(self.on(|app| app.answer(true)));
        self.refuse
            .connect_clicked(self.on(|app| app.answer(false)));

        let weak = Rc::downgrade(self);
        self.notice.replace(Some(Notice::new(move |action| {
            let Some(app) = weak.upgrade() else { return };
            match action {
                Action::Mute => app.set_muted(!app.muted.get()),
                Action::Hangup => app.hang_up(true),
            }
        })));
        let weak = Rc::downgrade(self);
        // The connections last as long as the process.
        std::mem::forget(lock::watch(move || {
            if let Some(app) = weak.upgrade() {
                app.lock();
            }
        }));

        let window = &self.frame.window;
        // A press of the mouse is the player coming here. Seen on its way
        // down, as the page keeps it.
        let press = gtk::GestureMultiPress::new(window);
        press.set_button(0);
        press.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        press.connect_pressed(move |_, _, _, _| {
            if let Some(app) = weak.upgrade().filter(|app| !app.frame.wants_focus()) {
                app.take_focus();
            }
        });
        std::mem::forget(press);
        // Escape is the way back to the bar. On the release, or the game
        // would get that.
        window.connect_key_press_event(|_, key| {
            if key.keyval() == gdk::keys::constants::Escape {
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        });
        let weak = Rc::downgrade(self);
        window.connect_key_release_event(move |_, key| {
            if key.keyval() != gdk::keys::constants::Escape {
                return glib::Propagation::Proceed;
            }
            if let Some(app) = weak.upgrade() {
                app.back();
            }
            glib::Propagation::Stop
        });
        window.connect_delete_event(|_, _| {
            send(&Event::CloseRequest);
            glib::Propagation::Stop
        });

        let weak = Rc::downgrade(self);
        self.pointer_layer.connect_draw(move |_, cr| {
            if let Some((x, y)) = weak.upgrade().and_then(|app| app.pointer.get()) {
                let _ = draw_pointer(cr, x, y);
            }
            glib::Propagation::Proceed
        });
        let weak = Rc::downgrade(self);
        glib::timeout_add_local(Duration::from_millis(400), move || {
            let Some(app) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if app.frame.lost_focus() {
                send(&Event::Blurred);
            }
            app.look_for_text_field();
            glib::ControlFlow::Continue
        });
    }

    pub fn set_output(&self, output: Option<Output>) {
        if let Some(output) = output {
            self.frame.set_output(&output);
        }
    }

    /// Why there are no calls on this system, if so.
    pub fn set_voice(&self, missing: Option<String>) {
        if let Some(reason) = missing {
            self.note.set_text(&format!("Messages only: {reason}."));
        }
    }

    pub fn command(self: &Rc<Self>, command: Command) {
        match command {
            Command::Hello { .. } => send(&Event::Error {
                code: "bad-command",
                detail: Some("hello came twice".into()),
            }),
            Command::Place {
                x,
                y,
                width,
                height,
                output,
            } => {
                self.set_output(output);
                self.frame.place(x, y, width, height);
                self.move_pointer(0.0, 0.0, self.pointer.get().is_some());
            }
            Command::Show => {
                self.locked.set(false);
                self.tell_notice(|notice| notice.set_game_gone(false));
                self.frame.show();
            }
            Command::Hide => self.hide(),
            Command::Focus { on: true } => self.take_focus(),
            Command::Focus { on: false } => self.frame.set_focus(false),
            Command::Nav { key } => self.nav(key),
            Command::Pointer { dx, dy } => self.move_pointer(dx, dy, true),
            Command::Click => self.click(),
            Command::Text { text } => self.type_text(&text),
            Command::Mute { on } => self.set_muted(on),
            Command::Hangup => self.hang_up(true),
            Command::Lock => self.lock(),
            Command::GameGone => {
                self.hide();
                self.tell_notice(|notice| notice.set_game_gone(true));
            }
            Command::Quit => self.quit(),
        }
    }

    fn tell_notice(&self, tell: impl Fn(&Rc<Notice>)) {
        if let Some(notice) = &*self.notice.borrow() {
            tell(notice);
        }
    }

    fn take_focus(&self) {
        self.frame.set_focus(true);
        // Said before the desktop has handed it over: the bar still holds the
        // keyboard, and lets go when it hears this.
        send(&Event::Focused);
        if let Some(page) = self.page() {
            page.top().grab_focus();
        }
    }

    fn hide(&self) {
        // Nobody can answer a question that is not on screen.
        self.answer(false);
        self.frame.hide();
        self.pointer.set(None);
        self.pointer_layer.hide();
        self.say_keyboard(false);
    }

    fn lock(&self) {
        self.locked.set(true);
        self.hide();
        if self.is_calling() {
            self.set_muted(true);
        }
    }

    fn quit(&self) {
        if self.ending.replace(true) {
            return;
        }
        self.answer(false);
        self.frame.hide();
        self.hang_up(false);
        self.tell_notice(|notice| notice.end());
        // WebKit's processes get the message, and write what they have.
        glib::timeout_add_local_once(Duration::from_millis(300), gtk::main_quit);
    }

    // The sites.

    fn page(&self) -> Option<Rc<Page>> {
        self.tabs[self.chosen.get()?].page.borrow().clone()
    }

    fn choose(self: &Rc<Self>, number: usize) {
        let tab = &self.tabs[number];
        if tab.page.borrow().is_none() {
            let directory = match self.storage.site(tab.site.id) {
                Ok(directory) => directory,
                Err(error) => {
                    return send(&Event::Error {
                        code: "storage",
                        detail: Some(format!("{error:#}")),
                    });
                }
            };
            let app = Rc::downgrade(self);
            let page = Page::new(tab.site, &directory, move |event| {
                if let Some(app) = app.upgrade() {
                    app.page_event(number, event);
                }
            });
            self.stack.add(&page.stack);
            page.open();
            tab.page.replace(Some(page));
        } else if self.chosen.get() == Some(number) && !tab.calling.get() {
            // Its own tab again: back to the start, also after an error.
            if let Some(page) = &*tab.page.borrow() {
                page.open();
            }
        }
        self.chosen.set(Some(number));
        for (other, tab) in self.tabs.iter().enumerate() {
            let style = tab.button.style_context();
            if other == number {
                style.add_class("chosen");
            } else {
                style.remove_class("chosen");
            }
        }
        if let Some(page) = self.page() {
            self.stack.set_visible_child(&page.stack);
            page.top().grab_focus();
        }
    }

    fn page_event(self: &Rc<Self>, number: usize, event: PageEvent) {
        let tab = &self.tabs[number];
        match event {
            PageEvent::Capture(state) => self.capture(number, state),
            PageEvent::AskMicrophone(request, origin) => self.ask(number, request, origin),
            PageEvent::Refused(address) => send(&Event::Error {
                code: "refused-address",
                detail: Some(address),
            }),
            PageEvent::Crashed => {
                self.answer(false);
                self.processes_ended(&[tab]);
                // The view is still telling us this, and must outlast it.
                let (stack, page) = (self.stack.clone(), tab.page.take());
                glib::idle_add_local_once(move || {
                    if let Some(page) = page {
                        stack.remove(&page.stack);
                    }
                });
                tab.button.style_context().remove_class("chosen");
                if self.chosen.get() == Some(number) {
                    self.chosen.set(None);
                }
                if !self.ending.get() {
                    send(&Event::Error {
                        code: "page-crashed",
                        detail: Some(tab.site.id.into()),
                    });
                }
            }
        }
    }

    // The microphone.

    fn ask(&self, number: usize, request: PermissionRequest, origin: String) {
        let seen = self.frame.is_shown() && !self.locked.get();
        // Hidden, a page only gets back what it is already using.
        if !seen && !self.tabs[number].calling.get() {
            return request.deny();
        }
        if self.storage.microphone_allowed(&origin) {
            return self.give_microphone(number, &request);
        }
        let other = !self.asking.borrow().is_empty() && *self.asked_for.borrow() != origin;
        if !seen || other {
            return request.deny();
        }
        self.prompt_text.set_text(&format!(
            "{origin} wants to use your microphone. Ferestre remembers a yes for this Player."
        ));
        self.asking.borrow_mut().push(request);
        self.asked_for.replace(origin);
        self.asked_by.set(number);
        self.prompt.show();
        self.refuse.grab_focus();
        // GTK marks the focus only after a key, and a controller has none.
        self.frame.window.set_focus_visible(true);
    }

    fn answer(&self, yes: bool) {
        let requests = self.asking.take();
        if requests.is_empty() {
            return;
        }
        if yes {
            if let Err(error) = self.storage.allow_microphone(&self.asked_for.borrow()) {
                // Then it is asked again next time.
                send(&Event::Error {
                    code: "storage",
                    detail: Some(format!("{error:#}")),
                });
            }
        }
        for request in requests {
            if yes {
                self.give_microphone(self.asked_by.get(), &request);
            } else {
                request.deny();
            }
        }
        self.prompt.hide();
        if let Some(page) = self.page() {
            page.top().grab_focus();
        }
    }

    fn give_microphone(&self, number: usize, request: &PermissionRequest) {
        let tab = &self.tabs[number];
        tab.given.set(true);
        self.given_last.set(number);
        self.streams.watch(true);
        let _ = self.streams_changed.send(());
        // WebKit may not have noticed that the page's last call is over, and
        // then does not say that another one starts.
        let page = tab.page.borrow().clone();
        if !tab.calling.get() && page.is_some_and(|page| page.has_microphone()) {
            self.begin_call(number);
        }
        if self.muted.get() && self.is_calling() {
            // Another stream would be open until the sound server is told, if
            // that does not remember the mute.
            self.close_microphone();
        }
        request.allow();
    }

    fn capture(self: &Rc<Self>, number: usize, state: MediaCaptureState) {
        let tab = &self.tabs[number];
        let change = tab.change.get() + 1;
        tab.change.set(change);
        if state == MediaCaptureState::None {
            if tab.calling.get() {
                let app = Rc::downgrade(self);
                glib::timeout_add_local_once(CALL_GAP, move || {
                    let Some(app) = app.upgrade() else { return };
                    let tab = &app.tabs[number];
                    if tab.change.get() == change {
                        app.lapse(tab);
                    }
                });
            }
            return;
        }
        self.begin_call(number);
        if self.muted.get() && state == MediaCaptureState::Active {
            // The page asked for the microphone again. It stays muted.
            self.keep_muted();
        }
    }

    /// Mutes a stream that is just starting. The sound server remembers the
    /// mute of the one before, as a rule, so this is to be sure.
    fn keep_muted(&self) {
        for _ in 0..4 {
            if self.closed.get() {
                break;
            }
            if self.streams.set(true) {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        self.close_microphone();
    }

    fn begin_call(&self, number: usize) {
        let tab = &self.tabs[number];
        tab.calling.set(true);
        tab.given.set(true);
        self.quiet.set(None);
        self.streams.watch(true);
        if self.locked.get() {
            self.muted.set(true);
        }
        if self.muted.get() != self.streams.muted() {
            self.streams.set(self.muted.get());
        }
        let _ = self.streams_changed.send(());
        self.refresh();
    }

    /// What the sound server says about our recording streams. WebKit does not
    /// always tell when a page lets go of the microphone, or takes it again.
    fn found_streams(&self, found: Option<usize>) {
        let calling = self.is_calling();
        match found {
            // WebKit's own mute closes the stream.
            Some(0) if calling && !self.closed.get() => {
                let since = self.quiet.get().unwrap_or_else(Instant::now);
                self.quiet.set(Some(since));
                if since.elapsed() >= CALL_GAP {
                    for tab in self.tabs.iter().filter(|tab| tab.calling.get()) {
                        self.lapse(tab);
                    }
                }
            }
            Some(1..) if !calling && !self.ending.get() => {
                let number = self.given_last.get();
                if self.tabs[number].given.get() {
                    self.begin_call(number);
                }
            }
            None if calling && self.muted.get() && !self.closed.get() => self.close_microphone(),
            _ => self.quiet.set(None),
        }
    }

    fn is_calling(&self) -> bool {
        self.tabs.iter().any(|tab| tab.calling.get())
    }

    fn set_muted(&self, on: bool) {
        if !self.is_calling() {
            return;
        }
        if !on {
            self.locked.set(false);
        }
        self.muted.set(on);
        if !self.streams.set(on) && on {
            self.close_microphone();
        }
        if !on && self.closed.replace(false) {
            self.tell_pages(false);
        }
        let _ = self.streams_changed.send(());
        self.refresh();
    }

    /// WebKit's own mute, which needs no sound server.
    fn close_microphone(&self) {
        self.closed.set(true);
        self.tell_pages(true);
    }

    fn tell_pages(&self, muted: bool) {
        for tab in self.tabs.iter().filter(|tab| tab.calling.get()) {
            if let Some(page) = &*tab.page.borrow() {
                page.set_muted(muted);
            }
        }
    }

    /// The page let go of the microphone. A mute stays for its next call: only
    /// the player ends it.
    fn lapse(&self, tab: &Tab) {
        tab.calling.set(false);
        tab.change.set(tab.change.get() + 1);
        self.quiet.set(None);
        self.refresh();
    }

    /// The processes of these pages were killed, and their calls and mutes are
    /// over with them.
    fn processes_ended(&self, tabs: &[&Tab]) {
        for tab in tabs {
            tab.calling.set(false);
            tab.given.set(false);
            tab.change.set(tab.change.get() + 1);
        }
        let given = self.tabs.iter().any(|tab| tab.given.get());
        // Without an answer from the sound server the next call starts muted.
        if !given && self.streams.let_go() {
            self.muted.set(false);
            self.closed.set(false);
        }
        self.streams.watch(given);
        self.quiet.set(None);
        self.refresh();
    }

    fn hang_up(&self, again: bool) {
        let ended: Vec<_> = self
            .tabs
            .iter()
            .filter(|tab| tab.calling.get() || !again)
            .collect();
        // First of all: a mute must not end before the page that recorded.
        for tab in &ended {
            // Its end can take the page out of the tab, so not borrowed.
            let page = tab.page.borrow().clone();
            if let Some(page) = page {
                page.hang_up(again);
            }
        }
        self.processes_ended(&ended);
    }

    /// Shows what is going on, here, to the bar and in the notification.
    fn refresh(&self) {
        let site = self
            .tabs
            .iter()
            .find(|tab| tab.calling.get())
            .map(|tab| tab.site);
        let muted = site.is_some() && self.muted.get();
        self.mute.set_visible(site.is_some());
        self.hangup.set_visible(site.is_some());
        self.mute.set_label(if muted { "Unmute" } else { "Mute" });
        let now = (site.map(|site| site.id), muted);
        if self.said.replace(now) != now {
            send(&Event::Call {
                site: now.0,
                state: if site.is_some() {
                    CallState::Active
                } else {
                    CallState::None
                },
                muted,
            });
        }
        let call = site.map(|site| Call {
            site: site.name,
            muted,
        });
        self.tell_notice(|notice| notice.set(call.clone()));
    }

    // The controller.

    fn nav(self: &Rc<Self>, key: Key) {
        let asking = !self.asking.borrow().is_empty();
        match key {
            Key::A => self.click(),
            Key::B => self.back(),
            Key::X => self.set_muted(!self.muted.get()),
            Key::Y => self.say_keyboard(!self.wants_keyboard.get()),
            Key::Lb | Key::Rb => {
                let count = self.tabs.len();
                let step = if key == Key::Rb { 1 } else { count - 1 };
                let next = self.chosen.get().map_or(0, |now| (now + step) % count);
                self.choose(next);
            }
            Key::Left if asking => self.allow.grab_focus(),
            Key::Right if asking => self.refuse.grab_focus(),
            Key::Up => self.wheel(gdk::ScrollDirection::Up),
            Key::Down => self.wheel(gdk::ScrollDirection::Down),
            Key::Left => self.wheel(gdk::ScrollDirection::Left),
            Key::Right => self.wheel(gdk::ScrollDirection::Right),
        }
    }

    /// B and Escape: closes what is on top, and in the end asks the bar to
    /// take over.
    fn back(&self) {
        if !self.asking.borrow().is_empty() {
            self.answer(false);
        } else if !self.page().is_some_and(|page| page.close_popup()) {
            send(&Event::CloseRequest);
        }
    }

    fn move_pointer(&self, dx: f64, dy: f64, show: bool) {
        if !show || !self.frame.is_shown() {
            return;
        }
        let (width, height) = self.frame.window.size();
        let (width, height) = (f64::from(width), f64::from(height));
        let (x, y) = self.pointer.get().unwrap_or((width / 2.0, height / 2.0));
        let to = (
            (x + dx).clamp(0.0, width - 1.0),
            (y + dy).clamp(0.0, height - 1.0),
        );
        self.pointer.set(Some(to));
        self.pointer_layer.show();
        self.pointer_layer.queue_draw();
        for button in self.buttons() {
            let style = button.style_context();
            if self.is_over(button, to) {
                style.add_class("over");
            } else {
                style.remove_class("over");
            }
        }
        if let Some((view, x, y)) = self.page_at(to) {
            input::motion(&view, x, y);
        }
    }

    fn buttons(&self) -> impl Iterator<Item = &gtk::Button> {
        let own = [&self.mute, &self.hangup, &self.allow, &self.refuse];
        self.tabs.iter().map(|tab| &tab.button).chain(own)
    }

    fn is_over(&self, widget: &impl IsA<gtk::Widget>, (x, y): (f64, f64)) -> bool {
        let widget = widget.as_ref();
        let inside = |(left, top): (i32, i32)| {
            let (dx, dy) = (x - f64::from(left), y - f64::from(top));
            dx >= 0.0
                && dy >= 0.0
                && dx < f64::from(widget.allocated_width())
                && dy < f64::from(widget.allocated_height())
        };
        widget.is_mapped()
            && widget
                .translate_coordinates(&self.frame.window, 0, 0)
                .is_some_and(inside)
    }

    /// The web view at a place in the window, and the place in it.
    fn page_at(&self, place: (f64, f64)) -> Option<(gtk::Widget, f64, f64)> {
        let view: gtk::Widget = self.page()?.top().upcast();
        if !self.is_over(&view, place) {
            return None;
        }
        let (left, top) = view.translate_coordinates(&self.frame.window, 0, 0)?;
        Some((view, place.0 - f64::from(left), place.1 - f64::from(top)))
    }

    fn click(&self) {
        let place = self.pointer.get();
        let button = self
            .buttons()
            .find(|button| place.is_some_and(|place| self.is_over(*button, place)))
            .cloned();
        if let Some(button) = button {
            button.clicked();
        } else if !self.asking.borrow().is_empty() {
            // Without a pointer on a button, the one left and right chose.
            let yes = self.allow.is_focus();
            self.answer(yes);
        } else if let Some((view, x, y)) = place.and_then(|place| self.page_at(place)) {
            view.grab_focus();
            input::click(&view, x, y);
        }
    }

    fn wheel(&self, direction: gdk::ScrollDirection) {
        let (width, height) = self.frame.window.size();
        let middle = (f64::from(width) / 2.0, f64::from(height) / 2.0);
        if let Some((view, x, y)) = self.page_at(self.pointer.get().unwrap_or(middle)) {
            input::wheel(&view, x, y, direction);
        }
    }

    fn type_text(&self, text: &str) {
        let Some(view) = self.page().map(|page| page.top()) else {
            return;
        };
        let mut run = String::new();
        let insert = |run: &mut String| {
            if !run.is_empty() {
                view.execute_editing_command_with_argument("InsertText", run);
                run.clear();
            }
        };
        for c in text.chars() {
            let key = match c {
                '\n' => gdk::keys::constants::Return,
                '\u{8}' => gdk::keys::constants::BackSpace,
                c if c.is_control() => continue,
                c => {
                    run.push(c);
                    continue;
                }
            };
            insert(&mut run);
            input::key(view.upcast_ref(), key);
        }
        insert(&mut run);
    }

    /// With a controller, the on-screen keyboard comes and goes with the text
    /// field the player is in.
    fn look_for_text_field(self: &Rc<Self>) {
        if self.pointer.get().is_none() || !self.frame.is_shown() {
            return;
        }
        let Some(page) = self.page() else { return };
        let app = Rc::downgrade(self);
        page::takes_text(&page.top(), move |can| {
            if let Some(app) = app.upgrade() {
                app.found_text_field(can);
            }
        });
    }

    fn found_text_field(&self, can: bool) {
        if self.frame.is_shown() {
            self.say_keyboard(can);
        }
    }

    fn say_keyboard(&self, on: bool) {
        if self.wants_keyboard.replace(on) != on {
            send(&Event::WantKeyboard { on });
        }
    }
}

/// An arrow with its tip at the place.
fn draw_pointer(cr: &gtk::cairo::Context, x: f64, y: f64) -> Result<(), gtk::cairo::Error> {
    cr.translate(x, y);
    cr.move_to(0.0, 0.0);
    for (x, y) in [
        (0.0, 19.0),
        (4.6, 14.8),
        (7.7, 21.8),
        (11.0, 20.4),
        (7.9, 13.5),
        (13.8, 13.2),
    ] {
        cr.line_to(x, y);
    }
    cr.close_path();
    cr.set_source_rgb(1.0, 1.0, 1.0);
    cr.fill_preserve()?;
    cr.set_line_width(1.4);
    cr.set_source_rgb(0.0, 0.0, 0.0);
    cr.stroke()
}
