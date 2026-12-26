//! Everything together: the two tabs, the microphone question, calls, and
//! what the bar asks for.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::path::Path;
use std::rc::Rc;
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use ferestre_chat::calls::Calls;
use ferestre_chat::capture::Streams;
use ferestre_chat::gate::BEAT;
use ferestre_chat::locked::Signal;
use ferestre_chat::lockers;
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
/// How often to look for a screen locker, while a page has the microphone.
const LOCKER_LOOK: Duration = Duration::from_millis(500);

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
    /// Counts up with each change, for the timer that ends a call.
    change: Cell<u32>,
    /// Since when it has no recording stream, in a call.
    quiet: Cell<Option<Instant>>,
    /// How often in a row it recorded without a call.
    unseen: Cell<u32>,
    /// The player hung up. The site opens again and may go back into the call
    /// by itself, so a yes from before does not count once.
    hung_up: Cell<bool>,
}

/// The way of the microphone's sound to the pages.
pub struct Sound {
    /// False without a gate. Then no page gets the microphone.
    pub works: bool,
    pub streams: Arc<Streams>,
    /// Asks for a look at the streams.
    pub changed: mpsc::Sender<()>,
}

pub struct App {
    frame: Frame,
    storage: Storage,
    tabs: Vec<Tab>,
    chosen: Cell<Option<usize>>,
    /// The chooser and the sites.
    stack: gtk::Stack,
    note: gtk::Label,
    /// Why nobody hears the player in the page that is open.
    waiting: gtk::Label,
    /// A page went away by itself, until the player opens one.
    stopped: gtk::Label,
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
    pointer: Cell<Option<(f64, f64)>>,
    pointer_layer: gtk::DrawingArea,
    calls: RefCell<Calls>,
    /// The last call event sent.
    said: RefCell<(Option<&'static str>, bool)>,
    wants_keyboard: Cell<bool>,
    /// The player clicked in a page since they came into the chat.
    clicked: Cell<bool>,
    /// The last look found a screen locker.
    locker: Cell<bool>,
    notice: RefCell<Option<Rc<Notice>>>,
    sound: Sound,
    ending: Cell<bool>,
}

/// How many recording streams each page has. Nothing if that is not clear.
type Found = Option<Vec<usize>>;

/// Looks at the recording streams, away from the main loop, for as long as a
/// page could have one: often after a change, and now and then otherwise. Says
/// how many there are.
fn mind_streams(streams: &Streams, changed: &mpsc::Receiver<()>, tell: impl Fn(Found)) {
    // A new stream takes a moment to appear, and the sound server may have
    // remembered a mute from an earlier call.
    const OFTEN: u32 = 10;
    let mut ending = HashSet::new();
    while changed.recv().is_ok() {
        let mut looks = OFTEN;
        let mut found = None;
        loop {
            while changed.try_recv().is_ok() {
                looks = OFTEN;
            }
            let now = streams.look_again(&mut ending);
            if now.is_some() && now != found {
                // Perhaps the end of a call.
                looks = OFTEN;
                found.clone_from(&now);
            }
            tell(now);
            if looks == 0 && !streams.watched() {
                break;
            }
            let wait = if looks > 0 { 150 } else { 2000 };
            looks = looks.saturating_sub(1);
            match changed.recv_timeout(Duration::from_millis(wait)) {
                Ok(()) => looks = OFTEN,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            }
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
    pub fn new(
        frame: Frame,
        storage: Storage,
        sound: Sound,
        changed: mpsc::Receiver<()>,
    ) -> Result<Rc<Self>> {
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
                change: Cell::new(0),
                quiet: Cell::new(None),
                unseen: Cell::new(0),
                hung_up: Cell::new(false),
            })
            .collect();
        for tab in &tabs {
            top.add(&tab.button);
        }
        let mute = gtk::Button::with_label("Mute");
        let hangup = gtk::Button::with_label("Hang up");
        top.pack_end(&hangup, false, false, 0);
        top.pack_end(&mute, false, false, 0);

        let line = || {
            let line = gtk::Label::new(None);
            line.set_line_wrap(true);
            line.set_xalign(0.0);
            line.style_context().add_class("note");
            line.style_context().add_class("row");
            line
        };
        let (waiting, stopped) = (line(), line());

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
        let names: Vec<_> = SITES.iter().map(|site| site.name).collect();
        let which = format!("Press {} above to open it.", names.join(" or "));
        chooser.add(&gtk::Label::new(Some(&which)));
        let note = gtk::Label::new(None);
        note.set_line_wrap(true);
        note.set_justify(gtk::Justification::Center);
        note.style_context().add_class("note");
        chooser.add(&note);
        let stack = gtk::Stack::new();
        stack.add(&chooser);

        let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
        column.add(&top);
        column.add(&waiting);
        column.add(&stopped);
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
            waiting.upcast_ref::<gtk::Widget>(),
            stopped.upcast_ref(),
            prompt.upcast_ref(),
            mute.upcast_ref(),
            hangup.upcast_ref(),
        ] {
            hidden.hide();
        }
        pointer_layer.hide();

        let minded = sound.streams.clone();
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
            waiting,
            stopped,
            prompt,
            prompt_text,
            allow,
            refuse,
            mute,
            hangup,
            asking: RefCell::default(),
            asked_for: RefCell::default(),
            asked_by: Cell::new(0),
            pointer: Cell::new(None),
            pointer_layer,
            calls: RefCell::new(Calls::new(SITES.len())),
            said: RefCell::default(),
            wants_keyboard: Cell::new(false),
            clicked: Cell::new(false),
            locker: Cell::new(false),
            notice: RefCell::default(),
            sound,
            ending: Cell::new(false),
        });
        app.connect();
        let weak = Rc::downgrade(&app);
        glib::spawn_future_local(async move {
            while let Some(found) = told.next().await {
                let Some(app) = weak.upgrade() else { return };
                app.found_streams(found.as_deref());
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
            .connect_clicked(self.on(|app| app.set_muted(!app.is_muted())));
        self.hangup
            .connect_clicked(self.on(|app| app.hang_up(true)));
        self.allow.connect_clicked(self.on(|app| app.answer(true)));
        self.refuse
            .connect_clicked(self.on(|app| app.answer(false)));

        let weak = Rc::downgrade(self);
        self.notice.replace(Some(Notice::new(move |action| {
            let Some(app) = weak.upgrade() else { return };
            match action {
                Action::Pressed => app.pressed(),
                Action::Mute => app.set_muted(!app.is_muted()),
                Action::Hangup => app.hang_up(true),
            }
        })));
        let weak = Rc::downgrade(self);
        // The connections last as long as the process.
        std::mem::forget(lock::watch(move |signal| {
            if let Some(app) = weak.upgrade() {
                app.hear_of_lock(signal);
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
            let Some(app) = weak.upgrade() else { return };
            app.pressed();
            if !app.frame.wants_focus() {
                app.take_focus();
            }
        });
        std::mem::forget(press);
        // Escape is the way back to the bar. On the release, or the game
        // would get that. One that was pressed somewhere else has done its
        // work there, as in a list that it closed.
        let pressed = Rc::new(Cell::new(false));
        let release = pressed.clone();
        window.connect_key_press_event(move |_, key| {
            if key.keyval() != gdk::keys::constants::Escape {
                return glib::Propagation::Proceed;
            }
            pressed.set(true);
            glib::Propagation::Stop
        });
        let weak = Rc::downgrade(self);
        window.connect_key_release_event(move |_, key| {
            if key.keyval() != gdk::keys::constants::Escape {
                return glib::Propagation::Proceed;
            }
            if let Some(app) = weak.upgrade().filter(|_| release.take()) {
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
        let weak = Rc::downgrade(self);
        glib::timeout_add_local(BEAT, move || {
            let Some(app) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if app.sound.streams.gate.beat() {
                // The sound server's mute may have to go again.
                let _ = app.sound.changed.send(());
            }
            glib::ControlFlow::Continue
        });
        let weak = Rc::downgrade(self);
        glib::timeout_add_local(LOCKER_LOOK, move || {
            let Some(app) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            // One that was there goes on being looked for, call or not: only a
            // look that finds none says that the screen is free.
            if app.locker.get() || app.calls.borrow().any_given() {
                app.look_for_locker();
            }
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
                // The bar does not open behind a lock that it knows of.
                self.hear_of_lock(Signal::Asked(false));
                self.tell_notice(|notice| notice.set_game_gone(false));
                self.frame.show();
            }
            Command::Hide => self.hide(),
            Command::Focus { on: true } => self.take_focus(),
            Command::Focus { on: false } => self.frame.leave_to_bar(),
            Command::Nav { key } => self.nav(key),
            Command::Pointer { dx, dy } => self.move_pointer(dx, dy, true),
            Command::Click => self.click(),
            Command::Text { text } => self.type_text(&text),
            Command::Mute { on } => self.set_muted(on),
            Command::Hangup => self.hang_up(true),
            Command::Lock { on } => self.hear_of_lock(Signal::Asked(on)),
            Command::GameGone => {
                self.hide();
                self.tell_notice(|notice| notice.set_game_gone(true));
            }
            Command::GameBack => self.tell_notice(|notice| notice.set_game_gone(false)),
            Command::Repeat => {
                let (site, muted) = *self.said.borrow();
                say_call(site, muted);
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
        // Coming back to a page is not yet a wish to write there.
        self.clicked.set(false);
        self.say_keyboard(false);
        self.frame.set_focus(true);
        // Said before the desktop has handed it over: the bar still holds the
        // keyboard, and lets go when it hears this.
        send(&Event::Focused);
        if let Some(page) = self.page() {
            page.top().grab_focus();
        }
    }

    fn hide(&self) {
        // The bar may not know, as with a lock it did not hear of.
        if self.frame.wants_focus() {
            send(&Event::Blurred);
        }
        // Nobody can answer a question that is not on screen.
        self.answer(false);
        self.frame.hide();
        self.pointer.set(None);
        self.pointer_layer.hide();
        self.clicked.set(false);
        self.say_keyboard(false);
    }

    fn hear_of_lock(&self, signal: Signal) {
        self.calls.borrow_mut().hear(signal);
        self.settle();
        if signal.begins() {
            self.hide();
        }
    }

    /// For lockers that tell nobody. Also before a page hears anything, as
    /// without a call nobody has looked until then.
    fn look_for_locker(&self) {
        let there = lockers::is_there(Path::new("/proc"));
        if self.locker.replace(there) != there {
            self.hear_of_lock(Signal::Locker(there));
        }
    }

    /// Somebody pressed a real button in one of our windows, and so is in front
    /// of a screen that is not locked, whatever was said about that.
    fn pressed(&self) {
        // A locker may only have been starting, and then counts anew.
        self.locker.set(false);
        if self.calls.borrow().is_locked() {
            self.calls.borrow_mut().pressed();
            self.settle();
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
        } else if self.chosen.get() == Some(number) && !self.calls.borrow().is_calling(number) {
            // Its own tab again: back to the start, also after an error.
            if let Some(page) = &*tab.page.borrow() {
                page.open();
            }
        }
        self.chosen.set(Some(number));
        self.stopped.hide();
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
                let calling = self.calls.borrow().is_calling(number);
                self.stopped.set_text(&format!(
                    "{} stopped{}. Pick it above to open it again.",
                    tab.site.name,
                    if calling {
                        ", and the call is over"
                    } else {
                        ""
                    }
                ));
                self.stopped.show();
                self.answer(false);
                self.processes_ended(&[number]);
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
        self.look_for_locker();
        let seen = self.frame.is_shown() && !self.calls.borrow().is_locked();
        // Hidden, a page only gets back what it is already using.
        let calling = self.calls.borrow().is_calling(number);
        if !self.sound.works || !seen && !calling {
            return request.deny();
        }
        let hung_up = self.tabs[number].hung_up.get();
        if self.storage.microphone_allowed(&origin) && !hung_up {
            return self.give_microphone(number, &request);
        }
        let other = !self.asking.borrow().is_empty() && *self.asked_for.borrow() != origin;
        if !seen || other {
            return request.deny();
        }
        self.prompt_text.set_text(&if hung_up {
            format!("You hung up, and {origin} wants to use your microphone again.")
        } else {
            format!(
                "{origin} wants to use your microphone. Ferestre remembers a yes for this Player."
            )
        });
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
        self.tabs[number].hung_up.set(false);
        self.calls.borrow_mut().give(number);
        // WebKit may not have noticed that the page's last call is over, and
        // then does not say that another one starts.
        let calling = self.calls.borrow().is_calling(number);
        if !calling && self.has_microphone(number) {
            self.begin_call(number);
        }
        self.settle();
        request.allow();
    }

    /// WebKit's word for it, which can be out of date.
    fn has_microphone(&self, number: usize) -> bool {
        let page = self.tabs[number].page.borrow().clone();
        page.is_some_and(|page| page.has_microphone())
    }

    fn capture(self: &Rc<Self>, number: usize, state: MediaCaptureState) {
        let change = self.tabs[number].change.get() + 1;
        self.tabs[number].change.set(change);
        if state != MediaCaptureState::None {
            return self.begin_call(number);
        }
        if self.calls.borrow().is_calling(number) {
            let app = Rc::downgrade(self);
            glib::timeout_add_local_once(CALL_GAP, move || {
                let Some(app) = app.upgrade() else { return };
                if app.tabs[number].change.get() == change {
                    app.lapse(number);
                }
            });
        }
    }

    fn begin_call(&self, number: usize) {
        if !self.calls.borrow().is_calling(number) {
            // A page may take the microphone again without asking.
            self.look_for_locker();
        }
        self.calls.borrow_mut().begin(number);
        self.tabs[number].quiet.set(None);
        self.tabs[number].unseen.set(0);
        self.settle();
    }

    /// What the sound server says about each page's recording streams, or
    /// nothing if that is not clear. WebKit does not always tell when a page
    /// lets go of the microphone, or takes it again.
    fn found_streams(&self, found: Option<&[usize]>) {
        // Without an answer from the sound server the next call starts muted.
        if self.sound.streams.has_let_go() {
            self.calls.borrow_mut().forget_mute();
        }
        for (number, tab) in self.tabs.iter().enumerate() {
            let passing = self.sound.streams.gate.is_recording(number);
            let streams = found.map(|found| found[number]);
            if !self.calls.borrow().is_calling(number) {
                // Without its process there is nothing to show, but a stream of
                // it can still be there.
                let given = self.calls.borrow().was_given(number);
                let recording = given && streams.map_or(passing, |streams| streams > 0);
                let unseen = if recording { tab.unseen.get() + 1 } else { 0 };
                tab.unseen.set(unseen);
                if unseen >= 3 && !self.ending.get() {
                    self.begin_call(number);
                }
            } else if passing || streams != Some(0) {
                // A call that may be going on is one.
                tab.quiet.set(None);
            } else {
                let since = tab.quiet.get().unwrap_or_else(Instant::now);
                tab.quiet.set(Some(since));
                if since.elapsed() >= CALL_GAP {
                    self.lapse(number);
                }
            }
        }
    }

    fn is_calling(&self) -> bool {
        self.calls.borrow().shown().is_some()
    }

    fn is_muted(&self) -> bool {
        self.calls.borrow().muted()
    }

    fn set_muted(&self, on: bool) {
        // Without a call there is nothing that would show it.
        if !self.is_calling() {
            return;
        }
        if !on {
            self.look_for_locker();
        }
        if !self.calls.borrow_mut().set_muted(on) {
            return send(&Event::Error {
                code: "locked",
                detail: Some("the screen may be locked, so the microphone stays muted".into()),
            });
        }
        self.settle();
    }

    /// The page let go of the microphone. A mute stays for its next call: only
    /// the player ends it.
    fn lapse(&self, number: usize) {
        self.calls.borrow_mut().lapse(number);
        self.forget_timers(number);
        self.settle();
    }

    /// What was timed about this tab's call belongs to one that is over.
    fn forget_timers(&self, number: usize) {
        let tab = &self.tabs[number];
        tab.change.set(tab.change.get() + 1);
        tab.quiet.set(None);
    }

    /// The processes of these pages were killed, and their calls and mutes are
    /// over with them.
    fn processes_ended(&self, numbers: &[usize]) {
        self.calls.borrow_mut().ended(numbers);
        for number in numbers {
            self.forget_timers(*number);
        }
        if self.is_muted() && !self.calls.borrow().any_given() {
            self.sound.streams.let_go();
        }
        self.settle();
    }

    /// Ends every page that was given the microphone, whether or not it is
    /// known to use it, or all of them if it is not `again`.
    fn hang_up(&self, again: bool) {
        self.sound.streams.gate.open_for(None);
        let ended: Vec<_> = (0..self.tabs.len())
            .filter(|number| !again || self.calls.borrow().was_given(*number))
            .collect();
        // First of all: a mute must not end before the page that recorded.
        for number in &ended {
            // Its end can take the page out of the tab, so not borrowed.
            let page = self.tabs[*number].page.borrow().clone();
            if let Some(page) = page {
                page.hang_up(again);
            }
            self.tabs[*number].hung_up.set(true);
        }
        self.processes_ended(&ended);
    }

    /// Follows every change to the calls: the gate first, then the sound
    /// server, and then what the player is shown.
    fn settle(&self) {
        let heard_by = self.calls.borrow().heard_by();
        let heard_by = heard_by.filter(|_| !self.ending.get());
        self.sound.streams.gate.open_for(heard_by);
        self.sound.streams.watch(self.calls.borrow().any_given());
        let _ = self.sound.changed.send(());
        self.refresh();
    }

    /// Shows what is going on, here, to the bar and in the notification.
    fn refresh(&self) {
        let (shown, waiting, locked) = {
            let calls = self.calls.borrow();
            let waiting = calls.waiting().first().copied();
            (calls.shown(), waiting, calls.is_locked())
        };
        let site = shown.map(|number| self.tabs[number].site);
        let muted = site.is_some() && self.is_muted();
        if let (Some(site), Some(other)) = (site, waiting) {
            self.waiting.set_text(&format!(
                "{} is in a call too, but hears nothing until the call on {} is over. \
                 Hang up ends both.",
                self.tabs[other].site.name, site.name
            ));
        }
        self.waiting.set_visible(waiting.is_some());
        self.mute.set_visible(site.is_some());
        self.hangup.set_visible(site.is_some());
        self.mute.set_label(if muted { "Unmute" } else { "Mute" });
        let now = (site.map(|site| site.id), muted);
        if self.said.replace(now) != now {
            say_call(now.0, muted);
        }
        let call = site.map(|site| Call {
            site: site.name,
            muted,
            locked,
        });
        self.tell_notice(|notice| notice.set(call.clone()));
    }

    // The controller.

    fn nav(self: &Rc<Self>, key: Key) {
        let asking = !self.asking.borrow().is_empty();
        match key {
            Key::A => self.click(),
            Key::B => self.back(),
            Key::X => self.set_muted(!self.is_muted()),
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
        if self.frame.close_list() {
            // That was on top of everything.
        } else if !self.asking.borrow().is_empty() {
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
            self.clicked.set(true);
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
    /// field that the player clicked on.
    fn look_for_text_field(self: &Rc<Self>) {
        if !self.clicked.get() || !self.frame.is_shown() {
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
        if self.clicked.get() && self.frame.is_shown() {
            self.say_keyboard(can);
        }
    }

    fn say_keyboard(&self, on: bool) {
        if self.wants_keyboard.replace(on) != on {
            send(&Event::WantKeyboard { on });
        }
    }
}

fn say_call(site: Option<&'static str>, muted: bool) {
    let state = match site {
        Some(_) => CallState::Active,
        None => CallState::None,
    };
    send(&Event::Call { site, state, muted });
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
