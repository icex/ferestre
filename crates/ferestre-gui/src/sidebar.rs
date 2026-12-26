//! The sidebar's lower half: the titles played last with a status line, and a
//! downloads button while the install queue has work.
//!
//! The list is drawn from the same rows the game cards are ([`draw_list`]),
//! so the sidebar and the Installed tab never disagree about what is
//! installed. It is rebuilt only when what it shows changed, and the
//! download's percentage is updated in place from the download bar.
use super::*;
use ferestre_core::recent::{self, Known, Place, State};
use ferestre_core::transfers::Queue;
use std::hash::{Hash, Hasher};

/// The icon beside a status line's words.
fn icon(state: State) -> &'static str {
    match state {
        State::Stopping => "media-playback-stop-symbolic",
        State::Ready | State::Running => "media-playback-start-symbolic",
        State::Starting | State::Queued => "content-loading-symbolic",
        State::Paused | State::Suspended => "media-playback-pause-symbolic",
        State::Downloading(_) => "folder-download-symbolic",
        State::Update => "software-update-available-symbolic",
        State::Unavailable => "action-unavailable-symbolic",
        State::Issues => "dialog-warning-symbolic",
        State::NotPlayable => "dialog-error-symbolic",
    }
}

/// What the list is drawn from, beside the model.
struct Now<'a> {
    compact: bool,
    running: &'a BTreeMap<String, stop::Launch>,
    /// What is being downloaded, and how that goes.
    downloading: Option<(&'a str, State)>,
    queue: &'a Queue,
}

impl Now<'_> {
    /// What one title's line says.
    fn state(&self, model: &Model, row: &LibraryRow) -> State {
        let key = row.product_id.to_ascii_uppercase();
        let running = row.action == Action::Stop;
        let launch = self
            .running
            .get(&key)
            .or_else(|| {
                let (id, _) = row.install_as.as_ref()?;
                self.running.get(&id.to_ascii_uppercase())
            })
            .filter(|_| self.compact && running)
            .map(|launch| match launch {
                _ if launch.asked.is_some() => State::Stopping,
                _ if launch.ready => State::Running,
                _ => State::Starting,
            });
        let queued = || {
            let mut jobs = self.queue.jobs.iter();
            jobs.any(|j| j.product_id.eq_ignore_ascii_case(&key))
                .then_some(State::Queued)
        };
        let transfer = self
            .downloading
            .filter(|(id, _)| id.eq_ignore_ascii_case(&key))
            .map(|(_, state)| state)
            .or_else(queued);
        State::of(Known {
            launch,
            transfer,
            update: row.has_update(),
            running,
            suspended: row.action == Action::Suspended,
            unavailable: row.unavailable.is_some(),
            tested: Some(model.compatibility(row).state),
        })
    }
}

/// The titles of Recently played: `ferestre_core::recent`'s choice among the
/// installed rows.
fn recents(model: &Model, now: Now, names: NameLookups) -> Vec<(LibraryRow, State)> {
    let compact = now.compact;
    // Every installed row, not one page of them, and never narrowed by the
    // search box.
    let drawn = draw_list(
        model,
        now.running,
        now.downloading.map(|(id, _)| id),
        names,
        Section::Installed,
        |row| row.installed || (compact && row.action == Action::Stop),
        Listing::All,
    );
    let titles = drawn
        .rows
        .into_iter()
        .filter_map(|row| {
            let key = row.product_id.to_ascii_uppercase();
            let pinned = compact && now.running.contains_key(&key);
            let place = Place::new(pinned, model.last_played(&row.product_id), &row.name)?;
            Some((place, row))
        })
        .collect();
    recent::choose(titles, recent::LIMIT)
        .into_iter()
        .map(|row| {
            let state = now.state(model, &row);
            (row, state)
        })
        .collect()
}

fn percent(ui: &Ui) -> u32 {
    (ui.download.bar.fraction().clamp(0.0, 1.0) * 100.0).round() as u32
}

/// A count beside the row label or over the compact rail's icon.
pub(crate) fn count_badge(section: Section, compact: bool) -> gtk::Label {
    let badge = gtk::Label::builder()
        .css_classes(["nav-count"])
        .valign(gtk::Align::Center)
        .can_target(false)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .visible(false)
        .build();
    let prefix = if compact {
        badge.set_halign(gtk::Align::End);
        badge.set_valign(gtk::Align::Start);
        badge.add_css_class("nav-rail-count");
        "nav-rail-count"
    } else {
        "nav-count"
    };
    badge.set_widget_name(&format!("{prefix}-{}", section.title()));
    badge
}

/// How many games `rows` can install, or have installed. What cannot be
/// installed is not counted, and a game listed as itself and as the bundle it
/// is sold in is counted once. Not by what they install: Minecraft's games
/// all install its launcher.
pub(crate) fn installable(rows: &[LibraryRow]) -> usize {
    rows.iter()
        .filter(|row| !row.known_uninstallable() && row.unavailable.is_none())
        .filter(|row| !matches!(row.action, Action::Blocked(_) | Action::Content))
        .map(|row| {
            row.name
                .chars()
                .filter(|c| c.is_alphanumeric())
                .flat_map(char::to_lowercase)
                .collect::<String>()
        })
        .collect::<std::collections::BTreeSet<_>>()
        .len()
}

/// Games on this machine, from any store. Add-ons are not games.
fn installed_games(rows: &[LibraryRow]) -> usize {
    rows.iter()
        .filter(|row| row.installed && row.action != Action::Content)
        .count()
}

/// Count in a while, once for every redraw until then: it draws whole lists.
pub(crate) fn counts_soon(ui: &Ui) {
    if ui.counts_pending.replace(true) {
        return;
    }
    let ui = ui.clone();
    glib::timeout_add_local_once(std::time::Duration::from_millis(350), move || {
        ui.counts_pending.set(false);
        if !*ui.closing.borrow() {
            render_counts(&ui);
        }
    });
}

/// Put the last counts on the My Library tabs and the fullscreen sections.
pub(crate) fn show_tab_counts(ui: &Ui) {
    for (section, count) in ui.tab_counts.borrow().iter() {
        let name = format!("tab-count-{}", section.title());
        for root in [
            ui.content.upcast_ref::<gtk::Widget>(),
            ui.fullscreen_nav.upcast_ref(),
        ] {
            let Some(badge) = named_widget(root, &name) else {
                continue;
            };
            if let Some(badge) = badge.downcast_ref::<gtk::Label>() {
                badge.set_label(&count.to_string());
            }
            badge.set_visible(*count > 0);
            if let Some(tab) = badge.ancestor(gtk::Button::static_type()) {
                let games = if *count == 1 { "game" } else { "games" };
                tab.update_property(&[gtk::accessible::Property::Description(&format!(
                    "{count} {games}"
                ))]);
            }
        }
    }
}

fn render_counts(ui: &Ui) {
    let downloading = ui
        .download
        .current
        .borrow()
        .as_ref()
        .map(|d| d.product_id.clone());
    let rows = |section: Section| {
        draw_list(
            &ui.model.borrow(),
            &ui.running.borrow(),
            downloading.as_deref(),
            NameLookups {
                asked: &ui.asked_names.borrow(),
                fetching: ui.fetching_names.get(),
            },
            section,
            |_| true,
            Listing::All,
        )
        .rows
    };
    let pass = installable(&rows(Section::GamePass));
    let library = rows(Section::Library);
    let mine = installed_games(&library);
    let show_all = ui.model.borrow().show_unsupported;
    let count = |keep: &dyn Fn(&LibraryRow) -> bool| library.iter().filter(|r| keep(r)).count();
    ui.tab_counts.replace(vec![
        (Section::GamePass, pass),
        (Section::Installed, count(&|r| r.installed)),
        (
            Section::Library,
            count(&|r| show_all || !r.known_uninstallable()),
        ),
        (Section::Elsewhere, count(&|r| r.local)),
        (Section::Updates, count(&|r| r.update == Some(true))),
        (Section::Downloads, ui.install_queue.borrow().jobs.len()),
    ]);
    show_tab_counts(ui);
    let games = |n: usize| if n == 1 { "game" } else { "games" };
    let about_pass = {
        let model = ui.model.borrow();
        match (&model.account, model.subscriptions.as_slice()) {
            (Some(store), [_, ..]) if model.entitlements_checked => format!(
                "{pass} {} {} can install with {}",
                games(pass),
                store.label(),
                model.subscriptions.join(" and ")
            ),
            _ => format!(
                "{pass} {} in PC Game Pass for the {} Store",
                games(pass),
                model.market().0
            ),
        }
    };
    for (section, count, about) in [
        (Section::GamePass, pass, about_pass),
        (
            Section::Library,
            mine,
            format!("{mine} {} installed", games(mine)),
        ),
    ] {
        let Some(row) = named_widget(
            ui.sidebar.upcast_ref(),
            &format!("navigation-{}", section.title()),
        ) else {
            continue;
        };
        for (prefix, compact) in [("nav-count", false), ("nav-rail-count", true)] {
            if let Some(badge) = named_widget(&row, &format!("{prefix}-{}", section.title()))
                .and_then(|widget| widget.downcast::<gtk::Label>().ok())
            {
                let label = if compact && count > 99 {
                    "99+".to_string()
                } else {
                    count.to_string()
                };
                badge.set_label(&label);
                badge.set_visible(count > 0 && compact == ui.compact.get());
            }
        }
        if count > 0 {
            row.set_tooltip_text(Some(&format!("{} · {about}", section.title())));
            row.update_property(&[gtk::accessible::Property::Description(&about)]);
        } else {
            row.set_tooltip_text(Some(section.title()));
            row.reset_property(gtk::AccessibleProperty::Description);
        }
    }
}

/// Redraw Recently played, if anything it shows changed.
pub(crate) fn render_recent(ui: &Ui) {
    let compact = ui.compact.get();
    let downloading = ui
        .download
        .current
        .borrow()
        .as_ref()
        .map(|d| d.product_id.clone());
    let control = ui.download_control.borrow();
    let transfer = match control.as_ref().is_some_and(|c| c.paused()) {
        true => State::Paused,
        false => State::Downloading(Some(percent(ui))),
    };
    drop(control);
    let lines: Vec<(LibraryRow, State, bool)> = {
        let model = ui.model.borrow();
        let now = Now {
            compact,
            running: &ui.running.borrow(),
            downloading: downloading.as_deref().map(|id| (id, transfer)),
            queue: &ui.install_queue.borrow(),
        };
        let names = NameLookups {
            asked: &ui.asked_names.borrow(),
            fetching: ui.fetching_names.get(),
        };
        recents(&model, now, names)
            .into_iter()
            .map(|(row, state)| {
                let icon = model
                    .icons
                    .contains_key(&row.product_id.to_ascii_uppercase());
                (row, state, icon)
            })
            .collect()
    };
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    compact.hash(&mut hash);
    for (row, state, icon) in &lines {
        row.product_id.hash(&mut hash);
        row.name.hash(&mut hash);
        icon.hash(&mut hash);
        // The percentage changes in place; only whether it is downloading
        // rebuilds the list.
        match state {
            State::Downloading(_) => State::Downloading(None),
            state => *state,
        }
        .label()
        .hash(&mut hash);
    }
    let fingerprint = hash.finish();
    if ui.recents_fingerprint.replace(fingerprint) == fingerprint
        && ui.recent_games.first_child().is_some()
    {
        return;
    }
    while let Some(child) = ui.recent_games.first_child() {
        ui.recent_games.remove(&child);
    }
    ui.sidebar_progress.replace(None);
    ui.recent_games.append(
        &gtk::Label::builder()
            .label("Recently played")
            .xalign(0.0)
            .margin_top(10)
            .margin_bottom(4)
            .margin_start(6)
            .css_classes(["caption-heading", "dim-label", "sidebar-heading"])
            .visible(!compact)
            .build(),
    );
    if lines.is_empty() && !compact {
        ui.recent_games.append(
            &gtk::Label::builder()
                .label("Games you play appear here")
                .wrap(true)
                .xalign(0.0)
                .margin_start(6)
                .css_classes(["caption", "dim-label", "sidebar-heading"])
                .build(),
        );
    }
    for (row, state, _) in lines {
        let line = state.label();
        let id = row.product_id.to_ascii_uppercase();
        let content = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        if compact {
            content.append(&rail_art(ui, &id));
        } else {
            let image = gtk::Image::builder()
                .icon_name("applications-games-symbolic")
                .pixel_size(40)
                .width_request(40)
                .height_request(40)
                .css_classes(["sidebar-icon"])
                .build();
            if let Some(path) = ui.model.borrow().icons.get(&id) {
                textures::set_image(&image, path, textures::Size::Icon);
            }
            ui.art_slots
                .borrow_mut()
                .add_image(id.clone(), &image, textures::Size::Icon);
            content.append(&image);
        }
        let text = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(2)
            .valign(gtk::Align::Center)
            .css_classes(["sidebar-text"])
            .build();
        text.append(
            &gtk::Label::builder()
                .label(&row.name)
                .xalign(0.0)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .max_width_chars(20)
                .css_classes(["sidebar-title"])
                .build(),
        );
        let mut description = row.name.clone();
        if let Some(words) = &line {
            let status = gtk::Box::new(gtk::Orientation::Horizontal, 5);
            let glyph = gtk::Image::from_icon_name(icon(state));
            glyph.set_pixel_size(12);
            status.append(&glyph);
            let label = gtk::Label::builder()
                .label(words)
                .xalign(0.0)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .max_width_chars(22)
                .build();
            if matches!(state, State::Downloading(_)) {
                ui.sidebar_progress.replace(Some(label.downgrade()));
            }
            status.append(&label);
            status.add_css_class("sidebar-status");
            if matches!(state, State::Update | State::Running) {
                status.add_css_class("accent");
            }
            text.append(&status);
            description = format!("{} · {words}", row.name);
        }
        if compact {
            text.set_visible(false);
            content.set_halign(gtk::Align::Center);
        }
        content.append(&text);
        let action = match row.action {
            Action::Stop => "Return to game",
            Action::Suspended => "Resume",
            _ => "Play",
        };
        let button = gtk::Button::builder()
            .child(&content)
            .tooltip_text(&description)
            .build();
        if compact && state == State::Running {
            button.add_css_class("running");
        }
        button.set_widget_name(&format!("recent-{id}"));
        button.update_property(&[
            gtk::accessible::Property::Label(&row.name),
            gtk::accessible::Property::Description(&format!("{action} · {description}")),
        ]);
        let (recent_ui, name) = (ui.clone(), row.name.clone());
        button.connect_clicked(move |_| spawn_title(&recent_ui, &id, &name));
        ui.recent_games.append(&button);
    }
}

fn rail_art(ui: &Ui, id: &str) -> gtk::Overlay {
    // The fallback determines the square's size. The picture fills it and
    // crops to it even when the Store supplies rectangular artwork.
    let fallback = gtk::Image::builder()
        .icon_name("applications-games-symbolic")
        .pixel_size(20)
        .width_request(42)
        .height_request(42)
        .build();
    let art = gtk::Overlay::builder()
        .child(&fallback)
        .valign(gtk::Align::Center)
        .overflow(gtk::Overflow::Hidden)
        .css_classes(["sidebar-rail-art"])
        .build();
    let picture = gtk::Picture::builder()
        .content_fit(gtk::ContentFit::Cover)
        .can_target(false)
        .build();
    art.add_overlay(&picture);
    if let Some(path) = ui.model.borrow().icons.get(id) {
        textures::set_picture(&picture, path, textures::Size::Icon);
    }
    ui.art_slots
        .borrow_mut()
        .add_picture(id.to_string(), &picture, textures::Size::Icon);
    art
}

/// The downloads button in the sidebar footer: shown while the queue has
/// work, with a thin bar under the icon that follows the download bar.
pub(crate) fn downloads_button(ui: &Ui) -> gtk::Button {
    let icon = gtk::Image::from_icon_name("folder-download-symbolic");
    let bar = gtk::ProgressBar::builder()
        .css_classes(["sidebar-progress"])
        .valign(gtk::Align::End)
        .build();
    ui.download
        .bar
        .bind_property("fraction", &bar, "fraction")
        .sync_create()
        .build();
    let column = gtk::Box::new(gtk::Orientation::Vertical, 3);
    column.append(&icon);
    column.append(&bar);
    column.set_valign(gtk::Align::Center);
    let label = gtk::Label::builder()
        .label("Downloads")
        .xalign(0.0)
        .hexpand(true)
        .css_classes(["sidebar-label"])
        .build();
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    content.append(&column);
    content.append(&label);
    let button = gtk::Button::builder()
        .child(&content)
        .halign(gtk::Align::Fill)
        .visible(false)
        .tooltip_text("Downloads")
        .build();
    button.set_widget_name("navigation-downloads");
    button.update_property(&[gtk::accessible::Property::Label("Downloads")]);
    let click_ui = ui.clone();
    button.connect_clicked(move |_| select_section(&click_ui, Section::Downloads));
    // The percentage, on the button and on the downloading title's line, in
    // place: a redraw four times a second would take the focus with it.
    let (weak, progress_ui) = (button.downgrade(), ui.clone());
    // The download bar's tick sets the fraction while it holds the download
    // state, so the labels follow from the main loop, not from inside it.
    ui.download.bar.connect_fraction_notify(move |_| {
        let (weak, progress_ui) = (weak.clone(), progress_ui.clone());
        glib::idle_add_local_once(move || follow_progress(&progress_ui, weak.upgrade()));
    });
    button
}

fn follow_progress(progress_ui: &Ui, button: Option<gtk::Button>) {
    {
        if let Some(button) = button {
            label_downloads(progress_ui, &button);
        }
        let percent = percent(progress_ui);
        if let Some(label) = progress_ui
            .sidebar_progress
            .borrow()
            .as_ref()
            .and_then(|w| w.upgrade())
        {
            if label.label().starts_with("Downloading") {
                label.set_label(&format!("Downloading {percent}%"));
            }
        }
    }
}

fn label_downloads(ui: &Ui, button: &gtk::Button) {
    let active = ui
        .download
        .current
        .try_borrow()
        .map_or(true, |c| c.is_some());
    let name = if active {
        format!("Downloads, {}%", percent(ui))
    } else {
        "Downloads".to_string()
    };
    button.update_property(&[gtk::accessible::Property::Label(&name)]);
    button.set_tooltip_text(Some(&name));
}

/// Show the downloads button while the queue has anything in it.
pub(crate) fn render_downloads(ui: &Ui) {
    let Some(button) = ui.downloads_button.borrow().clone() else {
        return;
    };
    let busy = !ui.install_queue.borrow().jobs.is_empty()
        || ui
            .download
            .current
            .try_borrow()
            .map_or(true, |c| c.is_some());
    button.set_visible(busy);
    if busy {
        label_downloads(ui, &button);
    }
}

/// Compact mode: the sidebar becomes a rail of icons. Every control keeps
/// its name (set outright, not taken from a label), so the controller's
/// order and assistive technology see the same sidebar; the names show as
/// tooltips.
pub(crate) fn set_compact(ui: &Ui, compact: bool) {
    ui.compact.set(compact);
    friends_ui::show_count(ui);
    let (min, max) = if compact {
        (64.0, 64.0)
    } else {
        (250.0, 270.0)
    };
    ui.split.set_min_sidebar_width(min);
    ui.split.set_max_sidebar_width(max);
    if compact {
        ui.window.add_css_class("compact-sidebar");
    } else {
        ui.window.remove_css_class("compact-sidebar");
    }
    let mut row = ui.sidebar.first_child();
    while let Some(widget) = row {
        if let Some(content) = widget
            .first_child()
            .and_downcast::<gtk::Overlay>()
            .and_then(|face| face.child())
        {
            if let Some(label) = content
                .first_child()
                .and_then(|icon| icon.next_sibling())
                .filter(|w| w.has_css_class("nav-label"))
            {
                label.set_visible(!compact);
            }
            content.set_halign(if compact {
                gtk::Align::Center
            } else {
                gtk::Align::Fill
            });
        }
        row = widget.next_sibling();
    }
    if let Some(top) = named_widget(ui.window.upcast_ref(), "sidebar-top")
        .and_then(|w| w.downcast::<gtk::Box>().ok())
    {
        top.set_orientation(if compact {
            gtk::Orientation::Vertical
        } else {
            gtk::Orientation::Horizontal
        });
        top.set_margin_end(if compact { 0 } else { 8 });
    }
    for name in ["navigation-settings", "navigation-downloads"] {
        if let Some(button) = named_widget(ui.window.upcast_ref(), name) {
            hide_labels(&button, compact);
            if let Some(content) = button.first_child() {
                content.set_halign(if compact {
                    gtk::Align::Center
                } else {
                    gtk::Align::Fill
                });
            }
        }
    }
    ui.recents_fingerprint.set(0);
    render(ui);
    render_counts(ui);
}

/// Hide (or show) the text inside a footer button, keeping its icon.
fn hide_labels(root: &gtk::Widget, hide: bool) {
    let mut child = root.first_child();
    while let Some(widget) = child {
        if widget.is::<gtk::Label>() {
            widget.set_visible(!hide);
        } else {
            hide_labels(&widget, hide);
        }
        child = widget.next_sibling();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferestre_core::paths::{Env, Paths};
    use ferestre_core::{install, updates};
    use std::time::{Duration, SystemTime};

    struct Home(PathBuf);

    impl Drop for Home {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    impl Home {
        fn paths(&self) -> Paths {
            let dir = |name: &str| self.0.join(name).display().to_string();
            Paths::resolve(&Env::from_map([
                ("HOME", dir("home")),
                ("XODUS_GAMES_DIR", dir("games")),
                ("FERESTRE_TITLES", dir("titles")),
                ("XDG_STATE_HOME", dir("state")),
                ("XDG_CONFIG_HOME", dir("config")),
                ("XDG_CACHE_HOME", dir("cache")),
            ]))
            .unwrap()
        }

        fn write(&self, name: &str, text: &str) {
            let path = self.0.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }

        fn install(&self, number: u64, tested: &str) -> String {
            let id = format!("9ZZSIDEBAR{number:02}");
            self.write(
                &format!("titles/{id}.toml"),
                &format!(
                    "schema = 1\n[title]\nproduct-id = \"{id}\"\nname = \"Game {number}\"\n\
                     slug = \"game-{number}\"\n[launch]\nexecutable = \"Game.exe\"\n\
                     [status]\nstate = \"{tested}\"\nsummary = \"s\"\n"
                ),
            );
            self.write(
                &format!("games/game-{number}/appxmanifest.xml"),
                "<Package/>",
            );
            id
        }

        fn played(&self, id: &str, minutes_ago: u64) {
            let name = format!("state/ferestre/launches/{id}.stderr");
            self.write(&name, "");
            let log = std::fs::File::options().write(true).open(self.0.join(name));
            log.unwrap()
                .set_modified(SystemTime::now() - Duration::from_secs(60 * minutes_ago))
                .unwrap();
        }
    }

    /// The sidebar's list and the in-game bar's, for the same machine.
    fn both(home: &Home, compact: bool, running: Option<&str>) -> [Vec<(String, State)>; 2] {
        let launch = stop::Launch {
            ready: true,
            ..stop::Launch::new(1, std::time::Instant::now())
        };
        let ids: Vec<String> = running.iter().map(|id| id.to_string()).collect();
        let launches = ids.iter().map(|id| (id.clone(), launch.clone())).collect();
        let model = Model::load_from(Ok(home.paths()));
        let queue = Queue::load(home.paths().state_dir()).unwrap();
        let now = Now {
            compact,
            running: &launches,
            downloading: None,
            queue: &queue,
        };
        let names = NameLookups {
            asked: &Default::default(),
            fetching: false,
        };
        let sidebar = recents(&model, now, names)
            .into_iter()
            .map(|(row, state)| (row.name, state))
            .collect();
        let bar = recent::recent(&home.paths(), &ids, recent::LIMIT)
            .unwrap()
            .into_iter()
            .map(|title| (title.name, title.state))
            .collect();
        [sidebar, bar]
    }

    #[test]
    fn the_sidebar_and_the_in_game_bar_have_the_same_list() {
        let home =
            Home(std::env::temp_dir().join(format!("ferestre-recents-{}", launch_state::tag())));
        assert_eq!(both(&home, false, None), [vec![], vec![]]);
        let ids: Vec<String> = (0..13)
            .map(|n| {
                home.install(
                    n,
                    ["playable", "playable-with-issues", "broken"][n as usize % 3],
                )
            })
            .collect();
        for (n, id) in ids.iter().enumerate().skip(1) {
            home.played(id, n as u64);
        }
        home.played("9ZZSIDEBAR99", 0);

        let [sidebar, bar] = both(&home, false, None);
        assert_eq!(sidebar.len(), recent::LIMIT);
        assert_eq!(sidebar[0], ("Game 1".into(), State::Issues));
        assert_eq!(sidebar[2], ("Game 3".into(), State::Ready));
        assert_eq!(sidebar, bar);

        // One that runs is first in the compact sidebar, however long ago it
        // was played, and there though it never was.
        for id in [&ids[12], &ids[0]] {
            let [sidebar, bar] = both(&home, true, Some(id));
            assert_eq!(sidebar[0].1, State::Running);
            assert_eq!(sidebar, bar);
        }

        let record = install::Record {
            product_id: ids[1].clone(),
            dir: home.0.join("games/game-1"),
            content_ids: Vec::new(),
            installed_at: None,
            package_version: Some("1".into()),
        };
        let state = home.paths().state_dir().to_path_buf();
        install::save(&state, &record).unwrap();
        updates::save(&state, &record, Some("2".into())).unwrap();
        let mut queue = Queue::default();
        let job = ferestre_core::transfers::Job::new(&ids[2], "Game 2", None, true);
        queue.enqueue(job).unwrap();
        queue.save(&state).unwrap();
        home.write(
            "games/game-3/MicrosoftGame.config",
            &format!("<Game><StoreId>{}</StoreId></Game>", ids[3]),
        );
        home.write("state/ferestre/library.json", r#"{"items":[]}"#);
        let market = home.paths().market().0;
        gamepass::save_cache(&state, &market, &ids[3..4], &Default::default(), None).unwrap();
        let [sidebar, bar] = both(&home, false, None);
        let states: Vec<State> = sidebar.iter().take(3).map(|(_, state)| *state).collect();
        assert_eq!(states, [State::Update, State::Queued, State::Unavailable]);
        assert_eq!(sidebar, bar);
    }
}
