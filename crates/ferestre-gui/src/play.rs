//! Play, asked for from outside the window: `ferestre-gui --play ID`, for the
//! in-game bar. One window is enough: a second process hands the title to the
//! first over D-Bus and ends. Either way it goes through the window's own Play,
//! and whatever that has to ask or refuse comes up there.

use super::*;
use ferestre_core::notify;
use std::time::{Duration, Instant};

const ACTION: &str = "play";
/// How long the accounts may still be loading in a window that just opened.
const ACCOUNTS_WAIT: Duration = deadline::CLIENT_QUESTION;

/// The title in `--play ID`.
pub(crate) fn wanted(args: &[String]) -> Option<String> {
    match args {
        [_, flag, id] if flag == "--play" => Some(id.clone()),
        _ => None,
    }
}

/// Hand the title to a window that is open already. None when there is none,
/// and this process has to be it.
pub(crate) fn hand_over(app: &adw::Application, id: &str) -> Option<glib::ExitCode> {
    if app.register(gio::Cancellable::NONE).is_err() || !app.is_remote() {
        return None;
    }
    if !app.has_action(ACTION) {
        // As after an update, which leaves the open window as it was.
        return Some(refuse(
            "The Ferestre that is open is too old for this. Close it and try again.",
        ));
    }
    ask(app, id);
    // Or this process ends before the message has left it.
    let sent = app
        .dbus_connection()
        .is_none_or(|bus| bus.flush_sync(gio::Cancellable::NONE).is_ok());
    Some(match sent {
        true => glib::ExitCode::SUCCESS,
        false => refuse("Ferestre does not answer. Play it from its window."),
    })
}

/// Nobody sees the output of what the bar starts.
fn refuse(why: &str) -> glib::ExitCode {
    eprintln!("!! {why}");
    notify::desktop("The next game did not start", why);
    glib::ExitCode::FAILURE
}

pub(crate) fn ask(app: &adw::Application, id: &str) {
    app.activate_action(ACTION, Some(&id.to_variant()));
}

/// Offer the action to other processes.
pub(crate) fn offer(app: &adw::Application) {
    let action = gio::SimpleAction::new(ACTION, Some(glib::VariantTy::STRING));
    let app_of = app.downgrade();
    action.connect_activate(move |_, id| {
        // The window used last, where there are two.
        let window = app_of.upgrade().and_then(|app| {
            app.windows()
                .into_iter()
                .filter_map(|window| window.downcast::<gtk::ApplicationWindow>().ok())
                .find(|window| window.has_action(ACTION))
        });
        if let Some(window) = window {
            gio::prelude::ActionGroupExt::activate_action(&window, ACTION, id);
        }
    });
    app.add_action(&action);
}

/// Have this window carry it out.
pub(crate) fn install(ui: &Ui) {
    let action = gio::SimpleAction::new(ACTION, Some(glib::VariantTy::STRING));
    let of = ui.clone();
    action.connect_activate(move |_, id| {
        if let Some(id) = id.and_then(|id| id.get::<String>()) {
            play(&of, &id.to_ascii_uppercase());
        }
    });
    ui.window.add_action(&action);
}

fn play(ui: &Ui, id: &str) {
    // The bar may have suspended a game for this one a moment ago.
    suspend_ui::refresh(ui);
    focus_return::next_game(ui);
    // There is nothing to ask, and the window would come up over the game.
    if !*ui.closing.borrow() && suspend_ui::suspended(&ui.model.borrow(), id).is_some() {
        suspend_ui::resume_title(ui, id);
        return;
    }
    window_activation::present(ui);
    if *ui.closing.borrow() {
        report_busy(ui);
        return;
    }
    let name = {
        let model = ui.model.borrow();
        let recipe = model.recipe_for(id);
        if recipe.is_none() && !model.product_is_installed(id) {
            ui.toasts
                .add_toast(toast(format!("{id} is not an installed game")));
            return;
        }
        let own = recipe.map(|r| r.title.name.clone());
        let store = model.catalog.get(id).map(|product| product.name.clone());
        store.or(own).unwrap_or_else(|| id.to_string())
    };
    let (ui, id) = (ui.clone(), id.to_string());
    glib::spawn_future_local(async move {
        // Play needs to know who plays, and refuses while it does not.
        let by = Instant::now() + ACCOUNTS_WAIT;
        let asking = || ui.busy.borrow().is_some() || ui.account_owed.get();
        while waits_for_accounts(&ui.model.borrow(), &id) && asking() && Instant::now() < by {
            glib::timeout_future(Duration::from_millis(200)).await;
        }
        spawn_title(&ui, &id, &name);
    });
}

fn waits_for_accounts(model: &Model, id: &str) -> bool {
    model.roles.is_some()
        && model.profiles.is_none()
        && model::launch_uses_accounts(model.recipe_for(id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_whole_option_asks_for_a_title() {
        let args = |args: &[&str]| args.iter().map(|a| a.to_string()).collect::<Vec<_>>();
        let of = |list: &[&str]| wanted(&args(list));
        assert_eq!(
            of(&["x", "--play", "9ZZNEXTGAME1"]).as_deref(),
            Some("9ZZNEXTGAME1")
        );
        assert_eq!(of(&["x"]), None);
        assert_eq!(of(&["x", "--play"]), None);
        assert_eq!(of(&["x", "--play", "a", "b"]), None);
        assert_eq!(of(&["x", "--other", "a"]), None);
    }
}
