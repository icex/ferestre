//! Move through the window with a controller, without grabbing devices or
//! injecting global input. The pads are read by `ferestre_core::bar::pads`, and
//! `ferestre_core::bar::trigger` says when the Xbox button is this window's.
use super::*;
use ferestre_core::bar::is_open as bar_is_open;
use ferestre_core::bar::pads::{self, Input, Pads, Sample};
use ferestre_core::bar::trigger::{Owner, XboxButton};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(super) enum Family {
    #[default]
    Xbox,
    PlayStation,
    DualSense,
    PlayStation3,
}
impl Family {
    fn from_sdl_type(kind: i32) -> Self {
        match kind {
            3 => Self::PlayStation3,
            4 => Self::PlayStation,
            7 => Self::DualSense,
            _ => Self::Xbox,
        }
    }
    pub(super) fn controls(
        self,
    ) -> (
        &'static str,
        &'static str,
        &'static str,
        &'static str,
        &'static str,
        &'static str,
    ) {
        match self {
            Self::Xbox => ("Ⓐ", "Ⓑ", "Ⓨ", "View ▣", "Menu ☰", "LB / RB"),
            Self::PlayStation => ("✕", "○", "△", "Share", "Options ☰", "L1 / R1"),
            Self::DualSense => ("✕", "○", "△", "Create", "Options ☰", "L1 / R1"),
            Self::PlayStation3 => ("✕", "○", "△", "Select", "Start", "L1 / R1"),
        }
    }
}

fn navigation_focus(ui: &Ui) -> bool {
    GtkWindowExt::focus(&ui.window).is_some_and(|focus| {
        focus.is_ancestor(&ui.sidebar)
            || focus.is_ancestor(&ui.recent_games)
            || focus.widget_name().starts_with("navigation-")
    })
}
fn game_name(focus: &gtk::Widget) -> Option<String> {
    let name = focus.widget_name();
    let id = name
        .strip_prefix("game-")
        .or_else(|| name.strip_prefix("feature-"))?;
    id.strip_suffix("-primary")
        .or_else(|| id.strip_suffix("-stop"))
        .or_else(|| id.strip_suffix("-more"))
        .map(str::to_owned)
}
fn focused_game(ui: &Ui) -> Option<String> {
    let mut focus = GtkWindowExt::focus(&ui.window);
    while let Some(widget) = focus {
        if let Some(id) = game_name(&widget) {
            return Some(id);
        }
        focus = widget.parent();
    }
    None
}
fn game_buttons(ui: &Ui) -> Vec<gtk::Widget> {
    fn collect(root: &gtk::Widget, out: &mut Vec<gtk::Widget>) {
        let name = root.widget_name();
        if name.starts_with("game-") && name.ends_with("-primary") && root.is_sensitive() {
            out.push(root.clone());
            return;
        }
        let mut child = root.first_child();
        while let Some(widget) = child {
            collect(&widget, out);
            child = widget.next_sibling();
        }
    }
    let mut out = vec![];
    collect(ui.content.upcast_ref(), &mut out);
    out
}
fn scroll_position(current: f64, page: f64, lower: f64, upper: f64, top: f64, height: f64) -> f64 {
    let start = top - 12.0;
    let end = top + height + 12.0;
    let wanted = if height + 24.0 > page || start < current {
        start
    } else if end > current + page {
        end - page
    } else {
        current
    };
    wanted.max(lower).min((upper - page).max(lower))
}
fn reveal_focus(ui: &Ui) -> bool {
    let Some(focus) = GtkWindowExt::focus(&ui.window).filter(|w| w.is_ancestor(&ui.content)) else {
        return true;
    };
    let Some(bounds) = focus.compute_bounds(&ui.content) else {
        return false;
    };
    let adjustment = ui.scroll.vadjustment();
    let page = adjustment.page_size();
    if page <= 0.0 || bounds.height() <= 0.0 {
        return false;
    }
    adjustment.set_value(scroll_position(
        adjustment.value(),
        page,
        adjustment.lower(),
        adjustment.upper(),
        f64::from(bounds.y()),
        f64::from(bounds.height()),
    ));
    true
}
fn reveal_on_frame(ui: &Ui) {
    let ui = ui.clone();
    let window = ui.window.clone();
    let frames = Cell::new(0u8);
    window.add_tick_callback(move |_, _| {
        frames.set(frames.get() + 1);
        // Resolve after the first layout of a newly selected section.
        if frames.get() < 2 {
            return glib::ControlFlow::Continue;
        }
        if reveal_focus(&ui) || frames.get() >= 4 {
            glib::ControlFlow::Break
        } else {
            glib::ControlFlow::Continue
        }
    });
}

/// Rebuilt tabs must retain the selected section, rather than GTK's fallback
/// focus on a neighbouring button after the previous tab widget is removed.
/// The one `by` places on from `current`, round the ends.
fn beside(sections: &[Section], current: Section, by: isize) -> Section {
    let at = sections.iter().position(|s| *s == current).unwrap_or(0);
    sections[(at as isize + by).rem_euclid(sections.len() as isize) as usize]
}

/// The tabs shown in a dialog, if it has any to choose from.
fn tabs_in(root: &gtk::Widget) -> Option<adw::ViewStack> {
    if let Some(stack) = root.downcast_ref::<adw::ViewStack>() {
        if stack.is_mapped() && stack.pages().n_items() > 1 {
            return Some(stack.clone());
        }
    }
    let mut child = root.first_child();
    while let Some(widget) = child {
        if let Some(found) = tabs_in(&widget) {
            return Some(found);
        }
        child = widget.next_sibling();
    }
    None
}

fn turn_tab(stack: &adw::ViewStack, by: isize) {
    let pages: Vec<gtk::Widget> = stack
        .pages()
        .iter::<adw::ViewStackPage>()
        .filter_map(Result::ok)
        .filter(|page| page.is_visible())
        .map(|page| page.child())
        .collect();
    let shown = stack.visible_child();
    let at = pages.iter().position(|p| Some(p) == shown.as_ref());
    if let Some(at) = at {
        let to = (at as isize + by).rem_euclid(pages.len() as isize) as usize;
        stack.set_visible_child(&pages[to]);
    }
}

pub(super) fn focus_after_render(name: &str, section: Section) -> Option<String> {
    if name.starts_with("section-") {
        Some(format!("section-{}", section.title()))
    } else if ["game-", "queue-", "recent-", "feature-", "hero-"]
        .iter()
        .any(|kind| name.starts_with(kind))
    {
        Some(name.into())
    } else {
        None
    }
}

fn owns_tab_focus(requested: Section, current: Section, pending: Option<Section>) -> bool {
    current == requested && pending == Some(requested)
}

pub(super) fn focus_section_tab(ui: &Ui, section: Section) {
    ui.pending_tab_focus.set(Some(section));
    let ui = ui.clone();
    let window = ui.window.clone();
    let frames = Cell::new(0u8);
    window.add_tick_callback(move |_, _| {
        let clear = || {
            if ui.pending_tab_focus.get() == Some(section) {
                ui.pending_tab_focus.set(None);
            }
        };
        if !owns_tab_focus(
            section,
            ui.model.borrow().section,
            ui.pending_tab_focus.get(),
        ) || is_elsewhere(&ui)
        {
            clear();
            return glib::ControlFlow::Break;
        }
        frames.set(frames.get() + 1);
        if frames.get() >= 2 {
            if let Some(tab) = named_widget(
                ui.content.upcast_ref(),
                &format!("section-{}", section.title()),
            ) {
                if tab.is_mapped() {
                    tab.grab_focus();
                    clear();
                    update_hints(&ui);
                    return glib::ControlFlow::Break;
                }
            }
        }
        if frames.get() >= 4 {
            clear();
            glib::ControlFlow::Break
        } else {
            glib::ControlFlow::Continue
        }
    });
}
/// Whether the player is in a dialog, a menu or a text field.
pub(super) fn is_elsewhere(ui: &Ui) -> bool {
    ui.window.visible_dialog().is_some()
        || focused_popup(ui).is_some()
        || GtkWindowExt::focus(&ui.window)
            .is_some_and(|w| w.is::<gtk::Editable>() || w.is::<gtk::TextView>())
}
pub(super) fn focus_content(ui: &Ui) {
    ui.pending_tab_focus.set(None);
    if let Some(dialog) = ui.window.visible_dialog() {
        if let Some(default) = dialog.default_widget() {
            dialog.set_focus(Some(&default));
        } else {
            dialog.child_focus(gtk::DirectionType::TabForward);
        }
        update_hints(ui);
        return;
    }
    ui.window.set_focus_visible(true);
    ui.split.set_show_content(true);
    if ui.model.borrow().section == Section::Friends {
        if !ui.friends.focus() {
            focus_navigation(ui);
        }
        ui.friends.wait();
        ui.window.add_css_class("controller-navigation");
        update_hints(ui);
        return;
    }
    let saved = ui.last_game_focus.borrow().clone();
    let button = saved
        .and_then(|name| {
            named_widget(ui.content.upcast_ref(), &name).or_else(|| {
                name.strip_suffix("-stop").and_then(|base| {
                    named_widget(ui.content.upcast_ref(), &format!("{base}-primary"))
                })
            })
        })
        .filter(|w| w.is_sensitive())
        .or_else(|| game_buttons(ui).into_iter().next())
        .or_else(|| {
            named_widget(
                ui.content.upcast_ref(),
                &format!("section-{}", ui.model.borrow().section.title()),
            )
        });
    if let Some(button) = button {
        if button.widget_name().starts_with("section-") {
            focus_section_tab(ui, ui.model.borrow().section);
        } else {
            button.grab_focus();
        }
    } else if !ui.content.child_focus(gtk::DirectionType::TabForward) {
        if ui.search.is_visible() {
            ui.search.grab_focus();
        } else {
            focus_navigation(ui);
        }
    }
    ui.window.set_focus_visible(true);
    ui.window.add_css_class("controller-navigation");
    reveal_focus(ui);
    reveal_on_frame(ui);
    update_hints(ui);
}
fn navigation_buttons(ui: &Ui) -> Vec<gtk::Widget> {
    let mut items: Vec<gtk::Widget> = vec![ui.account_button.clone().upcast()];
    if let Some(bell) = named_widget(ui.window.upcast_ref(), "navigation-notifications") {
        items.push(bell);
    }
    for index in 0..Section::NAV.len() {
        if let Some(row) = ui.sidebar.row_at_index(index as i32) {
            items.push(row.upcast());
        }
    }
    let mut recent = ui.recent_games.first_child();
    while let Some(widget) = recent {
        if widget.widget_name().starts_with("recent-") {
            items.push(widget.clone());
        }
        recent = widget.next_sibling();
    }
    for name in [
        "navigation-downloads",
        "navigation-fold",
        "navigation-settings",
    ] {
        if let Some(button) = named_widget(ui.window.upcast_ref(), name).filter(|b| b.is_visible())
        {
            items.push(button);
        }
    }
    items
}
fn focus_navigation(ui: &Ui) {
    if ui.split.is_collapsed() {
        ui.split.set_show_content(false);
    }
    if let Some(row) = ui
        .sidebar
        .selected_row()
        .or_else(|| ui.sidebar.row_at_index(0))
    {
        row.grab_focus();
    }
    ui.window.set_focus_visible(true);
    ui.window.add_css_class("controller-navigation");
    update_hints(ui);
}
fn activate_navigation(ui: &Ui) {
    let Some(focus) = GtkWindowExt::focus(&ui.window) else {
        return;
    };
    // Into the section already shown: back to the tab it is on.
    let shown = ui.sidebar.selected_row().is_some_and(|row| {
        row == focus
            && Section::NAV.get(row.index() as usize) == Some(&ui.model.borrow().section.nav())
    });
    if shown {
        ui.split.set_show_content(true);
        let ui = ui.clone();
        glib::idle_add_local_once(move || focus_content(&ui));
        return;
    }
    let enter_games =
        focus.is_ancestor(&ui.sidebar) || focus.widget_name() == "navigation-settings";
    activate(ui, &focus);
    if enter_games {
        let ui = ui.clone();
        glib::idle_add_local_once(move || focus_content(&ui));
    }
}
fn move_navigation(ui: &Ui, down: bool) {
    let buttons = navigation_buttons(ui);
    if buttons.is_empty() {
        return;
    }
    let focus = GtkWindowExt::focus(&ui.window);
    let index = buttons
        .iter()
        .position(|w| focus.as_ref() == Some(w))
        .unwrap_or(1);
    let next = if down {
        (index + 1).min(buttons.len() - 1)
    } else {
        index.saturating_sub(1)
    };
    buttons[next].grab_focus();
}
#[derive(Clone, Copy, Debug)]
struct Rect {
    x: f32,
    y: f32,
    width: f32,
    height: f32,
}
fn spatial_target(rects: &[Rect], current: usize, action: Action) -> Option<usize> {
    let from = rects.get(current)?;
    let center = |r: &Rect| (r.x + r.width / 2.0, r.y + r.height / 2.0);
    let score = |to: &Rect| -> Option<(u8, f32, f32)> {
        let (a, b) = center(from);
        let (x, y) = center(to);
        let (gap, overlap, cross) = match action {
            Action::Left if to.x + to.width <= from.x + 1.0 => (
                from.x - (to.x + to.width),
                to.y < from.y + from.height && to.y + to.height > from.y,
                (y - b).abs(),
            ),
            Action::Right if to.x >= from.x + from.width - 1.0 => (
                to.x - (from.x + from.width),
                to.y < from.y + from.height && to.y + to.height > from.y,
                (y - b).abs(),
            ),
            Action::Up if to.y + to.height <= from.y + 1.0 => (
                from.y - (to.y + to.height),
                to.x < from.x + from.width && to.x + to.width > from.x,
                (x - a).abs(),
            ),
            Action::Down if to.y >= from.y + from.height - 1.0 => (
                to.y - (from.y + from.height),
                to.x < from.x + from.width && to.x + to.width > from.x,
                (x - a).abs(),
            ),
            _ => return None,
        };
        Some((u8::from(!overlap), gap.max(0.0), cross))
    };
    rects
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != current)
        .filter_map(|(i, r)| score(r).map(|score| (i, score)))
        .min_by(|a, b| {
            a.1 .0
                .cmp(&b.1 .0)
                .then(a.1 .1.total_cmp(&b.1 .1))
                .then(a.1 .2.total_cmp(&b.1 .2))
        })
        .map(|(i, _)| i)
}
fn is_control(root: &gtk::Widget) -> bool {
    root.is::<gtk::SearchEntry>()
        || root.is::<gtk::Entry>()
        || root.is::<gtk::Text>()
        || root.is::<gtk::DropDown>()
        || root.is::<gtk::Button>()
        || root.is::<gtk::Switch>()
        || root.is::<gtk::CheckButton>()
        || root.is::<gtk::TextView>()
        // The row takes the focus; the switch or list inside it does not.
        || root.is::<adw::SwitchRow>()
        || root.is::<adw::ComboRow>()
}
fn move_surface(root: &gtk::Widget, focus: Option<gtk::Widget>, action: Action) {
    fn collect(root: &gtk::Widget, out: &mut Vec<gtk::Widget>) {
        if !root.is_visible() || !root.is_mapped() || !root.is_sensitive() {
            return;
        }
        if is_control(root) {
            out.push(root.clone());
            return;
        }
        let mut child = root.first_child();
        while let Some(widget) = child {
            collect(&widget, out);
            child = widget.next_sibling();
        }
    }
    let mut controls = vec![];
    collect(root, &mut controls);
    let Some(focus) = focus else {
        root.child_focus(gtk::DirectionType::TabForward);
        return;
    };
    let Some(index) = controls
        .iter()
        .position(|w| *w == focus || focus.is_ancestor(w) || w.is_ancestor(&focus))
    else {
        // The text of a question that has no answer to start from.
        if let Some(first) = controls.first() {
            first.grab_focus();
        }
        return;
    };
    let bounds: Option<Vec<Rect>> = controls
        .iter()
        .map(|w| {
            w.compute_bounds(root).map(|r| Rect {
                x: r.x(),
                y: r.y(),
                width: r.width(),
                height: r.height(),
            })
        })
        .collect();
    let next = bounds.and_then(|rects| spatial_target(&rects, index, action));
    let page = long_page(root);
    // Above a scrolled page, Up brings the page back before leaving it.
    let rewind = action == Action::Up
        && page
            .as_ref()
            .is_some_and(|p| !focus.is_ancestor(p) && p.vadjustment().value() > 0.0);
    match (next, page) {
        (Some(next), _) if !rewind => {
            controls[next].grab_focus();
        }
        // A page with nothing more to focus that way is read by scrolling.
        (_, Some(page)) if matches!(action, Action::Up | Action::Down) => {
            scroll_page(&page, action == Action::Down, 0.6);
        }
        _ => (),
    }
}
/// The page in `root` that is longer than what is shown of it.
fn long_page(root: &gtk::Widget) -> Option<gtk::ScrolledWindow> {
    if !root.is_mapped() {
        return None;
    }
    if let Some(page) = root.downcast_ref::<gtk::ScrolledWindow>() {
        let adjustment = page.vadjustment();
        if adjustment.upper() - adjustment.lower() > adjustment.page_size() + 1.0 {
            return Some(page.clone());
        }
    }
    let mut child = root.first_child();
    while let Some(widget) = child {
        if let Some(page) = long_page(&widget) {
            return Some(page);
        }
        child = widget.next_sibling();
    }
    None
}
/// Let the arrow keys read a dialog that is longer than the window, as the
/// D-pad does: there is nothing in its text that could have the focus.
pub(super) fn scroll_with_keys(dialog: &adw::Dialog) {
    let keys = gtk::EventControllerKey::new();
    keys.connect_key_pressed(|keys, key, _, _| {
        let action = match key {
            gdk::Key::Up | gdk::Key::KP_Up => Action::Up,
            gdk::Key::Down | gdk::Key::KP_Down => Action::Down,
            gdk::Key::Page_Up | gdk::Key::KP_Page_Up => Action::PageUp,
            gdk::Key::Page_Down | gdk::Key::KP_Page_Down => Action::PageDown,
            _ => return glib::Propagation::Proceed,
        };
        let Some(dialog) = keys.widget().and_downcast::<adw::Dialog>() else {
            return glib::Propagation::Proceed;
        };
        match action {
            Action::Up | Action::Down => move_dialog(&dialog, action),
            _ => {
                if let Some(page) = long_page(dialog.upcast_ref()) {
                    scroll_page(&page, action == Action::PageDown, 0.9);
                }
            }
        }
        glib::Propagation::Stop
    });
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    dialog.add_controller(keys);
}
fn scroll_page(page: &gtk::ScrolledWindow, down: bool, part: f64) {
    let adjustment = page.vadjustment();
    let step = adjustment.page_size() * part;
    adjustment.set_value(adjustment.value() + if down { step } else { -step });
}
fn move_dialog(dialog: &adw::Dialog, action: Action) {
    move_surface(dialog.upcast_ref(), dialog.focus(), action);
}
fn main_controls(ui: &Ui) -> Vec<gtk::Widget> {
    fn collect(ui: &Ui, root: &gtk::Widget, out: &mut Vec<gtk::Widget>) {
        // A subtree that cannot take focus (the notifications, until F6) is
        // not somewhere the D-pad can go.
        if !root.is_visible()
            || !root.is_mapped()
            || !root.is_sensitive()
            || !root.can_focus()
            || root.is_ancestor(&ui.sidebar)
            || root.is_ancestor(&ui.recent_games)
            || root.widget_name().starts_with("navigation-")
            || root.is::<gtk::WindowControls>()
        {
            return;
        }
        if is_control(root) {
            out.push(root.clone());
            return;
        }
        let mut child = root.first_child();
        while let Some(widget) = child {
            collect(ui, &widget, out);
            child = widget.next_sibling();
        }
    }
    let mut controls = vec![];
    collect(ui, ui.window.upcast_ref(), &mut controls);
    controls
}
fn move_main(ui: &Ui, action: Action) -> bool {
    let Some(focus) = GtkWindowExt::focus(&ui.window) else {
        focus_content(ui);
        return true;
    };
    // Left and Right on the Home hero turn it; Left on its first title goes
    // to the navigation, as Left from the first column does.
    if focus.has_css_class("hero-centre") && matches!(action, Action::Left | Action::Right) {
        if action == Action::Left && focus.has_css_class("hero-first") {
            focus_navigation(ui);
            return true;
        }
        let name = if action == Action::Left {
            "hero-previous"
        } else {
            "hero-next"
        };
        if let Some(button) = named_widget(ui.content.upcast_ref(), name)
            .filter(|b| b.is_visible())
            .and_then(|b| b.downcast::<gtk::Button>().ok())
        {
            button.emit_clicked();
            return true;
        }
    }
    if matches!(action, Action::Up | Action::Down)
        && ui.friends.read_on(&focus, action == Action::Down)
    {
        return true;
    }
    endless::around(ui, &focus);
    let mut buttons = main_controls(ui);
    // A tile's menu has a button of its own on a controller and a key on a
    // keyboard; in the way of the next tile it only slows moving through them.
    // It stays where a tile has nothing else to go to.
    let games: std::collections::BTreeSet<String> = buttons
        .iter()
        .filter(|w| !w.widget_name().ends_with("-more"))
        .filter_map(game_name)
        .collect();
    buttons.retain(|w| {
        *w == focus
            || focus.is_ancestor(w)
            || !w.has_css_class(friends_ui::MORE)
                && !std::iter::successors(Some(w.clone()), |w| w.parent())
                    .take(2)
                    .filter(|w| w.widget_name().ends_with("-more"))
                    .any(|w| game_name(&w).is_some_and(|id| games.contains(&id)))
    });
    let Some(index) = buttons
        .iter()
        .position(|w| *w == focus || focus.is_ancestor(w))
    else {
        return false;
    };
    let bounds: Option<Vec<Rect>> = buttons
        .iter()
        .map(|w| {
            w.compute_bounds(&ui.window).map(|r| Rect {
                x: r.x(),
                y: r.y(),
                width: r.width(),
                height: r.height(),
            })
        })
        .collect();
    let Some(bounds) = bounds else { return false };
    // The active transfer bar belongs to the content navigation region.
    // Keeping it outside this set traps horizontal movement on the queue
    // and can skip its Pause/Stop controls at taller window sizes.
    // On the Friends page each side is a region.
    let region = |w: &gtk::Widget| {
        let is_content = w.is_ancestor(&ui.content) || w.is_ancestor(&ui.download.root);
        (is_content, ui.friends.pane(w))
    };
    let here = region(&focus);
    let next = if here != (false, None) {
        let indices: Vec<usize> = buttons
            .iter()
            .enumerate()
            .filter(|(_, w)| region(w) == here)
            .map(|(i, _)| i)
            .collect();
        let local: Vec<Rect> = indices.iter().map(|i| bounds[*i]).collect();
        let current = indices.iter().position(|i| *i == index).unwrap();
        spatial_target(&local, current, action)
            .map(|i| indices[i])
            .or_else(|| {
                if matches!(action, Action::Up | Action::Down) {
                    spatial_target(&bounds, index, action)
                        .filter(|i| ui.friends.pane(&buttons[*i]).is_none())
                } else {
                    None
                }
            })
    } else {
        spatial_target(&bounds, index, action)
    };
    if let Some(next) = next {
        buttons[next].grab_focus();
    } else if matches!(action, Action::Left | Action::Right)
        && ui.friends.cross(&focus, action == Action::Right)
    {
    } else if action == Action::Left {
        focus_navigation(ui);
    }
    true
}
pub(super) fn update_hints(ui: &Ui) {
    if let Some(focus) = GtkWindowExt::focus(&ui.window) {
        if focus.widget_name().starts_with("game-") && focus.widget_name().ends_with("-primary") {
            *ui.last_game_focus.borrow_mut() = Some(focus.widget_name().to_string());
        }
    }
    let family = ui.controller_family.get();
    let (a, b, y, view, menu, shoulders) = family.controls();
    let badge = |glyph: &str, color: &str| {
        format!("<span foreground='{color}' weight='bold'>{glyph}</span>")
    };
    let a = badge(
        a,
        if family != Family::Xbox {
            "#8ebdff"
        } else {
            "#8bd77b"
        },
    );
    let b = badge(b, "#ff929e");
    let y = badge(
        y,
        if family != Family::Xbox {
            "#8bd7bd"
        } else {
            "#f2d16b"
        },
    );
    let banner =
        GtkWindowExt::focus(&ui.window).is_some_and(|f| f.widget_name().starts_with("feature-"));
    let action = focused_game(ui)
        .filter(|_| !banner)
        .and_then(|id| ui.game_actions.borrow().get(&id).cloned())
        .unwrap_or_else(|| if banner { "Details" } else { "Select" }.into());
    let action =
        if GtkWindowExt::focus(&ui.window).is_some_and(|f| f.widget_name().ends_with("-stop")) {
            "Stop".into()
        } else {
            action
        };
    let home = if family == Family::Xbox {
        "Xbox / Home"
    } else {
        "PS"
    };
    let dialog = ui.window.visible_dialog();
    let markup = if dialog.is_some() || focused_popup(ui).is_some() {
        let tabs = match dialog.and_then(|d| tabs_in(d.upcast_ref())) {
            Some(_) => format!("   ·   {shoulders} Tabs"),
            None => String::new(),
        };
        format!("D-pad  Choose   ·   {a} Select   ·   {b} Back / Close{tabs}")
    } else if navigation_focus(ui) {
        let is_friends = ui.model.borrow().section == Section::Friends;
        let (page, back) = if is_friends {
            ("Friends", "friends")
        } else {
            ("Games", "games")
        };
        format!("↑ / ↓  Choose section   ·   →  {page}   ·   {a} Open   ·   {b} Return to {back}   ·   {view} Navigation")
    } else {
        let section = ui.model.borrow().section.nav();
        let tabs = handheld::top_bar(ui) || matches!(section, Section::Library | Section::Friends);
        let turns = if tabs { "Tabs" } else { "Sections" };
        format!("D-pad / Left stick  Move   ·   {a} {}   ·   {b} Back   ·   {y} Search   ·   {view} Navigation   ·   {menu} More   ·   {shoulders} {turns}", glib::markup_escape_text(&action))
    };
    let markup = format!("{markup}   ·   {home} Ferestre");
    if ui.controller_hints.label().as_str() != markup {
        ui.controller_hints.set_markup(&markup);
    }
    ui.controller_hints
        .set_visible(ui.controller_connected.get() && ui.controller_in_use.get());
}
/// The mouse or the keyboard is in use: its help is not a controller's.
fn controller_put_down(ui: &Ui) {
    if ui.controller_in_use.replace(false) {
        update_hints(ui);
    }
}
pub(super) fn show_help(ui: &Ui) {
    let (a, b, y, view, menu, shoulders) = ui.controller_family.get().controls();
    let home = if ui.controller_family.get() == Family::Xbox {
        "Xbox / Home"
    } else {
        "PS"
    };
    let text = format!("{home}: bring Ferestre to the front while a game is running, or open the in-game bar if the game has it.\n\nD-pad or left stick: move between games.\n\n{a}: select or launch the highlighted game.\n{b}: go back or close a menu.\n{y}: search.\n{view}: open or close navigation.\n{menu}: options for the highlighted game or friend.\n{shoulders}: change tabs, or sections where there are none.\nTriggers: a page up or down a list.\n\nIn navigation, ↑/↓ chooses a section; → or {a} opens its games. ← from the first game returns to navigation.\n\nFullscreen is available in the window header (keyboard F11).");
    let dialog = adw::AlertDialog::new(Some("Controller controls"), Some(&text));
    dialog.add_response("close", "Close");
    dialog.set_close_response("close");
    dialog.present(Some(&ui.window));
}

#[derive(Default)]
struct Controllers(BTreeMap<i32, Mapper>);
impl Controllers {
    /// Keep to the pads there are. What a new one has held counts from its
    /// next press.
    fn sample(&mut self, samples: &[Sample]) {
        self.0.retain(|id, _| samples.iter().any(|s| s.id == *id));
        for sample in samples {
            self.0.entry(sample.id).or_insert_with(|| {
                let mut mapper = Mapper::default();
                mapper.suppress(sample.input);
                mapper
            });
        }
    }
    fn suppress(&mut self, samples: &[Sample]) {
        for sample in samples {
            if let Some(mapper) = self.0.get_mut(&sample.id) {
                mapper.suppress(sample.input);
            }
        }
    }
    fn actions(&mut self, samples: &[Sample], now: Instant) -> Vec<(Family, Action)> {
        samples
            .iter()
            .flat_map(|sample| {
                self.0
                    .get_mut(&sample.id)
                    .unwrap()
                    .actions(sample.input, now)
                    .into_iter()
                    .map(|action| (Family::from_sdl_type(sample.kind), action))
            })
            .collect()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Up,
    Down,
    Left,
    Right,
    Accept,
    Back,
    Search,
    Previous,
    Next,
    Fullscreen,
    Navigation,
    Options,
    PageUp,
    PageDown,
}
#[derive(Default)]
struct Mapper {
    previous: u16,
    /// View or Menu went down, and acts at this time or when it is let go.
    waiting: Option<(Action, Instant)>,
    direction: Option<Action>,
    repeat: Option<Instant>,
    repeats: u32,
}
/// View and Menu together are the in-game bar's: neither acts then.
const PAIR: u16 = pads::VIEW | pads::MENU;
/// How long one of them waits for the other.
const TOGETHER: Duration = Duration::from_millis(200);
impl Mapper {
    fn actions(&mut self, input: Input, now: Instant) -> Vec<Action> {
        let held = |button: u32| (input.buttons & (1u16 << button)) != 0u16;
        let mut result = Vec::new();
        for (button, action) in [
            (0, Action::Accept),
            (1, Action::Back),
            (3, Action::Search),
            (9, Action::Previous),
            (10, Action::Next),
        ] {
            if held(button) && self.previous & (1u16 << button) == 0u16 {
                result.push(action);
            }
        }
        let pair = input.buttons & PAIR;
        let pressed = pair & !self.previous;
        if pair == PAIR {
            self.waiting = None;
        } else if pressed != 0 {
            let action = if pressed == pads::VIEW {
                Action::Navigation
            } else {
                Action::Options
            };
            self.waiting = Some((action, now + TOGETHER));
        }
        if let Some((action, at)) = self.waiting {
            if pair == 0 || now >= at {
                result.push(action);
                self.waiting = None;
            }
        }
        let direction = if held(11) || input.y < -18000 {
            Some(Action::Up)
        } else if held(12) || input.y > 18000 {
            Some(Action::Down)
        } else if held(13) || input.x < -18000 {
            Some(Action::Left)
        } else if held(14) || input.x > 18000 {
            Some(Action::Right)
        } else if input.left > 16000 {
            Some(Action::PageUp)
        } else if input.right > 16000 {
            Some(Action::PageDown)
        } else {
            None
        };
        if direction != self.direction {
            if let Some(direction) = direction {
                result.push(direction);
            }
            self.repeat = direction.map(|_| now + Duration::from_millis(400));
            self.repeats = 0;
        } else if self.repeat.is_some_and(|at| now >= at) {
            if let Some(direction) = direction {
                result.push(direction);
                self.repeats += 1;
                // Faster the longer it is held: lists are long.
                let next = match (direction, self.repeats) {
                    (Action::PageUp | Action::PageDown, _) => 260,
                    (_, ..10) => 120,
                    _ => 75,
                };
                self.repeat = Some(now + Duration::from_millis(next));
            }
        }
        self.previous = input.buttons;
        self.direction = direction;
        result
    }
    fn suppress(&mut self, input: Input) {
        self.previous = input.buttons;
        self.waiting = None;
        self.direction = None;
        self.repeat = None;
    }
}
fn focused_popup(ui: &Ui) -> Option<gtk::Popover> {
    let mut node = GtkWindowExt::focus(&ui.window);
    while let Some(widget) = node {
        if let Ok(popover) = widget.clone().downcast::<gtk::Popover>() {
            return Some(popover);
        }
        node = widget.parent();
    }
    None
}
fn active_app_window(ui: &Ui) -> Option<gtk::Window> {
    gtk::Window::list_toplevels()
        .into_iter()
        .filter_map(|w| w.downcast::<gtk::Window>().ok())
        .find(|window| {
            if !window.is_active() {
                return false;
            }
            let mut current = Some(window.clone());
            for _ in 0..12 {
                let Some(window) = current else { break };
                if window == ui.window.clone().upcast::<gtk::Window>()
                    || window
                        .application()
                        .is_some_and(|a| Some(a) == ui.window.application())
                {
                    return true;
                }
                current = window.transient_for();
            }
            false
        })
}
fn dropdown_for(focus: &gtk::Widget) -> Option<gtk::DropDown> {
    let mut current = Some(focus.clone());
    while let Some(widget) = current {
        if let Some(dropdown) = widget.downcast_ref::<gtk::DropDown>() {
            return Some(dropdown.clone());
        }
        if let Some(row) = widget.downcast_ref::<adw::ActionRow>() {
            if let Some(dropdown) = row
                .activatable_widget()
                .and_then(|w| w.downcast::<gtk::DropDown>().ok())
            {
                return Some(dropdown);
            }
        }
        current = widget.parent();
    }
    None
}
/// A list of options: a dropdown, or a row that is one.
#[derive(Clone)]
enum Options {
    DropDown(gtk::DropDown),
    Row(adw::ComboRow),
}
impl Options {
    fn model(&self) -> Option<gio::ListModel> {
        match self {
            Self::DropDown(w) => w.model(),
            Self::Row(w) => w.model(),
        }
    }
    fn selected(&self) -> u32 {
        match self {
            Self::DropDown(w) => w.selected(),
            Self::Row(w) => w.selected(),
        }
    }
    fn select(&self, index: u32) {
        match self {
            Self::DropDown(w) => w.set_selected(index),
            Self::Row(w) => w.set_selected(index),
        }
    }
    fn is_mapped(&self) -> bool {
        match self {
            Self::DropDown(w) => w.is_mapped(),
            Self::Row(w) => w.is_mapped(),
        }
    }
    fn title(&self) -> Option<glib::GString> {
        match self {
            Self::DropDown(w) => w.tooltip_text(),
            Self::Row(w) => Some(w.title()),
        }
    }
}
fn choose_option(dropdown: &Options, parent: &gtk::Window) -> bool {
    let Some(model) = dropdown.model() else {
        return false;
    };
    let choices: Option<Vec<String>> = (0..model.n_items())
        .map(|i| {
            model
                .item(i)?
                .downcast::<gtk::StringObject>()
                .ok()
                .map(|s| s.string().to_string())
        })
        .collect();
    let Some(choices) = choices.filter(|v| !v.is_empty()) else {
        return false;
    };
    let dialog = adw::Dialog::builder()
        .title(dropdown.title().as_deref().unwrap_or("Choose an option"))
        .content_width(480)
        .content_height(360)
        .build();
    let page = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(10)
        .margin_top(18)
        .margin_bottom(18)
        .margin_start(18)
        .margin_end(18)
        .build();
    page.append(
        &gtk::Label::builder()
            .label(dialog.title())
            .xalign(0.0)
            .css_classes(["title-2"])
            .build(),
    );
    let list = gtk::Box::new(gtk::Orientation::Vertical, 8);
    let mut selected = None;
    for (index, label) in choices.into_iter().enumerate() {
        let button = gtk::Button::builder()
            .label(&label)
            .height_request(48)
            .build();
        if dropdown.selected() == index as u32 {
            button.add_css_class("suggested-action");
            selected = Some(button.clone());
        }
        let (dropdown, dialog) = (dropdown.clone(), dialog.downgrade());
        button.connect_clicked(move |_| {
            let same = dropdown
                .model()
                .and_then(|m| m.item(index as u32))
                .and_then(|v| v.downcast::<gtk::StringObject>().ok())
                .is_some_and(|v| v.string() == label);
            if dropdown.is_mapped() && same {
                dropdown.select(index as u32);
            }
            if let Some(dialog) = dialog.upgrade() {
                dialog.close();
            }
        });
        list.append(&button);
    }
    page.append(
        &gtk::ScrolledWindow::builder()
            .vexpand(true)
            .child(&list)
            .build(),
    );
    let cancel = gtk::Button::with_label("Cancel");
    let weak = dialog.downgrade();
    cancel.connect_clicked(move |_| {
        if let Some(dialog) = weak.upgrade() {
            dialog.close();
        }
    });
    page.append(&cancel);
    dialog.set_child(Some(&page));
    if let Some(selected) = selected {
        dialog.set_focus(Some(&selected));
    }
    dialog.present(Some(parent));
    true
}
fn activate(ui: &Ui, focus: &gtk::Widget) {
    let parent = focus
        .root()
        .and_downcast::<gtk::Window>()
        .unwrap_or_else(|| ui.window.clone().upcast());
    if let Some(dropdown) = dropdown_for(focus) {
        if choose_option(&Options::DropDown(dropdown), &parent) {
            return;
        }
    }
    if let Some(row) = focus.downcast_ref::<adw::ComboRow>() {
        if choose_option(&Options::Row(row.clone()), &parent) {
            return;
        }
    }
    if let Some(row) = focus.downcast_ref::<adw::SwitchRow>() {
        row.set_active(!row.is_active());
        return;
    }
    if let Some(view) = focus.downcast_ref::<gtk::TextView>() {
        if view.is_editable() {
            text_input::open_view(ui, view, &parent);
        }
    } else if let Ok(editable) = focus.clone().dynamic_cast::<gtk::Editable>() {
        if editable.is_editable() {
            let parent = focus
                .root()
                .and_downcast::<gtk::Window>()
                .unwrap_or_else(|| ui.window.clone().upcast());
            text_input::open(ui, &editable, &parent);
        }
    } else if let Some(switch) = focus.downcast_ref::<gtk::Switch>() {
        switch.set_active(!switch.is_active());
    } else if let Some(check) = focus.downcast_ref::<gtk::CheckButton>() {
        check.set_active(!check.is_active());
    } else if let Some(button) = focus.downcast_ref::<gtk::Button>() {
        // Widget::activate animates GtkButton for 250 ms and merges a second
        // activation during that interval. Controller edges are already
        // debounced; each Accept must commit once, including repeated letters.
        button.emit_clicked();
    } else {
        focus.activate();
    }
}
fn dispatch(ui: &Ui, action: Action) {
    ui.pending_tab_focus.set(None);
    ui.window.set_focus_visible(true);
    ui.window.add_css_class("controller-navigation");
    if let Some(active) =
        active_app_window(ui).filter(|w| *w != ui.window.clone().upcast::<gtk::Window>())
    {
        active.set_focus_visible(true);
        active.add_css_class("controller-navigation");
        let dialog = active
            .downcast_ref::<adw::Window>()
            .and_then(|w| w.visible_dialog());
        let focus = dialog
            .as_ref()
            .and_then(|d| d.focus())
            .or_else(|| GtkWindowExt::focus(&active));
        let mut node = focus.clone();
        let mut popup = None;
        while let Some(widget) = node {
            if let Some(popover) = widget.downcast_ref::<gtk::Popover>() {
                popup = Some(popover.clone());
                break;
            }
            node = widget.parent();
        }
        match action {
            Action::Up | Action::Down | Action::Left | Action::Right => {
                let direction = match action {
                    Action::Up => gtk::DirectionType::Up,
                    Action::Down => gtk::DirectionType::Down,
                    Action::Left => gtk::DirectionType::Left,
                    _ => gtk::DirectionType::Right,
                };
                if let Some(popup) = popup {
                    popup.child_focus(direction);
                } else if let Some(dialog) = dialog {
                    move_dialog(&dialog, action);
                } else {
                    move_surface(active.upcast_ref(), focus.clone(), action);
                }
            }
            Action::Accept => {
                if let Some(focus) = focus {
                    activate(ui, &focus);
                }
            }
            Action::Back => {
                if let Some(popup) = popup {
                    popup.popdown();
                } else if let Some(dialog) = dialog {
                    dialog.close();
                } else {
                    active.close();
                }
            }
            _ => (),
        }
        return;
    }
    let dialog = ui.window.visible_dialog();
    match action {
        Action::Up | Action::Down | Action::Left | Action::Right => {
            let direction = match action {
                Action::Up => gtk::DirectionType::Up,
                Action::Down => gtk::DirectionType::Down,
                Action::Left => gtk::DirectionType::Left,
                _ => gtk::DirectionType::Right,
            };
            if let Some(popover) = focused_popup(ui) {
                popover.child_focus(direction);
            } else if let Some(dialog) = dialog {
                move_dialog(&dialog, action);
            } else if navigation_focus(ui) {
                match action {
                    Action::Right => {
                        let focus = GtkWindowExt::focus(&ui.window);
                        if focus.as_ref().is_some_and(|w| {
                            w.is_ancestor(&ui.sidebar) || w.widget_name() == "navigation-settings"
                        }) {
                            activate_navigation(ui);
                        } else {
                            focus_content(ui);
                        }
                    }
                    Action::Up | Action::Down => move_navigation(ui, action == Action::Down),
                    _ => (),
                }
            } else if !move_main(ui, action)
                && !ui.window.child_focus(direction)
                && action == Action::Left
            {
                focus_navigation(ui);
            }
        }
        Action::Accept if dialog.is_none() && navigation_focus(ui) => activate_navigation(ui),
        Action::Accept => {
            if let Some(focus) = dialog
                .as_ref()
                .and_then(|d| d.focus())
                .or_else(|| GtkWindowExt::focus(&ui.window))
            {
                // Library tabs keep focus on their selected tab. Moving Down
                // enters the games; an idle focus_content here would override
                // the tab restoration scheduled during the redraw.
                let enter = focus.widget_name().starts_with("fullscreen-nav-");
                activate(ui, &focus);
                if enter {
                    let ui = ui.clone();
                    glib::idle_add_local_once(move || focus_content(&ui));
                }
            } else {
                focus_content(ui);
            }
        }
        Action::Back => {
            if let Some(dialog) = dialog {
                dialog.close();
                return;
            }
            let mut ancestor = GtkWindowExt::focus(&ui.window);
            while let Some(widget) = ancestor {
                if let Some(popover) = widget.downcast_ref::<gtk::Popover>() {
                    popover.popdown();
                    focus_content(ui);
                    return;
                }
                ancestor = widget.parent();
            }
            if ui.toasts.has_focus() {
                ui.toasts.dismiss_focused();
                focus_content(ui);
                return;
            }
            if navigation_focus(ui) {
                focus_content(ui);
            } else if !ui.friends.back() {
                focus_navigation(ui);
            }
        }
        Action::Navigation if dialog.is_none() => {
            if navigation_focus(ui) {
                focus_content(ui);
            } else {
                focus_navigation(ui);
            }
        }
        Action::Options if dialog.is_none() => {
            if let Some(id) = focused_game(ui) {
                if let Some(menu) =
                    named_widget(ui.content.upcast_ref(), &format!("game-{id}-more"))
                        .and_then(|w| w.downcast::<gtk::MenuButton>().ok())
                {
                    menu.popup();
                    if let Some(popover) = menu.popover() {
                        popover.child_focus(gtk::DirectionType::TabForward);
                    }
                }
            } else {
                ui.friends.options();
            }
        }
        Action::Search
            if dialog.is_none()
                && ui.model.borrow().section == Section::Friends
                && ui.friends.focus_search() =>
        {
            ui.split.set_show_content(true);
        }
        Action::Search if dialog.is_none() => {
            if !ui.search.is_visible() {
                select_section(ui, Section::Library);
            }
            ui.split.set_show_content(true);
            ui.search.grab_focus();
        }
        Action::Previous | Action::Next => {
            let by = if action == Action::Next { 1 } else { -1 };
            if let Some(dialog) = dialog {
                if let Some(stack) = tabs_in(dialog.upcast_ref()) {
                    turn_tab(&stack, by);
                    if dialog.focus().is_none_or(|f| !f.is_mapped()) {
                        dialog.child_focus(gtk::DirectionType::TabForward);
                    }
                }
            } else {
                // The tabs in view, or else the sidebar's sections.
                let current = ui.model.borrow().section;
                if current == Section::Friends && !handheld::top_bar(ui) {
                    ui.friends.turn_tab();
                    update_hints(ui);
                    return;
                }
                let section = if handheld::top_bar(ui) {
                    beside(&handheld::SECTIONS, current, by)
                } else if current.nav() == Section::Library {
                    beside(&Section::LIBRARY_TABS, current, by)
                } else {
                    beside(&Section::NAV, current, by).landing()
                };
                select_section(ui, section);
                focus_content(ui);
            }
        }
        Action::PageUp | Action::PageDown if dialog.is_none() && focused_popup(ui).is_none() => {
            let down = action == Action::PageDown;
            if ui.model.borrow().section == Section::Friends {
                ui.friends.jump(down);
                update_hints(ui);
                return;
            }
            let focus = GtkWindowExt::focus(&ui.window);
            if !focus.is_some_and(|focus| endless::jump(ui, &focus, down)) {
                let adjustment = ui.scroll.vadjustment();
                let step = adjustment.page_size() * 0.8;
                adjustment.set_value(adjustment.value() + if down { step } else { -step });
                update_hints(ui);
                return;
            }
        }
        Action::Fullscreen if dialog.is_none() => {
            if ui.window.is_fullscreen() {
                ui.window.unfullscreen();
            } else {
                ui.window.fullscreen();
            }
        }
        _ => (),
    }
    reveal_focus(ui);
    reveal_on_frame(ui);
    update_hints(ui);
}
pub(super) fn install(ui: &Ui) {
    let keys = gtk::EventControllerKey::new();
    let key_ui = ui.clone();
    keys.connect_key_pressed(move |_, key, _, modifiers| {
        focus_return::used(&key_ui);
        key_ui.pending_tab_focus.set(None);
        controller_put_down(&key_ui);
        effects::set_steered(true);
        if key == gdk::Key::F11 {
            dispatch(&key_ui, Action::Fullscreen);
            return glib::Propagation::Stop;
        }
        if key == gdk::Key::F6 {
            // Content, then navigation, then the notifications when there are
            // any, then content again.
            if GtkWindowExt::focus(&key_ui.window).is_some_and(|w| {
                w.is_ancestor(&key_ui.content) || w.is_ancestor(&key_ui.friends.root)
            }) {
                focus_navigation(&key_ui);
            } else if navigation_focus(&key_ui)
                && !key_ui.toasts.is_empty()
                && key_ui.toasts.focus_newest()
            {
                key_ui.window.set_focus_visible(true);
                update_hints(&key_ui);
            } else {
                focus_content(&key_ui);
            }
            return glib::Propagation::Stop;
        }
        if key == gdk::Key::Menu {
            dispatch(&key_ui, Action::Options);
            return glib::Propagation::Stop;
        }
        if key == gdk::Key::Escape {
            dispatch(&key_ui, Action::Back);
            return glib::Propagation::Stop;
        }
        if key_ui.window.visible_dialog().is_none()
            && focused_popup(&key_ui).is_none()
            && GtkWindowExt::focus(&key_ui.window).is_none_or(|w| !w.is::<gtk::Editable>())
        {
            let action = match key {
                gdk::Key::Up => Some(Action::Up),
                gdk::Key::Down => Some(Action::Down),
                gdk::Key::Left => Some(Action::Left),
                gdk::Key::Right => Some(Action::Right),
                gdk::Key::Page_Up => Some(Action::PageUp),
                gdk::Key::Page_Down => Some(Action::PageDown),
                gdk::Key::Return | gdk::Key::space if navigation_focus(&key_ui) => {
                    Some(Action::Accept)
                }
                _ => None,
            };
            if let Some(action) = action {
                dispatch(&key_ui, action);
                return glib::Propagation::Stop;
            }
        }
        if modifiers.contains(gdk::ModifierType::CONTROL_MASK) && key == gdk::Key::f {
            dispatch(&key_ui, Action::Search);
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    ui.window.add_controller(keys);
    let mode_ui = ui.clone();
    ui.window
        .connect_focus_widget_notify(move |_| update_hints(&mode_ui));
    let dialog_ui = ui.clone();
    ui.window.connect_visible_dialog_notify(move |window| {
        let Some(dialog) = window.visible_dialog() else {
            return;
        };
        if dialog_ui.controller_connected.get() || window.is_fullscreen() {
            dialog.add_css_class("controller-navigation");
            dialog.connect_map(|dialog| {
                if let Some(default) = dialog.default_widget() {
                    dialog.set_focus(Some(&default));
                } else if dialog.focus().is_none() {
                    dialog.child_focus(gtk::DirectionType::TabForward);
                }
            });
        }
    });
    let pointer = gtk::GestureClick::new();
    pointer.set_button(0);
    pointer.set_propagation_phase(gtk::PropagationPhase::Capture);
    let pointer_ui = ui.clone();
    let pointer_window = ui.window.clone();
    let pointer_pending = ui.pending_tab_focus.clone();
    pointer.connect_pressed(move |_, _, _, _| {
        pointer_pending.set(None);
        focus_return::used(&pointer_ui);
        pointer_window.remove_css_class("controller-navigation");
        controller_put_down(&pointer_ui);
        effects::set_steered(false);
    });
    ui.window.add_controller(pointer);
    // GTK also reports motion when widgets move under a pointer that is still.
    let motion = gtk::EventControllerMotion::new();
    motion.set_propagation_phase(gtk::PropagationPhase::Capture);
    let motion_ui = ui.clone();
    let at = Cell::new(None::<(f64, f64)>);
    motion.connect_motion(move |_, x, y| {
        let moved = at
            .replace(Some((x, y)))
            .is_some_and(|(was_x, was_y)| (x - was_x).abs() + (y - was_y).abs() > 1.0);
        if moved {
            controller_put_down(&motion_ui);
            effects::set_steered(false);
        }
    });
    ui.window.add_controller(motion);
    let Some(mut pads) = Pads::load() else {
        return;
    };
    let runtime_dir = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute());
    let mut home = XboxButton::new(runtime_dir.as_deref(), Owner::Library);
    // Whether the in-game bar is open, and when that was looked up.
    let mut bar = (false, Instant::now());
    let ui = ui.clone();
    let mut controllers = Controllers::default();
    let mut was_active = false;
    let mut focus_pending = false;
    glib::timeout_add_local(Duration::from_millis(25), move || {
        if !ui.window.is_visible() {
            return glib::ControlFlow::Break;
        }
        let was_connected = ui.controller_connected.get();
        let samples = pads.sample();
        let connected = !samples.is_empty();
        ui.controller_connected.set(connected);
        if samples.len() == 1 || connected && !was_connected {
            ui.controller_family
                .set(Family::from_sdl_type(samples[0].kind));
        }
        update_hints(&ui);
        controllers.sample(&samples);
        // While a game with the in-game bar runs, the button is the bar's.
        if let Some(id) = home.press(&samples, true, Instant::now()) {
            if let Some(pad) = samples.iter().find(|s| s.id == id) {
                ui.controller_family.set(Family::from_sdl_type(pad.kind));
            }
            window_activation::present(&ui);
            controllers.suppress(&samples);
            was_active = false;
            focus_pending = true;
            return glib::ControlFlow::Continue;
        }
        if connected && !was_connected {
            focus_pending = true;
        }
        if focus_pending && ui.window.is_active() {
            focus_content(&ui);
            focus_pending = false;
        }
        let active = active_app_window(&ui).is_some();
        if active && bar.1.elapsed() >= Duration::from_millis(100) {
            let open = runtime_dir.as_deref().is_some_and(bar_is_open);
            bar = (open, Instant::now());
        }
        // The desktop can put this window in front while the player is in the
        // in-game bar, and the controller is the bar's then.
        if !active || bar.0 {
            controllers.suppress(&samples);
            was_active = false;
            return glib::ControlFlow::Continue;
        }
        if !was_active {
            controllers.suppress(&samples);
            was_active = true;
            return glib::ControlFlow::Continue;
        }
        if ui.window.is_active()
            && ui.window.visible_dialog().is_none()
            && GtkWindowExt::focus(&ui.window).is_none()
            && ui.pending_tab_focus.get().is_none()
            && !ui.refocus_pending.get()
        {
            focus_content(&ui);
        }
        for (family, action) in controllers.actions(&samples, Instant::now()) {
            ui.controller_family.set(family);
            ui.controller_in_use.set(true);
            focus_return::used(&ui);
            effects::set_steered(true);
            dispatch(&ui, action);
        }
        glib::ControlFlow::Continue
    });
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rebuilding_tabs_restores_the_selected_section_and_preserves_game_controls() {
        assert_eq!(
            focus_after_render("section-Installed", Section::Downloads).as_deref(),
            Some("section-Downloads")
        );
        assert_eq!(
            focus_after_render("section-Downloads", Section::Installed).as_deref(),
            Some("section-Installed")
        );
        assert_eq!(
            focus_after_render("game-9ZZTESTGAME1-primary", Section::Library).as_deref(),
            Some("game-9ZZTESTGAME1-primary")
        );
        assert_eq!(
            focus_after_render("queue-9ZZTESTGAME1-resume", Section::Downloads).as_deref(),
            Some("queue-9ZZTESTGAME1-resume")
        );
        assert_eq!(
            focus_after_render("feature-9ZZTESTGAME1-primary", Section::Home).as_deref(),
            Some("feature-9ZZTESTGAME1-primary")
        );
        assert_eq!(focus_after_render("GtkButton", Section::Downloads), None);
    }
    #[test]
    fn tab_focus_requests_do_not_follow_cancelled_or_stale_navigation() {
        assert!(owns_tab_focus(
            Section::Downloads,
            Section::Downloads,
            Some(Section::Downloads)
        ));
        assert!(!owns_tab_focus(
            Section::Downloads,
            Section::Downloads,
            None
        ));
        assert!(!owns_tab_focus(
            Section::Downloads,
            Section::Installed,
            Some(Section::Downloads)
        ));
        assert!(!owns_tab_focus(
            Section::Downloads,
            Section::Downloads,
            Some(Section::Installed)
        ));
    }

    #[test]
    fn modal_destination_controls_are_reachable_above_the_response_buttons() {
        let rects = [
            Rect {
                x: 379.,
                y: 440.,
                width: 276.,
                height: 64.,
            },
            Rect {
                x: 654.,
                y: 440.,
                width: 275.,
                height: 64.,
            },
            Rect {
                x: 379.,
                y: 319.,
                width: 440.,
                height: 54.,
            },
            Rect {
                x: 822.,
                y: 319.,
                width: 54.,
                height: 54.,
            },
        ];
        assert_eq!(spatial_target(&rects, 1, Action::Up), Some(3));
        assert_eq!(spatial_target(&rects, 3, Action::Left), Some(2));
        assert_eq!(spatial_target(&rects, 2, Action::Right), Some(3));
        assert_eq!(spatial_target(&rects, 3, Action::Down), Some(1));
        assert_eq!(spatial_target(&rects, 1, Action::Left), Some(0));
    }
    #[test]
    fn selected_controls_are_revealed_without_moving_an_already_visible_item() {
        assert_eq!(scroll_position(100., 500., 0., 2000., 200., 200.), 100.);
        assert_eq!(scroll_position(100., 500., 0., 2000., 650., 200.), 362.);
        assert_eq!(scroll_position(100., 500., 0., 2000., 20., 100.), 8.);
        assert_eq!(scroll_position(0., 280., 0., 2000., 100., 400.), 88.);
        assert_eq!(
            scroll_position(88., 280., 0., 2000., 100., 400.),
            88.,
            "oversized cards must not oscillate"
        );
        assert_eq!(scroll_position(0., 500., 0., 600., 550., 100.), 100.);
    }
    #[test]
    fn playstation_models_use_their_own_button_labels() {
        for kind in [3, 4, 7] {
            let family = Family::from_sdl_type(kind);
            assert_ne!(family, Family::Xbox);
            assert_eq!(family.controls().0, "✕");
            assert_eq!(family.controls().1, "○");
            assert_eq!(family.controls().2, "△");
            assert_eq!(family.controls().5, "L1 / R1");
        }
        assert_eq!(Family::from_sdl_type(7).controls().3, "Create");
        assert_eq!(Family::from_sdl_type(4).controls().3, "Share");
        assert_eq!(Family::from_sdl_type(3).controls().3, "Select");
        for kind in [0, 1, 2, 6, 999, -1] {
            assert_eq!(Family::from_sdl_type(kind), Family::Xbox);
        }
    }
    #[test]
    fn view_opens_navigation_and_menu_opens_options() {
        let now = Instant::now();
        for (button, expected) in [(4, Action::Navigation), (6, Action::Options)] {
            let mut mapper = Mapper::default();
            let input = Input {
                buttons: 1 << button,
                ..Default::default()
            };
            assert!(mapper.actions(input, now).is_empty());
            let let_go = now + Duration::from_millis(80);
            assert_eq!(mapper.actions(Input::default(), let_go), vec![expected]);
            // Held, it acts once by itself.
            assert!(mapper.actions(input, now).is_empty());
            assert_eq!(mapper.actions(input, now + TOGETHER), vec![expected]);
            assert!(mapper
                .actions(input, now + Duration::from_secs(1))
                .is_empty());
            assert!(mapper
                .actions(Input::default(), now + Duration::from_secs(2))
                .is_empty());
        }
    }
    #[test]
    fn view_and_menu_together_are_left_to_the_in_game_bar() {
        let now = Instant::now();
        let at = |ms| now + Duration::from_millis(ms);
        let held = |buttons| Input {
            buttons,
            ..Default::default()
        };
        for first in [pads::VIEW, pads::MENU, PAIR] {
            for last in [pads::VIEW, pads::MENU, 0] {
                let mut mapper = Mapper::default();
                for (buttons, ms) in [(first, 0), (PAIR, 60), (PAIR, 900), (last, 950), (0, 2000)] {
                    assert!(mapper.actions(held(buttons), at(ms)).is_empty());
                }
            }
        }
    }
    #[test]
    fn a_suppressed_view_button_does_not_act_when_it_is_let_go() {
        let now = Instant::now();
        let view = Input {
            buttons: pads::VIEW,
            ..Default::default()
        };
        let mut mapper = Mapper::default();
        mapper.actions(view, now);
        mapper.suppress(view);
        assert!(mapper.actions(Input::default(), now).is_empty());
    }
    #[test]
    fn every_controller_has_navigation_edges_of_its_own() {
        let now = Instant::now();
        let mut controllers = Controllers::default();
        let xbox = Sample {
            id: 1,
            kind: 0,
            copy: false,
            kept: pads::Kept::No,
            input: Input::default(),
        };
        let mut ps = Sample {
            id: 2,
            kind: 7,
            copy: false,
            kept: pads::Kept::No,
            input: Input::default(),
        };
        controllers.sample(&[xbox, ps]);
        ps.input.buttons = pads::GUIDE;
        assert!(
            controllers.actions(&[xbox, ps], now).is_empty(),
            "Home must not also navigate or activate a game"
        );
        ps.input.buttons = pads::A;
        assert_eq!(
            controllers.actions(&[xbox, ps], now),
            vec![(Family::DualSense, Action::Accept)]
        );
        assert!(controllers.actions(&[xbox, ps], now).is_empty());
        controllers.sample(&[xbox]);
        controllers.sample(&[xbox, ps]);
        assert!(
            controllers.actions(&[xbox, ps], now).is_empty(),
            "held input on reconnect is suppressed"
        );
    }
    #[test]
    fn the_shoulders_turn_the_tabs_in_view() {
        let tabs = Section::LIBRARY_TABS;
        assert_eq!(beside(&tabs, Section::Installed, 1), Section::Library);
        assert_eq!(beside(&tabs, Section::Installed, -1), Section::Downloads);
        assert_eq!(beside(&tabs, Section::Downloads, 1), Section::Installed);
    }

    #[test]
    fn spatial_navigation_visits_tabs_and_cards() {
        let rectangles = [
            Rect {
                x: 0.,
                y: 0.,
                width: 600.,
                height: 44.,
            },
            Rect {
                x: 0.,
                y: 60.,
                width: 120.,
                height: 48.,
            },
            Rect {
                x: 140.,
                y: 60.,
                width: 120.,
                height: 48.,
            },
            Rect {
                x: 0.,
                y: 140.,
                width: 196.,
                height: 378.,
            },
            Rect {
                x: 214.,
                y: 140.,
                width: 196.,
                height: 378.,
            },
            Rect {
                x: 0.,
                y: 600.,
                width: 88.,
                height: 48.,
            },
        ];
        assert_eq!(spatial_target(&rectangles, 3, Action::Up), Some(1));
        assert_eq!(spatial_target(&rectangles, 1, Action::Up), Some(0));
        assert_eq!(spatial_target(&rectangles, 3, Action::Right), Some(4));
        assert_eq!(spatial_target(&rectangles, 4, Action::Left), Some(3));
        assert_eq!(spatial_target(&rectangles, 3, Action::Down), Some(5));
        assert_eq!(spatial_target(&rectangles, 3, Action::Left), None);
        assert_eq!(spatial_target(&rectangles, usize::MAX, Action::Down), None);
    }
    #[test]
    fn overlapping_card_options_do_not_steal_horizontal_game_navigation() {
        let rectangles = [
            Rect {
                x: 0.,
                y: 100.,
                width: 196.,
                height: 378.,
            },
            Rect {
                x: 140.,
                y: 106.,
                width: 48.,
                height: 48.,
            },
            Rect {
                x: 220.,
                y: 100.,
                width: 196.,
                height: 378.,
            },
        ];
        assert_eq!(spatial_target(&rectangles, 0, Action::Right), Some(2));
    }
    #[test]
    fn stick_deadzone_edges_and_repeat_do_not_repeat_accept() {
        let mut mapper = Mapper::default();
        let now = Instant::now();
        assert!(mapper
            .actions(
                Input {
                    x: 15000,
                    ..Default::default()
                },
                now
            )
            .is_empty());
        let input = Input {
            buttons: 1,
            x: 30000,
            ..Default::default()
        };
        assert_eq!(
            mapper.actions(input, now),
            vec![Action::Accept, Action::Right]
        );
        assert!(mapper
            .actions(input, now + Duration::from_millis(399))
            .is_empty());
        assert_eq!(
            mapper.actions(input, now + Duration::from_millis(400)),
            vec![Action::Right]
        );
        mapper.suppress(input);
        assert!(!mapper.actions(input, now).contains(&Action::Accept));
    }
}
