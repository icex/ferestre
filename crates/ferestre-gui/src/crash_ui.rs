//! Reports to GitHub: after a crash, from a game's menu, and from its
//! details. Each opens a new-issue page in the browser with everything
//! filled in and personal data removed (see `ferestre_core::crash_report`).
//! Nothing is sent until the person submits it there.

use crate::{state, Ui};
use adw::prelude::*;
use ferestre_core::crash_report::{self, Crash, Kind};
use gtk::{gio, glib};

/// How many lines of the launch log a report starts from. The link holds
/// fewer; the newest are kept.
const LOG_LINES: usize = 200;

/// What a launch ended with, for the report and the question before it.
pub struct Ended {
    /// "exited with code 3", "was killed by signal 11".
    pub how: String,
    pub reason: Option<String>,
}

/// Ask whether to report a game that crashed or could not start. When a
/// dialog is already open the question waits in a toast instead, so it never
/// stacks on top of something the person is doing.
pub fn offer(ui: &Ui, product_id: &str, name: &str, ended: Ended) {
    let (ui, product_id, name) = (ui.clone(), product_id.to_string(), name.to_string());
    let ended = std::rc::Rc::new(ended);
    // In the notifications either way, replacing the launch's "Starting…".
    let toast = adw::Toast::builder()
        .title(format!("{name} {}", ended.how))
        .use_markup(false)
        .button_label("Report…")
        .priority(adw::ToastPriority::High)
        .timeout(20)
        .build();
    {
        let (ui, product_id, name, ended) =
            (ui.clone(), product_id.clone(), name.clone(), ended.clone());
        toast.connect_button_clicked(move |_| {
            open(&ui, &product_id, &name, Kind::Crash, Some(&ended));
        });
    }
    ui.toasts.add_toast_replacing(&product_id, toast);
    // The question itself, unless the person is in another dialog.
    if ui.window.visible_dialog().is_some() {
        return;
    }
    let body = format!(
        "{name} {}.{}\n\nReport it on GitHub? Your browser opens a report with the game, \
         your system and the end of the launch log filled in. Your user name, accounts and \
         other personal details are removed, and nothing is sent until you submit it.",
        ended.how,
        ended
            .reason
            .as_deref()
            .map(|r| format!("\n\n{r}"))
            .unwrap_or_default()
    );
    let dialog = adw::AlertDialog::new(Some(&format!("{name} stopped unexpectedly")), Some(&body));
    dialog.set_body_use_markup(false);
    dialog.add_response("cancel", "Not now");
    dialog.add_response("report", "Report on GitHub");
    dialog.set_response_appearance("report", adw::ResponseAppearance::Suggested);
    dialog.set_default_response(Some("report"));
    dialog.set_close_response("cancel");
    let window = ui.window.clone();
    dialog.connect_response(None, move |_, response| {
        if response == "report" {
            open(&ui, &product_id, &name, Kind::Crash, Some(&ended));
        }
    });
    dialog.present(Some(&window));
}

/// Open a report of `kind` for a game in the browser.
pub fn open(ui: &Ui, product_id: &str, name: &str, kind: Kind, ended: Option<&Ended>) {
    let Some(paths) = ui.model.borrow().paths.clone() else {
        return;
    };
    let key = product_id.to_ascii_uppercase();
    let (runtime, executable) = {
        let model = ui.model.borrow();
        let recipe = model.recipe_for(product_id);
        let runtime = match recipe.and_then(|r| r.launch.other_launcher()) {
            Some(launcher) => Some(format!("started by {}", launcher.name())),
            None => model.runtimes_for(product_id).first().map(|r| r.label()),
        };
        let executable = recipe
            .map(|r| r.launch.executable.clone())
            .filter(|e| !e.is_empty());
        (runtime, executable)
    };
    let packaged = std::env::var("FERESTRE_PACKAGE_VERSION").ok();
    let mut crash = Crash {
        kind,
        name: name.to_string(),
        product_id: key.clone(),
        runtime,
        executable,
        how: ended.map(|e| e.how.clone()).unwrap_or_default(),
        reason: ended.and_then(|e| e.reason.clone()),
        ferestre_version: ferestre_core::package_version(packaged.as_deref()).to_string(),
        log: Vec::new(),
    };
    let window = ui.window.clone();
    glib::spawn_future_local(async move {
        // lspci and the log are read off the main thread.
        let url = gio::spawn_blocking(move || {
            if kind != Kind::Playable {
                crash.log = state::tail_lines(
                    &paths
                        .state_dir()
                        .join("launches")
                        .join(format!("{key}.stderr")),
                    LOG_LINES,
                );
            }
            let private = crash_report::Private::here(paths.state_dir());
            crash_report::issue_url(&crash, &crash_report::system_lines(), &private)
        })
        .await;
        if let Ok(url) = url {
            gtk::UriLauncher::new(&url).launch(Some(&window), gio::Cancellable::NONE, |_| {});
        }
    });
}
