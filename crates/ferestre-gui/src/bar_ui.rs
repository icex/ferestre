//! Settings, "In-game bar": the switch, what opens the bar, and why it cannot
//! be used on this desktop when it cannot. Also the one notification that says
//! that the bar is there, and what becomes of its chat when an account signs
//! out.

use super::*;
use ferestre_core::bar::desktop::Desktop;
use ferestre_core::bar::trigger::{Button, ChatEnd, Shortcut, ShortcutState};
use ferestre_core::bar::{chat, sign_out, social, xbox_page};
use ferestre_core::paths::Paths;
use ferestre_core::settings;

/// The choices for the controller, in [`Button::ALL`]'s order.
const BUTTONS: [&str; 4] = ["Xbox or PS", "View + Menu", "Both sticks", "None"];
/// The switch's name on the page.
const SWITCH: &str = "in-game-bar-switch";
/// In `window.json`: the notification has been shown.
const ANNOUNCED: &str = "in_game_bar_announced";

thread_local! {
    /// The shortcut is being agreed on with the desktop.
    static ASKING: Cell<bool> = const { Cell::new(false) };
    /// The desktop may have opened its settings for the shortcut since.
    static ELSEWHERE: Cell<bool> = const { Cell::new(false) };
    /// Keys typed but not applied yet: the page is rebuilt on every redraw.
    static KEYS_DRAFT: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Whether the compositor this window is on offers layer-shell, from the
/// registry GTK already has. The function is looked up, since a GTK built
/// without Wayland does not have it.
fn has_layer_shell() -> bool {
    let Some(display) = gdk::Display::default() else {
        return false;
    };
    if display.type_().name() != "GdkWaylandDisplay" {
        return false;
    }
    type Query =
        unsafe extern "C" fn(*mut gdk::ffi::GdkDisplay, *const libc::c_char) -> glib::ffi::gboolean;
    // Safety: the name and the signature are gdkwayland.h's, and the display
    // is a Wayland one.
    unsafe {
        let query = libc::dlsym(
            libc::RTLD_DEFAULT,
            c"gdk_wayland_display_query_registry".as_ptr(),
        );
        if query.is_null() {
            return false;
        }
        let query: Query = std::mem::transmute(query);
        query(display.as_ptr(), c"zwlr_layer_shell_v1".as_ptr()) != 0
    }
}

fn desktop(paths: &Paths) -> Desktop {
    Desktop::of_session(paths, has_layer_shell())
}

/// The first time a window starts where the bar works: say that it is there,
/// how to open it and where to turn it off.
pub(crate) fn announce(ui: &Ui) {
    let Some(paths) = ui.model.borrow().paths.clone() else {
        return;
    };
    let config = paths.config_dir();
    if handheld::read_preference(ui, ANNOUNCED) == Some(true)
        || !settings::in_game_bar(config).unwrap_or(false)
        || desktop(&paths).problem().is_some()
        // Rather never than with every start.
        || handheld::save_preference(ui, ANNOUNCED, true).is_err()
    {
        return;
    }
    let button = settings::in_game_bar_button(config).unwrap_or_default();
    let keys = if ferestre_trigger::chooses_keys() {
        settings::in_game_bar_shortcut(config)
            .ok()
            .map(|keys| keys.to_string())
    } else {
        ferestre_trigger::state(paths.state_dir()).and_then(|state| state.keys)
    };
    let news = adw::Toast::builder()
        .title(announcement(button, keys.as_deref()))
        .use_markup(false)
        .button_label("Settings")
        .timeout(20)
        .build();
    news.connect_button_clicked(glib::clone!(
        #[strong]
        ui,
        move |_| {
            select_section(&ui, Section::Runtime);
            // The page is longer than the window: the focus brings the switch
            // into view.
            GtkWindowExt::set_focus(&ui.window, None::<&gtk::Widget>);
            refocus(&ui, Some(SWITCH.into()), true);
        }
    ));
    ui.toasts.add_toast(news);
}

/// `keys` are those that open the bar already.
fn announcement(button: Button, keys: Option<&str>) -> String {
    let pad = match button {
        Button::Xbox => "the Xbox or PS button",
        Button::ViewMenu => "View + Menu",
        Button::Sticks => "both sticks",
        Button::Off => "",
    };
    let how = match (pad, keys) {
        ("", None) => "Set up a keyboard shortcut to open it in a game.".into(),
        ("", Some(keys)) => format!("Press {keys} in a game."),
        (pad, None) => format!("Press {pad} in a game, or set up a keyboard shortcut."),
        (pad, Some(keys)) => format!("Press {pad} or {keys} in a game."),
    };
    format!("New: the in-game bar (experimental). {how}")
}

/// What to bind by hand: this Ferestre, by a path that stays.
fn command(paths: &Paths, cli: &Path) -> String {
    let program = paths
        .var("APPIMAGE")
        .map_or_else(|| cli.to_string_lossy().into_owned(), str::to_string);
    let plain = |c: char| c.is_ascii_alphanumeric() || "/._-+".contains(c);
    if program.chars().all(plain) {
        format!("{program} bar toggle")
    } else {
        format!("'{}' bar toggle", program.replace('\'', r"'\''"))
    }
}

/// The line under "Keyboard shortcut".
fn shortcut_line(state: Option<&ShortcutState>, asking: bool) -> String {
    match state {
        _ if asking => "Waiting for the desktop…".into(),
        Some(ShortcutState {
            keys: Some(keys), ..
        }) => keys.clone(),
        Some(ShortcutState {
            problem: Some(problem),
            ..
        }) => problem.clone(),
        _ => "Not set up yet".into(),
    }
}

fn dirs(paths: &Paths) -> ferestre_trigger::Dirs {
    ferestre_trigger::Dirs {
        runtime: paths.var("XDG_RUNTIME_DIR").unwrap_or_default().into(),
        config: paths.config_dir().into(),
        state: paths.state_dir().into(),
    }
}

/// The window is active again, perhaps after the desktop's settings.
pub(crate) fn is_back(ui: &Ui) {
    if ASKING.get() || !ELSEWHERE.replace(false) {
        return;
    }
    let Some(dirs) = ui.model.borrow().paths.as_ref().map(dirs) else {
        return;
    };
    let ui = ui.clone();
    glib::spawn_future_local(async move {
        ferestre_trigger::look_again(&dirs).await;
        render(&ui);
    });
}

/// Agree on the shortcut with the desktop, then show what came of it.
fn ask_for_shortcut(ui: &Ui, paths: &Paths) {
    if ASKING.replace(true) {
        return;
    }
    let ui = ui.clone();
    let dirs = dirs(paths);
    glib::spawn_future_local(async move {
        match settings::in_game_bar_shortcut(&dirs.config) {
            Ok(keys) => {
                ferestre_trigger::set_up(&keys, &dirs, "").await;
            }
            Err(error) => ui.toasts.add_toast(toast(format!("{error:#}"))),
        }
        ASKING.set(false);
        ELSEWHERE.set(true);
        render(&ui);
    });
}

fn saved(ui: &Ui, result: anyhow::Result<()>) -> bool {
    if let Err(error) = &result {
        ui.toasts
            .add_toast(toast(format!("Could not save the setting: {error:#}")));
    }
    result.is_ok()
}

fn suffix_button(label: &str) -> gtk::Button {
    gtk::Button::builder()
        .label(label)
        .valign(gtk::Align::Center)
        .build()
}

pub(crate) fn settings_group(ui: &Ui, paths: &Paths) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder()
        .title("In-game bar (experimental)")
        .build();
    let config = paths.config_dir().to_path_buf();
    let on = settings::in_game_bar(&config);
    let button = settings::in_game_bar_button(&config);
    let keys = settings::in_game_bar_shortcut(&config);
    // Said in place: this group is rebuilt with every redraw.
    let unreadable = [
        on.as_ref().err(),
        button.as_ref().err(),
        keys.as_ref().err(),
    ];
    if let Some(error) = unreadable.into_iter().flatten().next() {
        let row = plain_row("Could not read settings", Some(&format!("{error:#}")));
        row.add_css_class("error");
        group.add(&row);
    }
    let (on, button) = (on.unwrap_or(false), button.unwrap_or_default());
    let problem = desktop(paths).problem();

    let switch = adw::SwitchRow::builder()
        .title("In-game bar")
        .subtitle(problem.unwrap_or(
            "Open a panel over the game with the controller or a shortcut. For games started \
             from now on, but not those that Steam or Epic starts",
        ))
        .subtitle_lines(3)
        .active(on)
        .build();
    switch.set_widget_name(SWITCH);
    group.add(&switch);

    let state = ferestre_trigger::state(paths.state_dir());
    let line = shortcut_line(state.as_ref(), ASKING.get());
    let shortcut: gtk::Widget = if ferestre_trigger::chooses_keys() {
        shortcut_entry(
            ui,
            paths,
            &keys.map_or_else(|_| line.clone(), |k| k.to_string()),
        )
        .upcast()
    } else {
        let row = plain_row("Keyboard shortcut", Some(&line));
        row.set_subtitle_lines(3);
        let has_keys = state.is_some_and(|state| state.keys.is_some());
        let ask = suffix_button(if has_keys { "Change…" } else { "Set up…" });
        ask.set_tooltip_text(Some("Your desktop decides the keys"));
        ask.set_sensitive(!ASKING.get());
        ask.connect_clicked(glib::clone!(
            #[strong]
            ui,
            #[strong]
            paths,
            move |_| {
                ask_for_shortcut(&ui, &paths);
                render(&ui);
            }
        ));
        row.add_suffix(&ask);
        row.upcast()
    };
    group.add(&shortcut);
    if ferestre_trigger::chooses_keys() {
        if let Some(problem) = ferestre_trigger::state(paths.state_dir()).and_then(|s| s.problem) {
            let row = plain_row("The shortcut does not work", Some(&problem));
            row.set_subtitle_lines(3);
            group.add(&row);
        }
    }

    let command = command(paths, &cli_binary());
    let by_hand = plain_row("Command for a shortcut of your own", Some(&command));
    let copy = suffix_button("Copy");
    copy.connect_clicked(glib::clone!(
        #[strong]
        ui,
        move |_| {
            ui.window.clipboard().set_text(&command);
            ui.toasts.add_toast(toast("Command copied"));
        }
    ));
    by_hand.add_suffix(&copy);
    group.add(&by_hand);

    let controller = adw::ComboRow::builder()
        .title("Controller button")
        .subtitle("Choose another one if Steam takes the Xbox button")
        .subtitle_lines(3)
        .model(&gtk::StringList::new(&BUTTONS))
        .selected(
            Button::ALL
                .iter()
                .position(|b| *b == button)
                .unwrap_or_default() as u32,
        )
        .build();
    controller.connect_selected_notify(glib::clone!(
        #[strong]
        ui,
        #[strong]
        config,
        move |row| {
            if let Some(button) = Button::ALL.get(row.selected() as usize) {
                saved(&ui, settings::set_in_game_bar_button(&config, *button));
            }
        }
    ));
    group.add(&controller);

    let depend: Vec<gtk::Widget> = vec![shortcut, by_hand.upcast(), controller.upcast()];
    for row in &depend {
        row.set_sensitive(on);
    }
    switch.connect_active_notify(glib::clone!(
        #[strong]
        ui,
        #[strong]
        paths,
        move |row| {
            let on = row.is_active();
            if !saved(&ui, settings::set_in_game_bar(&config, on)) {
                return;
            }
            for row in &depend {
                row.set_sensitive(on);
            }
            if !on {
                end_chat(&ui, &paths);
            }
        }
    ));
    group
}

/// The bar was turned off. A game that runs keeps it, but no call goes on in
/// it.
fn end_chat(ui: &Ui, paths: &Paths) {
    let Some(runtime) = runtime_dir(paths) else {
        return;
    };
    let ui = ui.clone();
    glib::spawn_future_local(async move {
        let ended = gio::spawn_blocking(move || chat::end(&runtime, ChatEnd::TurnedOff)).await;
        if let Ok(Err(error)) = ended {
            ui.toasts.add_toast(toast(format!(
                "The in-game bar did not close Discord: {error}"
            )));
        }
    });
}

fn runtime_dir(paths: &Paths) -> Option<PathBuf> {
    let dir = PathBuf::from(paths.var("XDG_RUNTIME_DIR")?);
    dir.is_absolute().then_some(dir)
}

/// Before an account signs out: ends its chat in the bar, with a call in it,
/// and deletes what that kept for it, its lists and the pictures. `None` is an
/// account the window cannot name yet, but the client may. Without a name
/// everybody's lists go, and the chat of games without a Player: an older
/// client has no names for any. Give what this returns to [`sign_out_ended`]
/// once the client is done, and the client's command to [`SigningOut::share`].
pub(crate) async fn forget_player(ui: &Ui, client: &Path, player: Option<String>) -> SigningOut {
    let leaving = friends_ui::signs_out(ui, player.clone());
    let Some(paths) = ui.model.borrow().paths.clone() else {
        return SigningOut {
            leaving,
            player,
            for_bar: None,
        };
    };
    let client = client.to_path_buf();
    let known = player.clone();
    let forgotten = gio::spawn_blocking(move || {
        let named = match player {
            Some(player) => Ok(Some(player)),
            None => fetch_profiles(&client).map(|profiles| profiles.default_profile),
        };
        let player = named.as_ref().ok().cloned().flatten();
        let runtime = runtime_dir(&paths);
        // First: a game may start at any time.
        let begun = (runtime.as_deref())
            .map(|dir| sign_out::SigningOut::begin(dir, player.as_deref()))
            .transpose();
        let for_bar = begun.unwrap_or_else(|error| {
            eprintln!("the in-game bar was not told of the sign-out: {error}");
            None
        });
        let chat = chat::forget(runtime.as_deref(), &chat::program(), player.as_deref());
        let others = match named {
            Err(error) if chat::has_players(paths.state_dir()) => {
                eprintln!("which account signs out is not known: {error:#}");
                Err("the client did not say which account it is".into())
            }
            _ => Ok(()),
        };
        let lists = forget_lists(&paths, player.as_deref());
        (vec![lists, chat, others], player, for_bar)
    })
    .await;
    let (forgotten, player, for_bar) = forgotten.unwrap_or((Vec::new(), known, None));
    say_what_is_left(ui, forgotten);
    SigningOut {
        leaving,
        player,
        for_bar,
    }
}

/// An account that signs out.
pub(crate) struct SigningOut {
    leaving: friends_ui::Leaving,
    /// As the client named it, if the window could not.
    player: Option<String>,
    for_bar: Option<sign_out::SigningOut>,
}

impl SigningOut {
    /// For the client that does it: the bar then waits for it even if this
    /// window is closed.
    pub(crate) fn share(&self, client: &mut std::process::Command) {
        if let Some(for_bar) = &self.for_bar {
            for_bar.share(client);
        }
    }
}

/// The client has signed the account out, or could not. What was written for it
/// until then goes too, and only then may the Friends page and the bar follow it
/// again.
pub(crate) async fn sign_out_ended(ui: &Ui, signing_out: SigningOut, is_out: bool) {
    let SigningOut {
        leaving,
        player,
        for_bar,
    } = signing_out;
    let paths = ui.model.borrow().paths.clone();
    if let Some(paths) = paths.filter(|_| is_out) {
        let left = gio::spawn_blocking(move || forget_lists(&paths, player.as_deref())).await;
        say_what_is_left(ui, left);
    }
    if let Some(for_bar) = for_bar {
        for_bar.end();
    }
    drop(leaving);
}

/// The account's lists, the pictures, and the folder of Xbox's page.
fn forget_lists(paths: &Paths, player: Option<&str>) -> Result<(), String> {
    social::forget(paths.cache_dir(), player);
    xbox_page::forget(paths.state_dir(), player)
}

fn say_what_is_left(ui: &Ui, forgotten: impl IntoIterator<Item = Result<(), String>>) {
    for why in forgotten.into_iter().filter_map(Result::err) {
        ui.toasts.add_toast(toast(format!(
            "Some sign-ins of this account were not deleted: {why}"
        )));
    }
}

/// On X11 the keys are typed here.
fn shortcut_entry(ui: &Ui, paths: &Paths, saved_keys: &str) -> adw::EntryRow {
    let entry = adw::EntryRow::builder()
        .title("Keyboard shortcut")
        .show_apply_button(true)
        .build();
    let draft = KEYS_DRAFT.with_borrow(Clone::clone);
    entry.set_text(draft.as_deref().unwrap_or(saved_keys));
    let before = saved_keys.to_string();
    entry.connect_changed(move |entry| {
        let text = entry.text().to_string();
        KEYS_DRAFT.set((text != before).then_some(text));
    });
    entry.connect_apply(glib::clone!(
        #[strong]
        ui,
        #[strong]
        paths,
        move |entry| {
            let Some(keys) = Shortcut::parse(&entry.text()) else {
                ui.toasts.add_toast(toast(
                    "Type a key with Ctrl, Alt or Super, such as Super+Shift+G, or a function key",
                ));
                return;
            };
            if saved(
                &ui,
                settings::set_in_game_bar_shortcut(paths.config_dir(), &keys),
            ) {
                KEYS_DRAFT.set(None);
                ask_for_shortcut(&ui, &paths);
            }
        }
    ));
    entry
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(vars: &[(&str, &str)]) -> Paths {
        let env = ferestre_core::paths::Env::from_map(
            [("HOME", "/home/someone")].iter().chain(vars).copied(),
        );
        Paths::resolve(&env).unwrap()
    }

    #[test]
    fn the_command_names_this_ferestre_and_survives_a_shell() {
        let cli = Path::new("/usr/bin/ferestre");
        assert_eq!(command(&paths(&[]), cli), "/usr/bin/ferestre bar toggle");
        assert_eq!(
            command(
                &paths(&[("APPIMAGE", "/home/a/My Apps/it's.AppImage")]),
                cli
            ),
            r"'/home/a/My Apps/it'\''s.AppImage' bar toggle"
        );
    }

    #[test]
    fn the_shortcut_line_says_what_there_is() {
        let state = |keys: Option<&str>, problem: Option<&str>| ShortcutState {
            keys: keys.map(str::to_string),
            problem: problem.map(str::to_string),
        };
        assert_eq!(shortcut_line(None, false), "Not set up yet");
        assert_eq!(
            shortcut_line(Some(&state(Some("Meta+G"), None)), false),
            "Meta+G"
        );
        assert_eq!(shortcut_line(Some(&state(None, Some("No."))), false), "No.");
        assert!(shortcut_line(None, true).starts_with("Waiting"));
    }

    #[test]
    fn the_notification_says_what_opens_the_bar() {
        let says = |button, keys| announcement(button, keys);
        assert_eq!(
            says(Button::Xbox, None),
            "New: the in-game bar (experimental). Press the Xbox or PS button in a game, or set \
             up a keyboard shortcut."
        );
        assert!(says(Button::ViewMenu, Some("Meta+G"))
            .ends_with("Press View + Menu or Meta+G in a game."));
        assert!(says(Button::Off, Some("Meta+G")).ends_with("Press Meta+G in a game."));
        assert!(
            says(Button::Off, None).ends_with("Set up a keyboard shortcut to open it in a game.")
        );
    }

    #[test]
    fn every_button_has_a_name() {
        assert_eq!(BUTTONS.len(), Button::ALL.len());
        assert_eq!(BUTTONS[0], "Xbox or PS");
        assert_eq!(Button::ALL[0], Button::default());
    }
}
