//! How the window is to open, asked for on the command line: `--fullscreen`,
//! `--page library`, `--play ID`. A window that is open already does it instead
//! of a second one. The screen asked for here is for this time only: what the
//! person chose in the window stays saved.

use super::*;

const ACTION: &str = "start";

pub(crate) const HELP: &str = "\
Open Ferestre's window.

Usage: ferestre-gui [OPTIONS]      (or ferestre.AppImage [OPTIONS])

Options:
      --fullscreen   Open in full screen, the layout for a TV, a controller or a handheld
      --windowed     Open as a normal window
      --maximized    Open maximized
      --page <PAGE>  Open on a page: home, game-pass, library, installed, beyond-xbox,
                     updates, downloads, friends or settings
      --play <ID>    Play an installed game, by its product id
      --help         Print this text
      --version      Print the version

Full screen, windowed and maximized count for this time only. Without them the window
opens as you left it. If Ferestre is open already, its window does what is asked for.";

const PAGES: [(&str, Section); 9] = [
    ("home", Section::Home),
    ("game-pass", Section::GamePass),
    ("library", Section::Library),
    ("installed", Section::Installed),
    ("beyond-xbox", Section::Elsewhere),
    ("updates", Section::Updates),
    ("downloads", Section::Downloads),
    ("friends", Section::Friends),
    ("settings", Section::Runtime),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Screen {
    Full,
    Windowed,
    Maximized,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct Start {
    screen: Option<Screen>,
    page: Option<Section>,
    play: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Wanted {
    Window(Start),
    Help,
    Version,
}

/// What `args`, without the program's own name, ask for.
pub(crate) fn parse(args: &[String]) -> Result<Wanted, String> {
    let mut start = Start::default();
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let (name, mut value) = match arg.split_once('=') {
            Some((name, value)) => (name, Some(value.to_string())),
            None => (arg.as_str(), None),
        };
        let screen = match name {
            "--fullscreen" => Some(Screen::Full),
            "--windowed" => Some(Screen::Windowed),
            "--maximized" => Some(Screen::Maximized),
            _ => None,
        };
        if let Some(screen) = screen.filter(|_| value.is_none()) {
            if start.screen.replace(screen).is_some_and(|it| it != screen) {
                return Err("Choose one of --fullscreen, --windowed and --maximized.".into());
            }
            continue;
        }
        match name {
            "--help" | "-h" if value.is_none() => return Ok(Wanted::Help),
            "--version" | "-V" if value.is_none() => return Ok(Wanted::Version),
            "--page" | "--play" => {
                let value = value
                    .take()
                    .or_else(|| args.next().cloned())
                    .filter(|it| !it.is_empty() && !it.starts_with('-'))
                    .ok_or_else(|| format!("{name} needs a value."))?;
                if name == "--play" {
                    start.play = Some(value);
                    continue;
                }
                let page = PAGES.iter().find(|it| it.0 == value);
                let page = page.ok_or_else(|| {
                    let all: Vec<_> = PAGES.iter().map(|it| it.0).collect();
                    format!(
                        "There is no page {value}. The pages are {}.",
                        all.join(", ")
                    )
                })?;
                start.page = Some(page.1);
            }
            _ => return Err(format!("Unknown option {arg}. See --help.")),
        }
    }
    Ok(Wanted::Window(start))
}

thread_local! {
    /// What the window that is being built is to look like.
    static SCREEN: Cell<Option<Screen>> = const { Cell::new(None) };
    static FULL: Asked = const { Asked::new() };
    static MAXIMIZED: Asked = const { Asked::new() };
}

/// GTK and the compositor can report a change more than once, and back and forth.
const SETTLES: std::time::Duration = std::time::Duration::from_secs(2);

/// What was asked for from outside, and is not to be remembered as the person's.
struct Asked(Cell<Option<(bool, std::time::Instant)>>);

impl Asked {
    const fn new() -> Asked {
        Asked(Cell::new(None))
    }

    fn ask(&self, wanted: bool, is_now: bool) {
        if wanted != is_now {
            self.0.set(Some((wanted, std::time::Instant::now())));
        }
    }

    /// Whether the change to `now` was the person's. From then on all are.
    fn is_theirs(&self, now: bool) -> bool {
        let is_theirs = self
            .0
            .get()
            .is_none_or(|(wanted, at)| now != wanted && at.elapsed() >= SETTLES);
        if is_theirs {
            self.0.set(None);
        }
        is_theirs
    }
}

impl Start {
    /// Let the window built next open like this.
    pub fn is_next(&self) {
        SCREEN.set(self.screen);
    }

    fn args(&self) -> Vec<String> {
        let mut args = Vec::new();
        args.extend(self.screen.map(|it| {
            let name = match it {
                Screen::Full => "--fullscreen",
                Screen::Windowed => "--windowed",
                Screen::Maximized => "--maximized",
            };
            name.to_string()
        }));
        let page = self
            .page
            .and_then(|it| PAGES.iter().find(|(_, of)| *of == it));
        args.extend(page.map(|(name, _)| format!("--page={name}")));
        args
    }

    /// Have the open window do this.
    pub fn ask(&self, app: &adw::Application) {
        let args = self.args();
        if !args.is_empty() {
            app.activate_action(ACTION, Some(&args.to_variant()));
        }
        if let Some(id) = &self.play {
            play::ask(app, id);
        }
    }

    /// The rest of it, once the window built for it is there.
    pub fn ask_rest(mut self, app: &adw::Application) {
        self.screen = None;
        SCREEN.set(None);
        self.ask(app);
    }

    /// Hand this to a window that is open already. None when there is none, and
    /// this process has to be it.
    pub fn hand_over(&self, app: &adw::Application) -> Option<glib::ExitCode> {
        // Only a title, which windows from before these options take too.
        if let (Some(id), true) = (&self.play, self.args().is_empty()) {
            return play::hand_over(app, id);
        }
        if self.args().is_empty()
            || app.register(gio::Cancellable::NONE).is_err()
            || !app.is_remote()
        {
            return None;
        }
        if !app.has_action(ACTION) {
            // As after an update, which leaves the open window as it was.
            return Some(refuse(
                "The Ferestre that is open is too old for this. Close it and try again.",
            ));
        }
        self.ask(app);
        // Or this process ends before the message has left it.
        let sent = app
            .dbus_connection()
            .is_none_or(|bus| bus.flush_sync(gio::Cancellable::NONE).is_ok());
        Some(match sent {
            true => glib::ExitCode::SUCCESS,
            false => refuse("Ferestre does not answer."),
        })
    }
}

/// There may be no terminal, as with a shortcut.
pub(crate) fn refuse(why: &str) -> glib::ExitCode {
    eprintln!("!! {why}");
    ferestre_core::notify::desktop("Ferestre did not open", why);
    glib::ExitCode::FAILURE
}

/// Whether a new window is to be like this, if the command line says so.
pub(crate) fn opens(screen: Screen) -> Option<bool> {
    SCREEN.get().map(|it| it == screen)
}

/// Whether a change to or from full screen is to be remembered.
pub(crate) fn is_full_theirs(now: bool) -> bool {
    FULL.with(|it| it.is_theirs(now))
}

pub(crate) fn is_maximized_theirs(now: bool) -> bool {
    MAXIMIZED.with(|it| it.is_theirs(now))
}

/// Make the window like this for now.
pub(crate) fn show(window: &adw::ApplicationWindow, screen: Screen) {
    let full = screen == Screen::Full;
    // In full screen it does not matter, and is what comes after it.
    let maximized = match screen {
        Screen::Full => window.is_maximized(),
        _ => screen == Screen::Maximized,
    };
    FULL.with(|it| it.ask(full, window.is_fullscreen()));
    MAXIMIZED.with(|it| it.ask(maximized, window.is_maximized()));
    match maximized {
        true => window.maximize(),
        false => window.unmaximize(),
    }
    match full {
        true => window.fullscreen(),
        false => window.unfullscreen(),
    }
}

/// The window that is open, if there is one.
fn open_window(app: &adw::Application) -> Option<gtk::ApplicationWindow> {
    app.windows()
        .into_iter()
        .filter_map(|window| window.downcast::<gtk::ApplicationWindow>().ok())
        .find(|window| window.has_action(ACTION))
}

/// Bring the open window to the front. False when there is none.
pub(crate) fn bring_open(app: &adw::Application) -> bool {
    let Some(window) = open_window(app) else {
        return false;
    };
    let nothing_more = Vec::<String>::new().to_variant();
    gio::prelude::ActionGroupExt::activate_action(&window, ACTION, Some(&nothing_more));
    true
}

/// Offer the action to other processes.
pub(crate) fn offer(app: &adw::Application) {
    let action = gio::SimpleAction::new(ACTION, Some(glib::VariantTy::STRING_ARRAY));
    let app_of = app.downgrade();
    action.connect_activate(move |_, args| {
        if let Some(window) = app_of.upgrade().and_then(|app| open_window(&app)) {
            gio::prelude::ActionGroupExt::activate_action(&window, ACTION, args);
        }
    });
    app.add_action(&action);
}

/// Have this window carry it out.
pub(crate) fn install(ui: &Ui) {
    let action = gio::SimpleAction::new(ACTION, Some(glib::VariantTy::STRING_ARRAY));
    let ui_of = ui.clone();
    action.connect_activate(move |_, args| {
        let args = args.and_then(|it| it.get::<Vec<String>>());
        let Some(Ok(Wanted::Window(start))) = args.map(|it| parse(&it)) else {
            return;
        };
        if let Some(screen) = start.screen {
            show(&ui_of.window, screen);
        }
        if let Some(page) = start.page {
            select_section(&ui_of, page);
        }
        window_activation::present(&ui_of);
    });
    ui.window.add_action(&action);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(args: &[&str]) -> Result<Wanted, String> {
        parse(&args.iter().map(|it| it.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn options_say_how_the_window_opens() {
        assert_eq!(of(&[]), Ok(Wanted::Window(Start::default())));
        let all = Start {
            screen: Some(Screen::Full),
            page: Some(Section::Elsewhere),
            play: Some("9ZZNEXTGAME1".into()),
        };
        let expected = Ok(Wanted::Window(all));
        assert_eq!(
            of(&[
                "--fullscreen",
                "--page",
                "beyond-xbox",
                "--play",
                "9ZZNEXTGAME1"
            ]),
            expected
        );
        assert_eq!(
            of(&["--play=9ZZNEXTGAME1", "--page=beyond-xbox", "--fullscreen"]),
            expected
        );
        assert_eq!(of(&["--page", "home", "--help"]), Ok(Wanted::Help));
        assert_eq!(of(&["--version"]), Ok(Wanted::Version));
    }

    #[test]
    fn what_makes_no_sense_is_refused() {
        for wrong in [
            &["--fullscreen", "--windowed"][..],
            &["--fullscreen=yes"],
            &["--page"],
            &["--page", "nowhere"],
            &["--page", "--fullscreen"],
            &["--play"],
            &["--other"],
            &["library"],
        ] {
            assert!(of(wrong).is_err(), "{wrong:?}");
        }
        assert!(of(&["--fullscreen", "--fullscreen"]).is_ok());
    }

    #[test]
    fn an_open_window_is_told_the_same() {
        for (name, page) in PAGES {
            assert!(HELP.contains(name));
            for screen in [Screen::Full, Screen::Windowed, Screen::Maximized] {
                let start = Start {
                    screen: Some(screen),
                    page: Some(page),
                    play: None,
                };
                assert_eq!(parse(&start.args()), Ok(Wanted::Window(start)));
            }
        }
    }
}
