//! The sidebar's lower half: the titles played last with a status line, and a
//! downloads button while the install queue has work.
//!
//! The list is drawn from the same rows the game cards are ([`draw_list`]),
//! so the sidebar and the Installed tab never disagree about what is
//! installed. A title's button stays for as long as the title is listed, and
//! what changed is changed in it, so a redraw takes neither the focus nor the
//! place it was scrolled to. The download's percentage follows the download bar.
use super::*;
use ferestre_core::recent::{self, Known, Place, State};
use ferestre_core::transfers::Queue;

/// The icon beside a status line's words.
fn icon_of(state: State) -> &'static str {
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
            .filter(|_| running)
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

/// One title of Recently played, and all that its button shows.
#[derive(Clone, PartialEq)]
struct Title {
    /// Upper case.
    id: String,
    name: String,
    state: State,
    /// Whatever its line says: that may be about a queued update.
    suspended: bool,
    /// What a press does.
    press: &'static str,
}

impl Title {
    /// The name and what there is to say, for the tooltip.
    fn about(&self) -> String {
        let suspended = self.suspended.then(|| State::Suspended.label()).flatten();
        let line = self
            .state
            .label()
            .filter(|line| Some(line) != suspended.as_ref());
        let name = Some(self.name.clone());
        let parts: Vec<String> = [name, suspended, line].into_iter().flatten().collect();
        parts.join(" · ")
    }
}

/// The titles of Recently played: `ferestre_core::recent`'s choice among the
/// installed rows and the suspended games. One that runs is always on it too, at
/// its usual place. The same in both forms of the sidebar, so nothing changes
/// its place when that folds.
fn recents(model: &Model, now: Now, names: NameLookups) -> Vec<Title> {
    // Every installed row, not one page of them, and never narrowed by the
    // search box.
    let drawn = draw_list(
        model,
        now.running,
        now.downloading.map(|(id, _)| id),
        names,
        Section::Installed,
        |row| row.installed || row.action == Action::Stop,
        Listing::All,
    );
    let place = |id: &str, suspended: bool, name: &str| {
        let stays = suspended || now.running.contains_key(id);
        Place::new(false, stays, model.last_played(id), name)
    };
    // One without a row: the games folder is another one now, for example.
    let held = model.launches.iter().filter(|game| {
        let is_it = |row| {
            suspend_ui::of_row(model, row).is_some_and(|of_row| of_row.record.id == game.record.id)
        };
        suspend_ui::waits(game) && !drawn.rows.iter().any(is_it)
    });
    let mut titles: Vec<(Place, Title)> = held
        .filter_map(|game| {
            let title = Title {
                id: game.record.product_id.to_ascii_uppercase(),
                name: game.record.name.clone(),
                state: State::Suspended,
                suspended: true,
                press: "Resume",
            };
            Some((place(&title.id, true, &title.name)?, title))
        })
        .collect();
    titles.extend(drawn.rows.iter().filter_map(|row| {
        let id = row.product_id.to_ascii_uppercase();
        let suspended = row.action == Action::Suspended;
        let place = place(&id, suspended, &row.name)?;
        let title = Title {
            id,
            name: row.name.clone(),
            state: now.state(model, row),
            suspended,
            press: match row.action {
                Action::Stop => "Return to game",
                Action::Suspended => "Resume",
                _ => "Play",
            },
        };
        Some((place, title))
    }));
    recent::choose(titles, recent::LIMIT)
}

fn percent(ui: &Ui) -> u32 {
    (ui.download.bar.fraction().clamp(0.0, 1.0) * 100.0).round() as u32
}

/// A count beside the row label or over the compact rail's icon. The styles
/// show the one that the sidebar's form has.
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
        badge.set_hexpand(true);
        badge.add_css_class("nav-rail-count");
        "nav-rail-count"
    } else {
        "nav-count"
    };
    badge.set_widget_name(&format!("{prefix}-{}", section.title()));
    badge
}

/// A row of the navigation: its icon, its name and its count.
pub(crate) fn navigation_row(section: Section) -> gtk::ListBoxRow {
    let words = gtk::Box::new(gtk::Orientation::Horizontal, 14);
    words.set_margin_start(14);
    words.set_margin_end(12);
    words.append(
        &gtk::Label::builder()
            .label(section.title())
            .xalign(0.0)
            .css_classes(["nav-label"])
            .hexpand(true)
            .build(),
    );
    // Its name is the section's alone; the count is its description.
    words.append(&count_badge(section, false));
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    let icon = gtk::Image::from_icon_name(section.icon());
    icon.set_margin_start(16);
    content.append(&icon);
    content.append(&fold::Words::new(&words));
    let face = gtk::Overlay::new();
    face.set_child(Some(&content));
    // As wide as the row is in the rail, so the count stays at the icon.
    let corner = gtk::Box::builder()
        .width_request(48)
        .halign(gtk::Align::Start)
        .can_target(false)
        .build();
    corner.append(&count_badge(section, true));
    face.add_overlay(&corner);
    let row = gtk::ListBoxRow::builder()
        .child(&face)
        .tooltip_text(section.title())
        .build();
    // Set outright: in the rail there is no label, and the row is still
    // "Home" to everyone.
    row.update_property(&[gtk::accessible::Property::Label(section.title())]);
    row.set_widget_name(&format!("navigation-{}", section.title()));
    row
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
                badge.set_visible(count > 0);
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

/// A title's button, and what changes in it.
pub(crate) struct Line {
    button: gtk::Button,
    /// Over the picture while the game is suspended.
    pause: gtk::Image,
    status: gtk::Box,
    glyph: gtk::Image,
    words: gtk::Label,
    shown: Title,
    icon: Option<PathBuf>,
}

impl Line {
    fn new(ui: &Ui, title: &Title, icon: Option<PathBuf>) -> Line {
        let pause = gtk::Image::builder()
            .icon_name("game-suspended-symbolic")
            .css_classes(["sidebar-paused"])
            .halign(gtk::Align::End)
            .valign(gtk::Align::End)
            .can_target(false)
            .accessible_role(gtk::AccessibleRole::Presentation)
            .visible(false)
            .build();
        let art = art(ui, &title.id, icon.as_deref());
        art.add_overlay(&pause);
        let text = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(2)
            .valign(gtk::Align::Center)
            .margin_start(10)
            .css_classes(["sidebar-text"])
            .build();
        text.append(
            &gtk::Label::builder()
                .label(&title.name)
                .xalign(0.0)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .max_width_chars(20)
                .css_classes(["sidebar-title"])
                .build(),
        );
        let glyph = gtk::Image::builder().pixel_size(12).build();
        let words = gtk::Label::builder()
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .max_width_chars(22)
            .build();
        let status = gtk::Box::builder()
            .spacing(5)
            .css_classes(["sidebar-status"])
            .build();
        status.append(&glyph);
        status.append(&words);
        text.append(&status);
        let content = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        content.append(&art);
        content.append(&fold::Words::new(&text));
        let button = gtk::Button::builder().child(&content).build();
        button.set_widget_name(&format!("recent-{}", title.id));
        button.update_property(&[gtk::accessible::Property::Label(&title.name)]);
        let (click_ui, id, name) = (ui.clone(), title.id.clone(), title.name.clone());
        button.connect_clicked(move |_| spawn_title(&click_ui, &id, &name));
        let line = Line {
            button,
            pause,
            status,
            glyph,
            words,
            shown: title.clone(),
            icon,
        };
        line.fill();
        line
    }

    /// Whether this can show the title by [`Line::show`].
    fn is_for(&self, title: &Title, icon: Option<&Path>) -> bool {
        self.shown.id == title.id && self.shown.name == title.name && self.icon.as_deref() == icon
    }

    fn show(&mut self, title: Title) {
        if self.shown != title {
            self.shown = title;
            self.fill();
        }
    }

    fn fill(&self) {
        let (title, state) = (&self.shown, self.shown.state);
        let line = state.label();
        self.status.set_visible(line.is_some());
        self.glyph.set_icon_name(Some(icon_of(state)));
        self.words.set_label(line.as_deref().unwrap_or_default());
        let mark = |widget: &gtk::Widget, class: &str, on: bool| match on {
            true => widget.add_css_class(class),
            false => widget.remove_css_class(class),
        };
        self.pause.set_visible(title.suspended);
        let accent = matches!(state, State::Update | State::Running);
        mark(self.status.upcast_ref(), "accent", accent);
        mark(self.button.upcast_ref(), "running", state == State::Running);
        let about = title.about();
        self.button.set_tooltip_text(Some(&about));
        self.button
            .update_property(&[gtk::accessible::Property::Description(&format!(
                "{} · {about}",
                title.press
            ))]);
    }
}

/// Bring Recently played up to date.
pub(crate) fn render_recent(ui: &Ui) {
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
    let titles = {
        let now = Now {
            running: &ui.running.borrow(),
            downloading: downloading.as_deref().map(|id| (id, transfer)),
            queue: &ui.install_queue.borrow(),
        };
        let names = NameLookups {
            asked: &ui.asked_names.borrow(),
            fetching: ui.fetching_names.get(),
        };
        recents(&ui.model.borrow(), now, names)
    };
    let list = &ui.recent_games;
    if list.first_child().is_none() {
        let words = |text: &str, class: &str| {
            fold::Words::new(
                &gtk::Label::builder()
                    .label(text)
                    .xalign(0.0)
                    .ellipsize(gtk::pango::EllipsizeMode::End)
                    .margin_start(5)
                    .css_classes([class, "dim-label", "sidebar-heading"])
                    .build(),
            )
        };
        let heading = gtk::Overlay::builder()
            .child(&words("Recently played", "caption-heading"))
            .margin_top(10)
            .margin_bottom(4)
            .build();
        // The rail has a line in its place.
        heading.add_overlay(
            &gtk::Separator::builder()
                .valign(gtk::Align::Center)
                .margin_start(13)
                .margin_end(13)
                .can_target(false)
                .css_classes(["rail-line"])
                .build(),
        );
        list.append(&heading);
        list.append(&words("Games you play appear here", "caption"));
    }
    // The two labels, and then a button for each title.
    let mut above = list.first_child().and_then(|title| title.next_sibling());
    if let Some(empty) = &above {
        empty.set_visible(titles.is_empty());
    }
    let mut old = ui.recent_lines.take();
    // Also while a game is in front, and the window's focus only waits there.
    let focused = old.iter().position(|line| line.button.is_focus());
    let mut lines = Vec::new();
    for title in titles {
        let icon = ui.model.borrow().icons.get(&title.id).cloned();
        let known = old
            .iter()
            .position(|line| line.is_for(&title, icon.as_deref()));
        let line = match known {
            Some(at) => {
                let mut line = old.remove(at);
                line.show(title);
                line
            }
            None => {
                let line = Line::new(ui, &title, icon);
                list.append(&line.button);
                line
            }
        };
        if line.button.prev_sibling() != above {
            list.reorder_child_after(&line.button, above.as_ref());
        }
        above = Some(line.button.clone().upcast());
        lines.push(line);
    }
    for gone in old {
        // Or GTK gives the focus to the first button of the window.
        if gone.button.is_focus() {
            let near = focused.map_or(0, |at| at.min(lines.len().saturating_sub(1)));
            if let Some(line) = lines.get(near) {
                line.button.grab_focus();
            }
        }
        list.remove(&gone.button);
    }
    let mut all = lines.iter();
    let progress = all.find(|line| matches!(line.shown.state, State::Downloading(_)));
    let progress = progress.map(|line| line.words.downgrade());
    ui.sidebar_progress.replace(progress);
    ui.recent_lines.replace(lines);
}

fn art(ui: &Ui, id: &str, icon: Option<&Path>) -> gtk::Overlay {
    // The fallback determines the square's size. The picture fills it and
    // crops to it even when the Store supplies rectangular artwork.
    let fallback = gtk::Image::builder()
        .icon_name("applications-games-symbolic")
        .pixel_size(20)
        .width_request(40)
        .height_request(40)
        .build();
    let art = gtk::Overlay::builder()
        .child(&fallback)
        .valign(gtk::Align::Center)
        .overflow(gtk::Overflow::Hidden)
        .css_classes(["sidebar-art"])
        .build();
    let picture = gtk::Picture::builder()
        .content_fit(gtk::ContentFit::Cover)
        .can_target(false)
        .build();
    art.add_overlay(&picture);
    if let Some(path) = icon {
        textures::set_picture(&picture, path, textures::Size::Icon);
    }
    ui.art_slots
        .borrow_mut()
        .add_picture(id.to_string(), &picture, textures::Size::Icon);
    art
}

/// A button in the sidebar's footer.
pub(crate) fn entry(icon: &impl IsA<gtk::Widget>, name: &str) -> gtk::Button {
    icon.set_width_request(24);
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    content.append(icon);
    content.append(&fold::Words::new(
        &gtk::Label::builder()
            .label(name)
            .xalign(0.0)
            .margin_start(10)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .css_classes(["sidebar-label"])
            .build(),
    ));
    let button = gtk::Button::builder()
        .child(&content)
        .tooltip_text(name)
        .build();
    button.update_property(&[gtk::accessible::Property::Label(name)]);
    button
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
    let button = entry(&column, "Downloads");
    button.set_visible(false);
    button.set_widget_name("navigation-downloads");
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

#[cfg(test)]
mod tests {
    use super::*;
    use ferestre_core::paths::{Env, Paths};
    use ferestre_core::suspend;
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
    fn both(home: &Home, running: Option<&str>) -> [Vec<(String, State)>; 2] {
        let launch = stop::Launch {
            ready: true,
            ..stop::Launch::new(1, std::time::Instant::now())
        };
        let ids: Vec<String> = running.iter().map(|id| id.to_string()).collect();
        let launches = ids.iter().map(|id| (id.clone(), launch.clone())).collect();
        let model = Model::load_from(Ok(home.paths()));
        let queue = Queue::load(home.paths().state_dir()).unwrap();
        let now = Now {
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
            .map(|title| (title.name, title.state))
            .collect();
        let bar = recent::recent(&home.paths(), &ids, recent::LIMIT)
            .unwrap()
            .into_iter()
            .map(|title| (title.name, title.state))
            .collect();
        [sidebar, bar]
    }

    fn suspended(id: &str, name: &str) -> suspend::Game {
        let record = serde_json::json!({
            "id": format!("{:016x}", id.len()), "product-id": id, "name": name,
            "prefix": "/nowhere", "boot": "", "run": 1, "run-started": 1,
        });
        suspend::Game {
            record: serde_json::from_value(record).unwrap(),
            state: suspend::State::Suspended,
        }
    }

    #[test]
    fn every_suspended_game_is_on_the_list_and_said_to_be() {
        let home =
            Home(std::env::temp_dir().join(format!("ferestre-suspended-{}", launch_state::tag())));
        let ids: Vec<String> = (0..12).map(|n| home.install(n, "playable")).collect();
        for (n, id) in ids.iter().enumerate() {
            home.played(id, n as u64);
        }
        let mut queue = Queue::default();
        let job = ferestre_core::transfers::Job::new(&ids[11], "Game 11", None, true);
        queue.enqueue(job).unwrap();
        let list = |model: &Model| {
            let now = Now {
                running: &BTreeMap::new(),
                downloading: None,
                queue: &queue,
            };
            let names = NameLookups {
                asked: &Default::default(),
                fetching: false,
            };
            recents(model, now, names)
        };
        let mut model = Model::load_from(Ok(home.paths()));
        assert!(list(&model).iter().all(|title| !title.suspended));

        model.launches = vec![
            suspended(&ids[11].to_lowercase(), "Game 11"),
            suspended("9ZZELSEWHERE1", "In another folder"),
        ];
        model.launches[1].record.id = "f".repeat(16);
        let titles = list(&model);
        assert_eq!(titles.len(), recent::LIMIT);
        assert_eq!(titles[7].name, "Game 7");
        let about: Vec<String> = titles[8..].iter().map(Title::about).collect();
        // The first one's line is about its update.
        let both = [
            "Game 11 · Suspended · Queued",
            "In another folder · Suspended",
        ];
        assert_eq!(about, both);
        assert!(titles[8..].iter().all(|title| title.suspended));
        assert!(titles[8..].iter().all(|title| title.press == "Resume"));
        for game in &mut model.launches {
            game.state = suspend::State::Gone;
        }
        let titles = list(&model);
        assert_eq!(titles[9].name, "Game 9");
        assert!(titles.iter().all(|title| !title.suspended));
    }

    #[test]
    fn the_sidebar_and_the_in_game_bar_have_the_same_list() {
        let home =
            Home(std::env::temp_dir().join(format!("ferestre-recents-{}", launch_state::tag())));
        assert_eq!(both(&home, None), [vec![], vec![]]);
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

        let [sidebar, bar] = both(&home, None);
        assert_eq!(sidebar.len(), recent::LIMIT);
        assert_eq!(sidebar[0], ("Game 1".into(), State::Issues));
        assert_eq!(sidebar[2], ("Game 3".into(), State::Ready));
        assert_eq!(sidebar, bar);

        // One that runs is on it, however long ago it was played, and though it
        // never was. Only the bar has it first.
        for id in [&ids[12], &ids[0]] {
            let [mut sidebar, bar] = both(&home, Some(id));
            assert_eq!(sidebar[recent::LIMIT - 1].1, State::Running);
            sidebar.rotate_right(1);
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
        let [sidebar, bar] = both(&home, None);
        let states: Vec<State> = sidebar.iter().take(3).map(|(_, state)| *state).collect();
        assert_eq!(states, [State::Update, State::Queued, State::Unavailable]);
        assert_eq!(sidebar, bar);
    }
}
