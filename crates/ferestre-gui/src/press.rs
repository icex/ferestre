//! A press that is under way when the page is to be drawn anew.
//!
//! GTK turns Enter, Space and an assistive technology's "click" into `clicked`
//! only once the key comes up or 250 ms have passed, and a mouse or a finger when
//! it comes up. A button that is taken out of the window before that never says
//! `clicked`, and the press does nothing. So the page waits for it.
//!
//! A menu goes with its button too, under the player's hands. The page waits until
//! it is closed, as it does behind a dialog.
//!
//! A controller needs none of this: its press is `clicked` at once.

use super::*;
use std::time::{Duration, Instant};

/// A button that is held down this long is drawn anew all the same.
const MOST: Duration = Duration::from_secs(2);

/// Whether the page has to stay as it is for now. It is drawn soon after the
/// press, or after [`MOST`], and as soon as a menu closes.
pub(crate) fn holds(ui: &Ui) -> bool {
    if !waits(ui) {
        ui.page_held.set(None);
        return false;
    }
    ui.render_dirty.set(true);
    if ui.page_held.get().is_none() {
        ui.page_held.set(Some(Instant::now()));
        let ui = ui.clone();
        glib::timeout_add_local(Duration::from_millis(50), move || {
            // Without a time it was drawn for another reason.
            if ui.page_held.get().is_some() && waits(&ui) {
                return glib::ControlFlow::Continue;
            }
            render_if_wanted(&ui);
            // Also where that did not draw it: another one may wait later.
            ui.page_held.set(None);
            glib::ControlFlow::Break
        });
    }
    true
}

fn waits(ui: &Ui) -> bool {
    let is_short = || ui.page_held.get().is_none_or(|at| at.elapsed() < MOST);
    let menu = |widget: &gtk::Widget| widget.is::<gtk::Popover>() && widget.is_visible();
    is_on(&ui.content) && is_short() || has(ui.content.upcast_ref(), &menu)
}

/// Whether something on the page is pressed, also in a menu that it opened.
fn is_on(page: &gtk::Box) -> bool {
    // What contains a widget under a pressed mouse button is active too.
    page.state_flags().contains(gtk::StateFlags::ACTIVE)
        || has(page.upcast_ref(), &|widget| {
            widget.has_css_class("keyboard-activating")
        })
}

fn has(widget: &gtk::Widget, what: &dyn Fn(&gtk::Widget) -> bool) -> bool {
    what(widget)
        || std::iter::successors(widget.first_child(), |child| child.next_sibling())
            .any(|child| has(&child, what))
}
