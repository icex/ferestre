//! A trailer in the pictures of a game's page: its preview with a play button,
//! and the video in the same place once the player asks for it.
//!
//! `trailer_player` plays it, in a process of its own that is there only while
//! a trailer is. One plays at a time, and it ends when its page is not shown
//! any more, when the window is hidden and when a game starts.
use super::*;
use crate::trailer_player::{self, Ask, Failure, Going, Said};
use ferestre_core::client_deps;
use ferestre_core::trailers::Trailer;
use futures_channel::mpsc;
use futures_util::StreamExt;
use std::io::Write;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::rc::Weak;
use std::time::Duration;

const PLAY: &str = "media-playback-start-symbolic";
const PAUSE: &str = "media-playback-pause-symbolic";
/// How long the controls stay after the last movement.
const STAY: Duration = Duration::from_secs(3);
/// How far the buttons beside play go.
const STEP: f64 = 10_000.0;

thread_local! {
    /// The one that plays, or has something to say.
    static CURRENT: RefCell<Weak<View>> = const { RefCell::new(Weak::new()) };
    /// The pages that are there, to say in all of them that nothing plays here.
    static VIEWS: RefCell<Vec<Weak<View>>> = const { RefCell::new(Vec::new()) };
    static MUTED: Cell<bool> = const { Cell::new(false) };
    /// This system cannot play them: they open in the browser.
    static UNABLE: Cell<bool> = const { Cell::new(false) };
    /// Where the page says what is missing.
    static NOTE: glib::WeakRef<gtk::Label> = glib::WeakRef::new();
}

/// End the trailer that plays, if one does.
pub(super) fn stop() {
    let current = CURRENT.with(|c| c.take());
    if let Some(view) = current.upgrade() {
        view.stop();
    }
}

/// See whether trailers can be played here, and say in `note` what is missing
/// if not. Nothing is fetched for this.
pub(super) fn check(note: &gtk::Label) {
    NOTE.with(|shown| shown.set(Some(note)));
    let (send, receive) = futures_channel::oneshot::channel();
    let started = std::thread::Builder::new()
        .name("trailers".into())
        .spawn(move || {
            let able = command().and_then(|mut command| {
                command
                    .arg(trailer_player::CHECK)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .status()
            });
            let _ = send.send(able.is_ok_and(|status| status.success()));
        });
    if started.is_err() {
        return;
    }
    glib::spawn_future_local(async move {
        let Ok(able) = receive.await else { return };
        found(able);
    });
}

/// Say in every page whether trailers can be played here.
fn found(able: bool) {
    UNABLE.set(!able);
    if let Some(note) = NOTE.with(glib::WeakRef::upgrade) {
        note.set_label(&how_to_play());
        note.set_visible(!able);
    }
    for view in views() {
        view.dress();
    }
}

/// Let only the play button of the picture that is shown be reached: a
/// carousel keeps the others where a controller and the Tab key find them.
pub(super) fn reach(carousel: &adw::Carousel) {
    let shown = carousel.position().round() as u32;
    let shown = (shown < carousel.n_pages()).then(|| carousel.nth_page(shown));
    for view in views() {
        let slot = view.slot.upgrade().map(|slot| slot.upcast::<gtk::Widget>());
        view.play.set_sensitive(slot == shown);
    }
}

fn views() -> Vec<Rc<View>> {
    VIEWS.with(|all| {
        all.borrow_mut().retain(|view| view.strong_count() > 0);
        all.borrow().iter().filter_map(Weak::upgrade).collect()
    })
}

/// The sentence for a system that cannot play a trailer.
fn how_to_play() -> String {
    let family = client_deps::family(
        &client_deps::os_release_path(),
        &client_deps::ostree_marker_path(),
    );
    let command = family.and_then(|f| f.install_command(f.video_packages()?));
    match command {
        Some(command) => {
            format!("Trailers open in your browser until this is installed: {command}")
        }
        None => "Trailers open in your browser, because this system has no GStreamer with H.264 \
                 and AAC."
            .into(),
    }
}

fn command() -> std::io::Result<Command> {
    let mut command = Command::new(std::env::current_exe()?);
    command.arg(trailer_player::ARGUMENT);
    let (name, order) = trailer_player::DECODERS;
    if std::env::var_os(name).is_none() {
        command.env(name, order);
    }
    // GLib takes an empty one for a proxy without an address, and fails.
    for name in ["http_proxy", "https_proxy", "ftp_proxy", "all_proxy"] {
        for name in [name.to_string(), name.to_uppercase()] {
            if std::env::var_os(&name).is_some_and(|value| value.is_empty()) {
                command.env_remove(name);
            }
        }
    }
    Ok(command)
}

/// What the player said last, until the window has seen it.
#[derive(Default)]
struct Latest {
    frame: Option<(u32, u32, Vec<u8>)>,
    at: Option<(u64, u64, Going)>,
    end: Option<Option<Failure>>,
}

/// The player's process, which goes with this.
struct Process {
    child: Arc<Mutex<Child>>,
    ask: ChildStdin,
}

impl Drop for Process {
    fn drop(&mut self) {
        // Its thread waits for it.
        let _ = self.child.lock().unwrap_or_else(|e| e.into_inner()).kill();
    }
}

impl Process {
    fn start(
        url: &str,
        height: u32,
    ) -> std::io::Result<(Process, Arc<Mutex<Latest>>, mpsc::UnboundedReceiver<()>)> {
        let mut child = command()?
            .arg(height.to_string())
            .arg(url)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let (ask, mut said) = (child.stdin.take().unwrap(), child.stdout.take().unwrap());
        let child = Arc::new(Mutex::new(child));
        let latest = Arc::new(Mutex::new(Latest::default()));
        let (wake, woken) = mpsc::unbounded();
        let process = Process {
            child: child.clone(),
            ask,
        };
        let shared = latest.clone();
        std::thread::Builder::new()
            .name("trailer".into())
            .spawn(move || {
                loop {
                    let next = Said::read(&mut said);
                    let mut latest = shared.lock().unwrap_or_else(|e| e.into_inner());
                    let first =
                        latest.frame.is_none() && latest.at.is_none() && latest.end.is_none();
                    match next {
                        Some(Said::Frame(w, h, pixels)) => latest.frame = Some((w, h, pixels)),
                        Some(Said::At(position, length, going)) => {
                            latest.at = Some((position, length, going))
                        }
                        Some(Said::Ended) => latest.end = Some(None),
                        Some(Said::Failed(why)) => latest.end = Some(Some(why)),
                        None => {
                            // Gone without a word: it crashed.
                            latest.end.get_or_insert(Some(Failure::Unable));
                        }
                    }
                    let over = latest.end.is_some();
                    drop(latest);
                    if first && wake.unbounded_send(()).is_err() || over {
                        break;
                    }
                }
                let mut child = child.lock().unwrap_or_else(|e| e.into_inner());
                let _ = child.kill();
                let _ = child.wait();
            })?;
        Ok((process, latest, woken))
    }
}

/// One trailer. Its page holds it, and everything it does holds it weakly.
struct View {
    trailer: Trailer,
    store: String,
    /// The page in the carousel.
    slot: glib::WeakRef<gtk::Box>,
    /// What moves between the page and the full view.
    stage: gtk::Overlay,
    screen: gtk::Picture,
    play: gtk::Button,
    foot: gtk::Box,
    /// On the picture, as the note below it may be out of sight.
    elsewhere: gtk::Label,
    controls: gtk::Box,
    toggle: gtk::Button,
    seek: gtk::Scale,
    clock: gtk::Label,
    mute: gtk::Button,
    full: gtk::Button,
    message: gtk::Box,
    spinner: gtk::Spinner,
    words: gtk::Label,
    again: gtk::Button,
    process: RefCell<Option<Process>>,
    window: RefCell<Option<gtk::Window>>,
    /// The window whose hiding ends it.
    watched: RefCell<Option<(gtk::Window, glib::SignalHandlerId)>>,
    going: Cell<Going>,
    /// The slider moves because the trailer did, and not the player's hand.
    telling: Cell<bool>,
    /// Where the player is sent, until the hand rests.
    sending: RefCell<Option<glib::SourceId>>,
    hiding: RefCell<Option<glib::SourceId>>,
}

/// A page for `trailer`, with its preview if that could be fetched.
pub(super) fn page(trailer: &Trailer, store: &str, preview: Option<&Path>) -> gtk::Box {
    let slot = gtk::Box::builder()
        .hexpand(true)
        .css_classes(["trailer"])
        .build();
    let picture = |fit| {
        gtk::Picture::builder()
            .can_shrink(true)
            .content_fit(fit)
            .hexpand(true)
            .vexpand(true)
            .build()
    };
    let still = picture(gtk::ContentFit::Cover);
    still.set_alternative_text(Some(&format!("Preview of the trailer {}", trailer.caption)));
    if let Some(path) = preview {
        textures::set_picture(&still, path, textures::Size::Hero);
    }
    let screen = picture(gtk::ContentFit::Contain);
    screen.add_css_class("trailer");
    screen.set_alternative_text(Some(&trailer.caption));
    screen.set_visible(false);

    let play = gtk::Button::builder()
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .css_classes(["osd", "circular", "trailer-play"])
        .build();
    let foot = gtk::Box::builder()
        .valign(gtk::Align::End)
        .can_target(false)
        .css_classes(["trailer-foot"])
        .build();
    let caption = gtk::Label::builder()
        .label(&trailer.caption)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .hexpand(true)
        .xalign(0.0)
        .css_classes(["heading"])
        .build();
    foot.append(&caption);
    let elsewhere = gtk::Label::builder()
        .label("Opens in your browser")
        .margin_start(18)
        .visible(false)
        .build();
    foot.append(&elsewhere);

    let button = |icon: &str, label: &str| {
        let button = gtk::Button::builder()
            .valign(gtk::Align::Center)
            .css_classes(["flat", "circular"])
            .build();
        name(&button, icon, label);
        button
    };
    let toggle = button(PAUSE, "Pause");
    let back = button("media-seek-backward-symbolic", "Back 10 seconds");
    let ahead = button("media-seek-forward-symbolic", "Forward 10 seconds");
    let mute = button("audio-volume-high-symbolic", "Mute");
    let full = button("view-fullscreen-symbolic", "Full view");
    let seek = gtk::Scale::builder()
        .adjustment(&gtk::Adjustment::new(0.0, 0.0, 1.0, 5_000.0, STEP, 0.0))
        .hexpand(true)
        .width_request(60)
        .build();
    seek.update_property(&[gtk::accessible::Property::Label("Position in the trailer")]);
    // The wheel scrolls the page, also here.
    for control in seek.observe_controllers().iter::<glib::Object>().flatten() {
        if let Some(wheel) = control.downcast_ref::<gtk::EventControllerScroll>() {
            wheel.set_propagation_phase(gtk::PropagationPhase::None);
        }
    }
    let clock = gtk::Label::builder()
        .css_classes(["caption", "numeric"])
        .build();
    let controls = gtk::Box::builder()
        .spacing(2)
        .valign(gtk::Align::End)
        .visible(false)
        .css_classes(["trailer-controls"])
        .build();
    let parts: [&gtk::Widget; 7] = [
        toggle.upcast_ref(),
        back.upcast_ref(),
        ahead.upcast_ref(),
        seek.upcast_ref(),
        clock.upcast_ref(),
        mute.upcast_ref(),
        full.upcast_ref(),
    ];
    for part in parts {
        controls.append(part);
    }

    let spinner = gtk::Spinner::builder()
        .width_request(32)
        .height_request(32)
        .build();
    let words = gtk::Label::builder()
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .max_width_chars(46)
        .justify(gtk::Justification::Center)
        .build();
    let again = gtk::Button::with_label("Try again");
    let browser = gtk::Button::with_label("Open Store page");
    let choices = gtk::Box::builder()
        .spacing(10)
        .halign(gtk::Align::Center)
        .build();
    choices.append(&again);
    choices.append(&browser);
    let message = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        // Between the carousel's own buttons.
        .margin_start(56)
        .margin_end(56)
        .visible(false)
        .css_classes(["trailer-message"])
        .build();
    message.append(&spinner);
    message.append(&words);
    message.append(&choices);

    let stage = gtk::Overlay::builder()
        .child(&still)
        .hexpand(true)
        .vexpand(true)
        .build();
    stage.add_overlay(&screen);
    stage.add_overlay(&foot);
    stage.add_overlay(&play);
    stage.add_overlay(&controls);
    stage.add_overlay(&message);
    slot.append(&stage);

    let view = Rc::new(View {
        trailer: trailer.clone(),
        store: store.to_string(),
        slot: slot.downgrade(),
        stage,
        screen,
        play,
        foot,
        elsewhere,
        controls,
        toggle,
        seek,
        clock,
        mute,
        full,
        message,
        spinner,
        words,
        again,
        process: RefCell::default(),
        window: RefCell::default(),
        watched: RefCell::default(),
        going: Cell::new(Going::Loading),
        telling: Cell::new(false),
        sending: RefCell::default(),
        hiding: RefCell::default(),
    });
    view.dress();
    let on = |button: &gtk::Button, act: fn(&Rc<View>)| {
        let weak = Rc::downgrade(&view);
        button.connect_clicked(move |_| {
            if let Some(view) = weak.upgrade() {
                act(&view);
            }
        });
    };
    on(&view.play, View::start);
    on(&view.again, View::start);
    on(&browser, |view| {
        open_link(&view.stage, &view.store);
        view.pause();
    });
    on(&view.toggle, View::toggle);
    on(&back, |view| view.go(view.seek.value() - STEP));
    on(&ahead, |view| view.go(view.seek.value() + STEP));
    on(&view.mute, |view| {
        MUTED.set(!MUTED.get());
        view.ask(Ask::Mute(MUTED.get()));
        view.show_mute();
        view.reveal();
    });
    on(&view.full, |view| {
        if view.window.borrow().is_some() {
            view.back_to_page();
        } else {
            view.enter_full();
        }
    });
    for control in [&view.toggle, &back, &ahead, &view.mute, &view.full] {
        let weak = Rc::downgrade(&view);
        control.connect_has_focus_notify(move |_| reveal(&weak));
    }
    let weak = Rc::downgrade(&view);
    view.seek.connect_has_focus_notify(move |_| reveal(&weak));
    let weak = Rc::downgrade(&view);
    // The value and not `change-value`, which a screen reader does not send.
    view.seek.connect_value_changed(move |seek| {
        if let Some(view) = weak.upgrade().filter(|view| !view.telling.get()) {
            view.go(seek.value());
        }
    });
    let click = gtk::GestureClick::new();
    let weak = Rc::downgrade(&view);
    click.connect_released(move |_, presses, _, _| {
        if let Some(view) = weak.upgrade().filter(|_| presses == 1) {
            view.toggle();
        }
    });
    view.screen.add_controller(click);
    // GTK also reports motion when nothing but the picture moved.
    let motion = gtk::EventControllerMotion::new();
    let at = Cell::new((0.0, 0.0));
    let weak = Rc::downgrade(&view);
    motion.connect_motion(move |_, x, y| {
        if at.replace((x, y)) != (x, y) {
            reveal(&weak);
        }
    });
    view.stage.add_controller(motion);
    // Whatever has the focus, and before it: Enter is there for the buttons.
    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    let weak = Rc::downgrade(&view);
    keys.connect_key_pressed(move |_, key, _, _| {
        let space = matches!(key, gdk::Key::space | gdk::Key::KP_Space);
        match weak.upgrade() {
            Some(view) if space && view.process.borrow().is_some() && !view.asks() => {
                view.toggle();
                glib::Propagation::Stop
            }
            _ => glib::Propagation::Proceed,
        }
    });
    view.stage.add_controller(keys);

    VIEWS.with(|all| all.borrow_mut().push(Rc::downgrade(&view)));
    // This holds the trailer for as long as its page is there.
    slot.connect_unmap(move |_| view.stop());
    slot
}

fn reveal(view: &Weak<View>) {
    if let Some(view) = view.upgrade() {
        view.reveal();
    }
}

fn name(button: &gtk::Button, icon: &str, label: &str) {
    button.set_icon_name(icon);
    button.set_tooltip_text(Some(label));
    button.update_property(&[gtk::accessible::Property::Label(label)]);
}

fn minutes(milliseconds: f64) -> String {
    let seconds = (milliseconds / 1000.0) as u64;
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

/// The size to ask for: 720 lines are enough for the page, and 1080 for one
/// on a screen with small points.
fn lines(points: i32) -> u32 {
    if points > 1400 {
        1080
    } else {
        720
    }
}

impl View {
    /// The play button, for a system that can play and for one that cannot.
    fn dress(&self) {
        let caption = &self.trailer.caption;
        if UNABLE.get() {
            name(
                &self.play,
                "adw-external-link-symbolic",
                &format!("Watch on the Store page: {caption}"),
            );
        } else {
            name(&self.play, PLAY, &format!("Play trailer: {caption}"));
        }
        self.elsewhere.set_visible(UNABLE.get());
    }

    /// Whether the message has buttons to choose from.
    fn asks(&self) -> bool {
        let choices = self.message.last_child();
        self.message.is_visible() && choices.is_some_and(|choices| choices.is_visible())
    }

    fn start(self: &Rc<Self>) {
        if UNABLE.get() {
            open_link(&self.stage, &self.store);
            return;
        }
        // Another one, or what is left of this one.
        stop();
        CURRENT.with(|c| *c.borrow_mut() = Rc::downgrade(self));
        let points = self.stage.width() * self.stage.scale_factor();
        let started = Process::start(&self.trailer.manifest, lines(points));
        let (process, latest, mut woken) = match started {
            Ok(started) => started,
            Err(error) => {
                eprintln!("!! trailer: {error}");
                self.fail(Failure::Unable);
                return;
            }
        };
        *self.process.borrow_mut() = Some(process);
        if MUTED.get() {
            self.ask(Ask::Mute(true));
        }
        self.show_mute();
        self.going.set(Going::Loading);
        self.screen.set_paintable(gdk::Paintable::NONE);
        self.tell(0.0, 1.0);
        self.clock.set_label("0:00");
        self.controls.set_visible(true);
        self.toggle.grab_focus();
        self.play.set_visible(false);
        self.foot.set_visible(false);
        self.show_going();
        self.watch();
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            while woken.next().await.is_some() {
                let Some(view) = weak.upgrade() else { return };
                let news = std::mem::take(&mut *latest.lock().unwrap_or_else(|e| e.into_inner()));
                view.show(news);
            }
        });
    }

    fn show(self: &Rc<Self>, news: Latest) {
        // What was under way when it was stopped.
        if self.process.borrow().is_none() {
            return;
        }
        if let Some((width, height, pixels)) = news.frame {
            let texture = gdk::MemoryTexture::new(
                width as i32,
                height as i32,
                gdk::MemoryFormat::B8g8r8a8Premultiplied,
                &glib::Bytes::from_owned(pixels),
                width as usize * 4,
            );
            self.screen.set_paintable(Some(&texture));
            self.screen.set_visible(true);
        }
        if let Some((position, length, going)) = news.at {
            // Not while the player's hand is on it.
            if self.sending.borrow().is_none() && length > 0 {
                self.tell(position as f64, length as f64);
                self.show_clock();
            }
            if self.going.replace(going) != going {
                self.show_going();
            }
        }
        match news.end {
            Some(Some(failure)) => self.fail(failure),
            Some(None) => self.stop(),
            None => {}
        }
    }

    fn tell(&self, at: f64, length: f64) {
        self.telling.set(true);
        self.seek.set_range(0.0, length);
        self.seek.set_value(at);
        self.telling.set(false);
    }

    fn show_clock(&self) {
        let length = self.seek.adjustment().upper();
        self.clock.set_label(&format!(
            "{} / {}",
            minutes(self.seek.value()),
            minutes(length)
        ));
    }

    fn show_going(self: &Rc<Self>) {
        let going = self.going.get();
        if going == Going::Paused {
            name(&self.toggle, PLAY, "Play");
        } else {
            name(&self.toggle, PAUSE, "Pause");
        }
        let waits = matches!(going, Going::Loading | Going::Slow);
        self.spinner.set_visible(waits);
        self.spinner.set_spinning(waits);
        self.again.set_visible(false);
        let slow = going == Going::Slow;
        self.words.set_visible(slow);
        self.words
            .set_label("The trailer is slow to load. You can wait, or watch it in your browser.");
        if let Some(choices) = self.message.last_child() {
            choices.set_visible(slow);
        }
        self.message.set_visible(waits);
        self.reveal();
    }

    fn show_mute(&self) {
        if MUTED.get() {
            name(&self.mute, "audio-volume-muted-symbolic", "Unmute");
        } else {
            name(&self.mute, "audio-volume-high-symbolic", "Mute");
        }
    }

    fn fail(self: &Rc<Self>, failure: Failure) {
        let was_full = self.end();
        CURRENT.with(|c| *c.borrow_mut() = Rc::downgrade(self));
        self.spinner.set_visible(false);
        self.words.set_visible(true);
        // What a system lacks is said below the pictures already.
        self.words.set_label(match failure {
            Failure::Unreachable => {
                "The trailer could not be loaded. Check your internet connection, or watch it \
                 on the Store page."
            }
            Failure::Undecoded => {
                "This system has no working decoder for the trailer. You can watch it on the \
                 Store page. What to install is below the pictures."
            }
            Failure::Unable => {
                "The trailer could not be played. You can watch it on the Store page."
            }
        });
        let undecoded = failure == Failure::Undecoded;
        if undecoded {
            found(false);
        }
        self.again.set_visible(!undecoded);
        if let Some(choices) = self.message.last_child() {
            choices.set_visible(true);
        }
        self.message.set_visible(true);
        // Before what had it goes: see `stop`.
        if !was_full {
            self.message.child_focus(gtk::DirectionType::TabForward);
        }
        self.play.set_visible(false);
        self.foot.set_visible(false);
        self.controls.set_visible(false);
        if was_full {
            self.focus_again();
        }
    }

    /// Back to the preview.
    fn stop(&self) {
        let was_full = self.end();
        self.play.set_visible(true);
        self.foot.set_visible(true);
        // The focus goes before what has it: GTK keeps a widget that is hidden
        // with it while its page goes as well, and all of the page with it.
        if let Some(root) = self.stage.root() {
            if root.focus().is_some_and(|f| f.is_ancestor(&self.stage))
                && !(self.play.is_mapped() && self.play.grab_focus())
            {
                root.set_focus(gtk::Widget::NONE);
            }
        }
        self.controls.set_visible(false);
        self.message.set_visible(false);
        if was_full {
            self.focus_again();
        }
    }

    /// End the player and let go of everything it needed. Whether it was in
    /// full view.
    fn end(&self) -> bool {
        self.process.take();
        for source in [self.sending.take(), self.hiding.take()]
            .into_iter()
            .flatten()
        {
            source.remove();
        }
        self.spinner.set_spinning(false);
        self.still(false);
        let was_full = self.leave_full();
        if let Some((window, handler)) = self.watched.take() {
            window.disconnect(handler);
        }
        self.screen.set_visible(false);
        self.screen.set_paintable(gdk::Paintable::NONE);
        was_full
    }

    fn ask(&self, what: Ask) {
        if let Some(process) = self.process.borrow_mut().as_mut() {
            // One that has gone says so itself.
            let _ = process.ask.write_all(what.line().as_bytes());
        }
    }

    fn toggle(self: &Rc<Self>) {
        if self.going.get() == Going::Paused {
            self.going.set(Going::Loading);
            self.ask(Ask::Play);
        } else {
            self.pause();
        }
        self.show_going();
    }

    fn pause(self: &Rc<Self>) {
        if self.process.borrow().is_some() {
            self.going.set(Going::Paused);
            self.ask(Ask::Pause);
            self.show_going();
        }
    }

    /// Go to this many milliseconds, once no other place is asked for.
    fn go(self: &Rc<Self>, to: f64) {
        let last = self.seek.adjustment().upper();
        let to = to.clamp(0.0, (last - 500.0).max(0.0));
        self.tell(to, last);
        self.show_clock();
        self.reveal();
        let weak = Rc::downgrade(self);
        let send = glib::timeout_add_local_once(Duration::from_millis(150), move || {
            if let Some(view) = weak.upgrade() {
                view.sending.take();
                view.ask(Ask::Seek(view.seek.value() as u64));
            }
        });
        if let Some(before) = self.sending.replace(Some(send)) {
            before.remove();
        }
    }

    /// Without the controls, which then are not there for the pointer either.
    fn still(&self, on: bool) {
        self.controls.set_can_target(!on);
        if on {
            self.stage.add_css_class("trailer-still");
        } else {
            self.stage.remove_css_class("trailer-still");
        }
        self.stage.set_cursor_from_name(on.then_some("none"));
    }

    /// Show the controls, and hide them again while it plays.
    fn reveal(self: &Rc<Self>) {
        self.still(false);
        if let Some(before) = self.hiding.take() {
            before.remove();
        }
        if self.process.borrow().is_none() || self.going.get() != Going::Playing {
            return;
        }
        let weak = Rc::downgrade(self);
        let hide = glib::timeout_add_local_once(STAY, move || {
            if let Some(view) = weak.upgrade() {
                view.hiding.take();
                view.still(true);
            }
        });
        *self.hiding.borrow_mut() = Some(hide);
    }

    /// End it when the window it is in is hidden: minimized, on another
    /// desktop, or behind a locked screen.
    fn watch(self: &Rc<Self>) {
        if let Some((window, handler)) = self.watched.take() {
            window.disconnect(handler);
        }
        let Some(window) = self.stage.root().and_downcast::<gtk::Window>() else {
            return;
        };
        let weak = Rc::downgrade(self);
        // GTK 4.12 and newer; without it, only what unmaps the page counts.
        let handler = window.connect_notify_local(Some("suspended"), move |window, _| {
            if window.property::<bool>("suspended") {
                if let Some(view) = weak.upgrade() {
                    view.stop();
                }
            }
        });
        *self.watched.borrow_mut() = Some((window, handler));
    }

    fn enter_full(self: &Rc<Self>) {
        // It ended while the button was on its way down.
        if self.process.borrow().is_none() {
            return;
        }
        let (Some(slot), Some(parent)) = (
            self.slot.upgrade(),
            self.stage.root().and_downcast::<gtk::Window>(),
        ) else {
            return;
        };
        slot.remove(&self.stage);
        let window = gtk::Window::builder()
            .title(&self.trailer.caption)
            .transient_for(&parent)
            .modal(true)
            .decorated(false)
            .default_width(parent.width())
            .default_height(parent.height())
            .css_classes(["trailer"])
            .child(&self.stage)
            .build();
        let keys = gtk::EventControllerKey::new();
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, _| {
            let leave = matches!(key, gdk::Key::Escape | gdk::Key::F11 | gdk::Key::f);
            if let Some(view) = weak.upgrade().filter(|_| leave) {
                view.back_to_page();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        window.add_controller(keys);
        let weak = Rc::downgrade(self);
        window.connect_close_request(move |_| {
            if let Some(view) = weak.upgrade() {
                view.back_to_page();
            }
            glib::Propagation::Proceed
        });
        name(&self.full, "view-restore-symbolic", "Leave full view");
        // Before it is shown: what ends the trailer meanwhile closes it.
        *self.window.borrow_mut() = Some(window.clone());
        window.fullscreen();
        window.present();
        // Once it is there: a window that opens chooses its own focus.
        let weak = self.full.downgrade();
        glib::idle_add_local_once(move || {
            if let Some(full) = weak.upgrade() {
                full.grab_focus();
            }
        });
        self.watch();
    }

    fn back_to_page(self: &Rc<Self>) {
        if self.leave_full() {
            self.focus_again();
        }
        self.watch();
    }

    /// Put the focus on what the trailer has for it now that it is back in its
    /// page, once it has its place there: the page scrolls to what gets it.
    fn focus_again(&self) {
        let (full, play, message) = (&self.full, &self.play, &self.message);
        let (full, play, message) = (full.downgrade(), play.downgrade(), message.downgrade());
        let frames = Cell::new(0);
        self.stage.add_tick_callback(move |_, _| {
            // The first comes before the page is laid out.
            if frames.replace(frames.get() + 1) < 2 {
                return glib::ControlFlow::Continue;
            }
            let (Some(full), Some(play), Some(message)) =
                (full.upgrade(), play.upgrade(), message.upgrade())
            else {
                return glib::ControlFlow::Break;
            };
            if full.is_mapped() {
                full.grab_focus();
            } else if play.is_mapped() {
                play.grab_focus();
            } else if message.is_mapped() {
                message.child_focus(gtk::DirectionType::TabForward);
            }
            glib::ControlFlow::Break
        });
    }

    /// Whether it was in full view.
    fn leave_full(&self) -> bool {
        let Some(window) = self.window.take() else {
            return false;
        };
        window.set_child(gtk::Widget::NONE);
        name(&self.full, "view-fullscreen-symbolic", "Full view");
        if let Some((window, handler)) = self.watched.take() {
            window.disconnect(handler);
        }
        if let Some(slot) = self.slot.upgrade() {
            slot.append(&self.stage);
        }
        window.destroy();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_read_like_a_clock() {
        assert_eq!(minutes(0.0), "0:00");
        assert_eq!(minutes(71_833.0), "1:11");
        assert_eq!(minutes(3_605_000.0), "60:05");
    }

    #[test]
    fn no_more_is_asked_for_than_the_page_shows() {
        assert_eq!(lines(300), 720);
        assert_eq!(lines(792), 720);
        assert_eq!(lines(1584), 1080);
        assert_eq!(lines(7000), 1080);
    }
}
