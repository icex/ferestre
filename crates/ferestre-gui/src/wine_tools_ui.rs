//! "Wine tools" in Edit launch settings: Wine's own settings and winetricks for
//! the game's Wine prefix.
//!
//! `ferestre wine-config` and `ferestre winetricks` do the work, and hold the
//! prefix for as long as the tool is open. They go on when this page or the
//! window closes. What they use is what is saved: a runtime or a prefix that
//! was only looked at must not change a prefix.
use super::*;
use ferestre_core::client_deps;
use ferestre_core::wine_tools::{self, Tool};
use std::sync::atomic::{AtomicBool, Ordering};

/// How often the page looks whether a tool can be opened now.
const LOOK_EVERY: std::time::Duration = std::time::Duration::from_secs(1);

pub struct Group {
    pub widget: adw::PreferencesGroup,
    pub state: Rc<State>,
}

struct Row {
    tool: Tool,
    row: glib::WeakRef<adw::ActionRow>,
    button: glib::WeakRef<gtk::Button>,
    spinner: glib::WeakRef<gtk::Spinner>,
}

/// The widgets are only known here, not kept: the buttons keep this.
pub struct State {
    ui: Ui,
    product_id: String,
    name: String,
    group: glib::WeakRef<adw::PreferencesGroup>,
    rows: Vec<Row>,
    unsaved: Cell<bool>,
    /// The tool that was opened here, and what it says.
    opened: RefCell<Option<(Tool, String)>>,
    /// Why neither can be opened.
    refusal: RefCell<Option<String>>,
    /// What winetricks lacks.
    missing: RefCell<Option<String>>,
    looking: Cell<bool>,
}

fn about(tool: Tool) -> &'static str {
    match tool {
        Tool::WineConfiguration => {
            "The Windows version, DLL overrides, drives and sound, in Wine's own window (winecfg)."
        }
        Tool::Winetricks => {
            "Installs DLLs, fonts and other Windows parts. Where it asks for a wineprefix, the \
             default one is this game's."
        }
    }
}

pub fn group(ui: &Ui, product_id: &str, name: &str) -> Group {
    let widget = adw::PreferencesGroup::builder().title("Wine tools").build();
    let mut rows = Vec::new();
    let mut buttons = Vec::new();
    for tool in [Tool::WineConfiguration, Tool::Winetricks] {
        let spinner = gtk::Spinner::builder()
            .visible(false)
            .valign(gtk::Align::Center)
            .build();
        let button = gtk::Button::builder()
            .label("Open")
            .valign(gtk::Align::Center)
            .sensitive(false)
            .build();
        // This also gives the button the row's name for a screen reader.
        let row = adw::ActionRow::builder()
            .title(tool.name())
            .use_markup(false)
            .subtitle(about(tool))
            .activatable_widget(&button)
            .build();
        row.add_suffix(&spinner);
        row.add_suffix(&button);
        widget.add(&row);
        rows.push(Row {
            tool,
            row: row.downgrade(),
            button: button.downgrade(),
            spinner: spinner.downgrade(),
        });
        buttons.push((tool, button));
    }
    let state = Rc::new(State {
        ui: ui.clone(),
        product_id: product_id.to_string(),
        name: name.to_string(),
        group: widget.downgrade(),
        rows,
        unsaved: Cell::new(false),
        opened: RefCell::new(None),
        refusal: RefCell::new(None),
        missing: RefCell::new(None),
        looking: Cell::new(false),
    });
    for (tool, button) in buttons {
        let state = state.clone();
        button.connect_clicked(move |_| open(&state, tool));
    }
    widget.connect_map(glib::clone!(
        #[strong]
        state,
        move |_| {
            look(&state);
            if state.looking.replace(true) {
                return;
            }
            let state = state.clone();
            glib::timeout_add_local(LOOK_EVERY, move || {
                let there = state.group.upgrade().is_some_and(|group| group.is_mapped());
                state.looking.set(there);
                if !there {
                    return glib::ControlFlow::Break;
                }
                look(&state);
                glib::ControlFlow::Continue
            });
        }
    ));
    Group { widget, state }
}

impl State {
    pub fn set_unsaved(&self, unsaved: bool) {
        self.unsaved.set(unsaved);
        self.show();
    }

    fn show(&self) {
        let Some(group) = self.group.upgrade() else {
            return;
        };
        let opened = self.opened.borrow();
        let refusal = if opened.is_some() {
            None
        } else if self.unsaved.get() {
            Some(
                "The runtime or the Wine prefix was changed here. Save first: these open for \
                 what is saved."
                    .to_string(),
            )
        } else {
            self.refusal.borrow().clone()
        };
        let text = match (&*opened, &refusal) {
            (Some(_), _) => "Close it before you start the game. It stays open when this page or \
                             Ferestre is closed."
                .to_string(),
            (None, Some(refusal)) => refusal.clone(),
            (None, None) => self.uses(),
        };
        let text = glib::markup_escape_text(&text);
        if group.description().as_deref() != Some(text.as_str()) {
            group.set_description(Some(&text));
        }
        for Row {
            tool,
            row,
            button,
            spinner,
        } in &self.rows
        {
            let (Some(row), Some(button), Some(spinner)) =
                (row.upgrade(), button.upgrade(), spinner.upgrade())
            else {
                return;
            };
            let missing = self.missing.borrow();
            let missing = missing.as_deref().filter(|_| *tool == Tool::Winetricks);
            let (subtitle, waits) = match &*opened {
                Some((which, says)) if which == tool => (says.as_str(), says.ends_with('…')),
                _ => (missing.unwrap_or(about(*tool)), false),
            };
            if row.subtitle().as_deref() != Some(subtitle) {
                row.set_subtitle(subtitle);
            }
            button.set_sensitive(opened.is_none() && refusal.is_none() && missing.is_none());
            spinner.set_visible(waits);
            spinner.set_spinning(waits);
        }
    }

    /// Which runtime and prefix the tools are for.
    fn uses(&self) -> String {
        let model = self.ui.model.borrow();
        let Some(recipe) = model.recipe_for(&self.product_id) else {
            return String::new();
        };
        let runtime = model.launch_runtime(recipe).map(|runtime| {
            let folder = || runtime.path.file_name().unwrap_or_default();
            let version = runtime.version.clone();
            version.unwrap_or_else(|| folder().to_string_lossy().into_owned())
        });
        let prefix = model.title_prefix(recipe);
        match (runtime, prefix.as_deref().and_then(Path::parent)) {
            (Ok(runtime), Some(prefix)) => {
                format!(
                    "For this game's Wine prefix {}, with {runtime}.",
                    prefix.display()
                )
            }
            _ => String::new(),
        }
    }
}

/// Look, off the main loop, whether a tool can be opened now.
fn look(state: &Rc<State>) {
    let ui = &state.ui;
    let key = state.product_id.to_ascii_uppercase();
    let found = {
        let model = ui.model.borrow();
        let recipe = model.recipe_for(&state.product_id);
        let runs = ui.running.borrow().contains_key(&key);
        let closes = ui.closing_titles.borrow().contains(&key);
        match (recipe, model.paths.clone()) {
            (Some(_), Some(_)) if runs || closes => Err(format!(
                "{} is starting or running. Close it first.",
                state.name
            )),
            (Some(recipe), Some(paths)) => model.launch_runtime(recipe).and_then(|runtime| {
                let prefix = model.title_prefix(recipe);
                let prefix = prefix.as_deref().and_then(Path::parent);
                prefix
                    .map(|prefix| (paths, prefix.to_path_buf(), runtime.path.clone()))
                    .ok_or("Which Wine prefix is this game's is not known yet.".to_string())
            }),
            _ => Err("Save these settings first.".to_string()),
        }
    };
    let state = state.clone();
    glib::spawn_future_local(async move {
        let name = state.name.clone();
        let looked = gio::spawn_blocking(move || {
            let path = std::env::var_os("PATH");
            let missing = wine_tools::missing(|name| wine_tools::is_in(path.as_deref(), name));
            let family = || {
                client_deps::family(
                    &client_deps::os_release_path(),
                    &client_deps::ostree_marker_path(),
                )
            };
            let missing = if missing.is_empty() {
                let runtime = found.as_ref().ok().map(|(_, _, runtime)| runtime);
                runtime.and_then(|runtime| {
                    let loader = Path::new(wine_tools::LOADER_32_BIT);
                    wine_tools::lacks_32_bit(runtime, loader, family())
                })
            } else {
                Some(wine_tools::how_to_install(&missing, family()))
            };
            let refusal = match found {
                Ok((paths, prefix, _)) => {
                    let games = ferestre_core::suspend::Games::of(&paths).all();
                    wine_tools::refusal(&games, &prefix, &name)
                }
                Err(refusal) => Some(refusal),
            };
            (missing, refusal)
        });
        if let Ok((missing, refusal)) = looked.await {
            state.missing.replace(missing);
            state.refusal.replace(refusal);
            state.show();
        }
    });
}

fn open(state: &Rc<State>, tool: Tool) {
    use std::os::unix::process::CommandExt;
    if state.opened.borrow().is_some() || !accounts_allow(&state.ui, &state.product_id) {
        return;
    }
    let mut command = std::process::Command::new(cli_binary());
    command.args([tool.command(), &state.product_id]);
    let (output, roles) = {
        let model = state.ui.model.borrow();
        let uses_accounts = model::launch_uses_accounts(model.recipe_for(&state.product_id));
        let key = format!("{}-{}", state.product_id, tool.command());
        let output = (model.paths.as_ref())
            .and_then(|paths| state::launch_output(paths.state_dir(), &key).ok());
        (output, model.roles.clone().filter(|_| uses_accounts))
    };
    match roles.and_then(|roles| serde_json::to_string(&roles).ok()) {
        Some(roles) => command.env("FERESTRE_ACCOUNT_ROLES", roles),
        None => command.env_remove("FERESTRE_ACCOUNT_ROLES"),
    };
    let Some((path, file)) = output else {
        failed(state, tool, "Ferestre cannot write in its own folder.");
        return;
    };
    // A file and not a pipe, and a session of its own: the tool outlives the
    // window.
    let streams = file.try_clone().map(|other| {
        command.stdin(std::process::Stdio::null());
        command.stdout(file).stderr(other);
    });
    // Safety: setsid is async-signal-safe, and all that this does.
    unsafe {
        command.pre_exec(|| match libc::setsid() {
            -1 => Err(std::io::Error::last_os_error()),
            _ => Ok(()),
        });
    }
    let mut child = match streams.and_then(|()| command.spawn()) {
        Ok(child) => child,
        Err(error) => {
            failed(state, tool, &format!("ferestre did not start: {error}"));
            return;
        }
    };
    drop(command);
    state
        .opened
        .replace(Some((tool, format!("Opening {}…", tool.name()))));
    state.show();

    let (sender, mut says) = futures_channel::mpsc::unbounded();
    let ended = std::sync::Arc::new(AtomicBool::new(false));
    let (follow, lines) = (ended.clone(), path.clone());
    std::thread::spawn(move || {
        state::follow_lines(&lines, &follow, |line| {
            // A runtime's own remarks have no name of a tool in them.
            let line = line.strip_prefix(":: ");
            if let Some(line) = line.filter(|line| line.contains(tool.name())) {
                let _ = sender.unbounded_send(line.to_string());
            }
        });
    });
    let state = state.clone();
    glib::spawn_future_local(async move {
        use futures_util::StreamExt;
        let status = gio::spawn_blocking(move || {
            let status = child.wait();
            ended.store(true, Ordering::Release);
            status
        });
        while let Some(line) = says.next().await {
            state.opened.replace(Some((tool, line)));
            state.show();
        }
        let status = status.await;
        state.opened.replace(None);
        look(&state);
        if !matches!(status, Ok(Ok(status)) if status.success()) {
            let reason = model::launch_failure(&state::tail_lines(&path, 64));
            let reason = reason.unwrap_or_else(|| "It ended without saying why.".into());
            failed(&state, tool, &reason);
        }
    });
}

/// The page may be gone by then, so this is the window's.
fn failed(state: &State, tool: Tool, reason: &str) {
    let heading = format!("{} for {}", tool.name(), state.name);
    let dialog = adw::AlertDialog::new(Some(&heading), Some(reason));
    dialog.add_response("close", "Close");
    dialog.present(Some(&state.ui.window));
}
