//! Suspended games in the window: the switch, what a game's buttons do, and
//! what is asked before another game starts. See `ferestre_core::suspend`.
use super::*;
use ferestre_core::paths::Paths;
use ferestre_core::settings;
use ferestre_core::suspend::{self, Game, Games, State, Suspended, Swap};
use std::time::Duration;

const LOST: &str = "Like Quick Resume, but lost at a restart, shutdown or sign-out, and when you \
                    close Ferestre. Save first.";
/// Under the buttons of a game that can be suspended.
pub(crate) const NOTE: &str = "Save before you suspend a game: it is lost at a restart, \
                               shutdown or sign-out, and when you close Ferestre. Online play is \
                               disconnected.";

fn games(ui: &Ui) -> Option<Games> {
    ui.model.borrow().paths.as_ref().map(Games::of)
}

/// Follow the launches that are there, whoever suspends or resumes them.
pub(crate) fn follow(ui: &Ui) {
    if games(ui).is_none() {
        return;
    }
    refresh(ui);
    // Plasma starts this program for a sign-out, and only then.
    let (begins, ends) = (ui.signing_out.clone(), ui.signing_out.clone());
    gio::bus_watch_name(
        gio::BusType::Session,
        "org.kde.Shutdown",
        gio::BusNameWatcherFlags::NONE,
        move |_, _, _| begins.set(true),
        move |_, _| ends.set(false),
    );
    let ui = ui.clone();
    glib::spawn_future_local(async move {
        loop {
            for name in run(&ui, |games| Ok(games.tend())).await.unwrap_or_default() {
                tell(&ui, &suspend::gone_text(&name));
            }
            glib::timeout_future_seconds(1).await;
        }
    });
}

/// The suspended games by launch, and what closing the window does to them.
pub(crate) fn ended_by_closing(launches: &[Game]) -> Option<(Vec<String>, String)> {
    let suspended = launches.iter();
    let (ids, names): (Vec<String>, Vec<&str>) = suspended
        .filter(|game| game.state == State::Suspended)
        .map(|game| (game.record.id.clone(), game.record.name.as_str()))
        .unzip();
    let (are, them, they) = match ids.len() {
        0 => return None,
        1 => ("is", "it", "it has"),
        _ => ("are", "them", "they have"),
    };
    let text = format!(
        "{} {are} suspended. Closing Ferestre ends {them}, and what {they} not saved is lost. \
         To save first, keep Ferestre open and resume {them}.",
        names.join(", ")
    );
    Some((ids, text))
}

/// Whether this window closes, or the player is asked about that.
fn is_leaving(ui: &Ui) -> bool {
    *ui.closing.borrow() || *ui.close_dialog_open.borrow() || ui.window.application().is_none()
}

/// Until nothing is being suspended, by anybody, and a change of games is over,
/// which stops at [`is_leaving`], or has started the other game.
pub(crate) async fn settled(ui: &Ui) {
    let is_moving = || ui.model.borrow().launches.iter().any(Game::is_moving);
    if changes(ui) || is_moving() {
        ui.toasts
            .add_toast(toast("A game is being suspended. Please wait."));
    }
    loop {
        let _ = run(ui, |games| {
            for game in games.all() {
                let _ = games.finish_suspend(&game.record.id);
            }
            Ok(())
        })
        .await;
        if !changes(ui) {
            return;
        }
        glib::timeout_future(Duration::from_millis(100)).await;
    }
}

/// Whether games are being suspended or resumed for a title right now.
fn changes(ui: &Ui) -> bool {
    let change = ui.change.borrow();
    let runs = |id: &String| {
        let there = ui.running.borrow().contains_key(&id.to_ascii_uppercase());
        there && suspended(&ui.model.borrow(), id).is_none()
    };
    change.as_ref().is_some_and(|id| !runs(id))
}

/// End these launches, but none that was resumed since. Returns whether none of
/// them is suspended any more, and says so if one is.
pub(crate) async fn end_to_close(ui: &Ui, ids: Vec<String>) -> bool {
    let done = run(ui, move |games| {
        let mut failed = Ok(());
        for game in games.suspended() {
            if ids.contains(&game.record.id) {
                failed = failed.and(games.end(&game.record.id));
            }
        }
        failed
    });
    let done = done.await;
    if let Err(error) = &done {
        tell(ui, &format!("{error:#}. Ferestre stays open."));
    }
    done.is_ok()
}

/// Whether the launch of a title has ended and left its game suspended, and say
/// so: that is no crash of the game's.
pub(crate) fn still_there(ui: &Ui, product_id: &str, name: &str) -> bool {
    refresh(ui);
    let there = suspended(&ui.model.borrow(), product_id).is_some();
    if there {
        tell(ui, &suspend::unattended_text(name));
    }
    there
}

pub(crate) fn refresh(ui: &Ui) {
    let Some(now) = games(ui).map(|games| games.all()) else {
        return;
    };
    let known = adopt(&mut ui.running.borrow_mut(), &now);
    let aside = focus_return::put_aside(&ui.model.borrow().launches, &now).and_then(|game| {
        Some((
            game.record.product_id.clone(),
            game.record.left_for.clone()?,
        ))
    });
    if known || ui.model.borrow().launches != now {
        ui.model.borrow_mut().launches = now;
        render(ui);
    }
    if let Some((product_id, left_for)) = aside {
        focus_return::suspended(ui, &product_id, left_for);
    }
    focus_return::follow(ui);
}

/// Have the launches of an earlier window among this one's, so that their games
/// can be returned to and stopped. Returns whether that changed any.
fn adopt(running: &mut BTreeMap<String, stop::Launch>, now: &[Game]) -> bool {
    let before = running.len();
    running.retain(|_, launch| {
        !launch.earlier
            || now
                .iter()
                .any(|game| game.record.run() == Some(launch.pgid))
    });
    let mut changed = running.len() != before;
    for game in now {
        let key = game.record.product_id.to_ascii_uppercase();
        let live = matches!(game.state, State::Running | State::Suspended);
        if !live || running.contains_key(&key) {
            continue;
        }
        // One that no window started has no marker, and may not lead a process
        // group of its own.
        let Some((pid, tag)) = game
            .record
            .run()
            .and_then(|pid| Some((pid, launch_state::tag_of(pid)?)))
        else {
            continue;
        };
        running.insert(
            key,
            stop::Launch {
                tag,
                ready: true,
                earlier: true,
                ..stop::Launch::new(pid, std::time::Instant::now())
            },
        );
        changed = true;
    }
    changed
}

pub(crate) fn tell(ui: &Ui, text: &str) {
    ui.toasts.add_toast(
        adw::Toast::builder()
            .title(text)
            .use_markup(false)
            .priority(adw::ToastPriority::High)
            .timeout(15)
            .build(),
    );
}

/// The live launch of a title, by its uppercase or its Store id.
pub(crate) fn launch<'a>(model: &'a Model, product_id: &str) -> Option<&'a Game> {
    model.launches.iter().find(|game| {
        game.state != State::Gone && game.record.product_id.eq_ignore_ascii_case(product_id)
    })
}

pub(crate) fn suspended<'a>(model: &'a Model, product_id: &str) -> Option<&'a Game> {
    launch(model, product_id).filter(|game| game.state == State::Suspended)
}

/// Whether a title is there that can be suspended now, and not one that is
/// closing: it is ended if that takes long.
pub(crate) fn can_suspend(ui: &Ui, product_id: &str) -> bool {
    launch(&ui.model.borrow(), product_id).is_some_and(|game| game.refusal().is_none())
        && !is_closing(ui, product_id)
}

/// Whether this window has asked a title to close. The launch's record says it
/// too, a moment later.
fn is_closing(ui: &Ui, product_id: &str) -> bool {
    let running = ui.running.borrow();
    let launch = running.get(&product_id.to_ascii_uppercase());
    launch.is_some_and(|launch| launch.asked.is_some())
}

/// The suspended game a row is about: its own, or its bundle's child.
pub(crate) fn of_row<'a>(model: &'a Model, row: &LibraryRow) -> Option<&'a Game> {
    suspended(model, &row.product_id).or_else(|| {
        let (child, _) = row.install_as.as_ref()?;
        suspended(model, child)
    })
}

/// "suspended at 14:20", which stays right until the window is drawn again.
pub(crate) fn since(game: &Game) -> String {
    let at = game.record.suspended_at.and_then(|at| {
        let at = glib::DateTime::from_unix_local(i64::try_from(at).ok()?).ok()?;
        let today = glib::DateTime::now_local().ok()?.ymd() == at.ymd();
        at.format(if today {
            "at %H:%M"
        } else {
            "on %-d %b, %H:%M"
        })
        .ok()
    });
    at.map_or_else(|| "suspended".into(), |at| format!("suspended {at}"))
}

/// Whether a suspended game stands in the way of changing its files, and say so.
pub(crate) fn in_the_way(ui: &Ui, product_id: &str, name: &str) -> bool {
    let there = suspended(&ui.model.borrow(), product_id).is_some();
    if there {
        tell(
            ui,
            &format!("{name} is suspended. Resume it or end it first."),
        );
    }
    there
}

/// Whether an account's game is suspended, which a sign-out would leave without
/// its licence. Says so.
pub(crate) fn stops_sign_out(ui: &Ui, player: Option<&str>) -> bool {
    let name = {
        let model = ui.model.borrow();
        let mut held = model.launches.iter();
        held.find(|game| game.state == State::Suspended && needs_account(game, player))
            .map(|game| game.record.name.clone())
    };
    if let Some(name) = &name {
        tell(
            ui,
            &format!("{name} is suspended. Resume it or end it before signing out."),
        );
    }
    name.is_some()
}

/// Whether a game was started with this account, or with any for `None`.
fn needs_account(game: &Game, player: Option<&str>) -> bool {
    match (&game.record.player, player) {
        (Some(of), Some(player)) => of == player,
        (Some(_), None) => true,
        // A local game has no account.
        (None, _) => !game.record.product_id.starts_with("LOCAL-"),
    }
}

/// Why a game's Suspend cannot be pressed, or `None` if there is no such
/// button: games are not started so that they can be suspended.
pub(crate) fn offer(ui: &Ui, product_id: &str) -> Option<Option<String>> {
    let model = &ui.model.borrow();
    match launch(model, product_id) {
        Some(_) if is_closing(ui, product_id) => Some(Some("The game is closing.".into())),
        Some(game) => Some(game.refusal().map(str::to_string)),
        None => {
            let on = model
                .paths
                .as_ref()
                .is_some_and(|paths| settings::suspend_games(paths.config_dir()).unwrap_or(false));
            on.then(|| {
                Some(if is_elsewhere(model, product_id) {
                    "A game that Steam or Epic starts cannot be suspended.".into()
                } else {
                    "Start the game again to be able to suspend it.".into()
                })
            })
        }
    }
}

/// Whether Steam or Epic starts a title.
fn is_elsewhere(model: &Model, product_id: &str) -> bool {
    model.recipe_for(product_id).is_some_and(|recipe| {
        recipe.launch.steam_app_id.is_some() || recipe.launch.epic_app.is_some()
    })
}

/// Run `work` on the games off this thread, and draw what came of it.
async fn run<T: Send + 'static>(
    ui: &Ui,
    work: impl FnOnce(&Games) -> anyhow::Result<T> + Send + 'static,
) -> anyhow::Result<T> {
    let games = games(ui).ok_or_else(|| anyhow::anyhow!("no state folder"))?;
    let done = gio::spawn_blocking(move || work(&games)).await;
    refresh(ui);
    done.unwrap_or_else(|_| Err(anyhow::anyhow!("something went wrong")))
}

/// Suspend a running title, for `other` if that is to be played, and say if it
/// could not be. If somebody is doing that already, wait for them. `leaving` is
/// the launch that is resumed then. Returns whether it is suspended now.
async fn suspend_now(
    ui: &Ui,
    product_id: &str,
    other: Option<&str>,
    leaving: Option<String>,
) -> bool {
    let Some((id, name)) = launch(&ui.model.borrow(), product_id)
        .map(|game| (game.record.id.clone(), game.record.name.clone()))
    else {
        return false;
    };
    let done = run(ui, move |games| {
        Ok(games.finish_suspend(&id)?
            || games.suspend(&id, leaving.as_deref(), || {})? != Suspended::GoesOn)
    });
    let why = match done.await {
        Ok(true) => return true,
        Ok(false) => format!("{name} was resumed, and goes on"),
        Err(error) => format!("{error:#}"),
    };
    let rest = other.map_or(String::new(), |other| format!(" {other} was not started."));
    tell(ui, &format!("{why}.{rest}"));
    false
}

pub(crate) fn suspend_title(ui: &Ui, product_id: &str, name: &str) {
    let (ui, product_id, name) = (ui.clone(), product_id.to_string(), name.to_string());
    glib::spawn_future_local(async move {
        if suspend_now(&ui, &product_id, None, None).await {
            tell_suspended(&ui, &name);
        }
    });
}

fn tell_suspended(ui: &Ui, name: &str) {
    ui.toasts.add_toast(toast(format!(
        "{name} is suspended. It is lost at a restart, shutdown or sign-out, and when you close Ferestre."
    )));
}

/// Whether Settings has a running game suspended for the one that is chosen.
fn is_on(ui: &Ui) -> bool {
    let model = ui.model.borrow();
    let paths = model.paths.as_ref();
    paths.is_some_and(|paths| settings::suspend_games(paths.config_dir()).unwrap_or(false))
}

/// Whether a title is still to be put aside: it runs and can be suspended, or
/// its memory is being moved, and it goes on if that does not leave enough free.
fn is_beside(ui: &Ui, product_id: &str) -> bool {
    let is_moving = || launch(&ui.model.borrow(), product_id).is_some_and(Game::is_moving);
    can_suspend(ui, product_id) || is_moving()
}

/// The games that are to be put aside for this title.
fn others(ui: &Ui, product_id: &str) -> Vec<Game> {
    let mut all = ui.model.borrow().launches.clone();
    all.retain(|game| {
        !game.record.product_id.eq_ignore_ascii_case(product_id)
            && is_beside(ui, &game.record.product_id)
    });
    all
}

/// Begin a change to this title, which is under way until [`Change`] is dropped:
/// from the press until the title runs. There is one at a time, and none once
/// the window closes.
fn begin_change(ui: &Ui, product_id: &str) -> Option<Change> {
    let refuse = |why: &str| {
        ui.toasts.add_toast(toast(why));
        // The bar may have asked, and its game is suspended by now.
        if !ui.window.is_active() {
            window_activation::raise(ui);
        }
        None
    };
    if is_leaving(ui) {
        return refuse("Ferestre is about to close. No game is started.");
    }
    let mut change = ui.change.borrow_mut();
    match &*change {
        Some(for_it) if for_it.eq_ignore_ascii_case(product_id) => None,
        Some(_) => refuse("Another game is about to start."),
        None => {
            *change = Some(product_id.to_string());
            Some(Change(ui.change.clone()))
        }
    }
}

struct Change(Rc<RefCell<Option<String>>>);

impl Drop for Change {
    fn drop(&mut self) {
        self.0.take();
    }
}

/// Suspend these games for another one, without a question, and add them to
/// `aside`, but not those that somebody else is suspending. For `leaving` see
/// [`suspend_now`]. Returns whether that one can be played.
async fn make_way(
    ui: &Ui,
    running: Vec<Game>,
    name: &str,
    leaving: Option<&str>,
    aside: &mut Vec<String>,
) -> bool {
    for game in running {
        let other = &game.record.product_id;
        // It may have closed meanwhile, or be about to.
        if !is_beside(ui, other) {
            continue;
        }
        if is_leaving(ui) || !suspend_now(ui, other, Some(name), leaving.map(str::to_string)).await
        {
            return false;
        }
        if !game.is_moving() {
            aside.push(game.record.id);
            // Or it goes on right away.
            if !is_leaving(ui) {
                tell_suspended(ui, &game.record.name);
            }
        }
    }
    !is_leaving(ui)
}

/// Nothing came of the other game: let the ones go on that were suspended for
/// it, unless they have been resumed or ended since. The player stays here.
async fn go_back(ui: &Ui, aside: Vec<String>) {
    if aside.is_empty() {
        return;
    }
    for id in aside {
        let done = run(ui, move |games| match games.get(&id) {
            Some(game) if game.state == State::Suspended => games.resume(&id),
            _ => Ok(()),
        });
        if let Err(error) = done.await {
            tell(ui, &format!("{error:#}."));
        }
    }
    window_activation::present(ui);
}

/// Bring a running title to the front, and suspend the one that runs beside it
/// if Settings says so and it can be. Both run while no more can be suspended.
pub(crate) fn return_to(ui: &Ui, product_id: &str, name: &str) {
    let running = others(ui, product_id);
    let is_full = games(ui).is_some_and(|games| games.are_full(None).is_some());
    if running.is_empty() || is_full || !is_on(ui) {
        return window_activation::resume(ui, product_id, name);
    }
    let Some(change) = begin_change(ui, product_id) else {
        return;
    };
    let (ui, product_id, name) = (ui.clone(), product_id.to_string(), name.to_string());
    glib::spawn_future_local(async move {
        let _change = change;
        for game in running {
            let other = &game.record.product_id;
            if is_beside(&ui, other) && suspend_now(&ui, other, None, None).await {
                tell_suspended(&ui, &game.record.name);
            }
        }
        window_activation::resume(&ui, &product_id, &name);
    });
}

/// Let a suspended title go on, in place of the one that runs if Settings says
/// so.
pub(crate) fn resume_title(ui: &Ui, product_id: &str) {
    let Some(game) = suspended(&ui.model.borrow(), product_id).cloned() else {
        return;
    };
    let mut running = others(ui, product_id);
    if !is_on(ui) {
        running.retain(Game::is_moving);
    }
    let Some(change) = begin_change(ui, product_id) else {
        return;
    };
    let ui = ui.clone();
    glib::spawn_future_local(async move {
        let _change = change;
        let (id, name) = (game.record.id, game.record.name);
        let mut aside = Vec::new();
        if make_way(&ui, running, &name, Some(&id), &mut aside).await {
            let Err(error) = run(&ui, move |games| games.resume(&id)).await else {
                return;
            };
            tell(&ui, &format!("{error:#}."));
        }
        // Not over a game that goes on: the player may be in it.
        let runs = |game: &Game| game.state == State::Running;
        if aside.is_empty() && !ui.model.borrow().launches.iter().any(runs) {
            window_activation::present(&ui);
        }
        go_back(&ui, aside).await;
    });
}

/// End a suspended title: let it save first, or not.
pub(crate) fn confirm_end(ui: &Ui, product_id: &str, name: &str) {
    if ui.window.visible_dialog().is_some() {
        return;
    }
    let dialog = adw::AlertDialog::new(
        Some(&format!("End {name}?")),
        Some(
            "It is suspended, and only a game that runs can save. Resume it and close it, or \
             end it now and lose what it has not saved.",
        ),
    );
    dialog.add_response("cancel", "Cancel");
    dialog.add_response("end", "End without saving");
    dialog.add_response("close", "Resume and close it");
    dialog.set_response_appearance("end", adw::ResponseAppearance::Destructive);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    let (ui, product_id, name) = (ui.clone(), product_id.to_string(), name.to_string());
    glib::spawn_future_local(async move {
        let answer = dialog.choose_future(&ui.window).await;
        let Some(game) = suspended(&ui.model.borrow(), &product_id).cloned() else {
            return;
        };
        let id = game.record.id.clone();
        if answer == "end" {
            if let Err(error) = run(&ui, move |games| games.end(&id)).await {
                tell(&ui, &format!("{error:#}."));
            }
        } else if answer == "close" {
            if let Err(error) = run(&ui, move |games| games.resume_to_close(&id)).await {
                return tell(&ui, &format!("{error:#}."));
            }
            let key = product_id.to_ascii_uppercase();
            let own = ui.running.borrow().get(&key).map(|launch| launch.pgid);
            match own {
                Some(pgid) => ask_title_to_close(&ui, &key, pgid, &name),
                None => close_another(&ui, game, &name).await,
            }
        }
    });
}

/// Close a title that another window started: through its launch, or, if that
/// has gone, from here.
async fn close_another(ui: &Ui, game: Game, name: &str) {
    if game.record.ask_to_close().is_ok() {
        return tell(ui, &format!("Asked {name} to close."));
    }
    let server = {
        let model = ui.model.borrow();
        let recipe = model.recipe_for(&game.record.product_id);
        recipe.and_then(|recipe| model.wineserver(recipe))
    };
    let closed = match server {
        Some((server, prefix)) => {
            gio::spawn_blocking(move || stop::close_running(&server, &prefix))
                .await
                .unwrap_or(false)
        }
        None => false,
    };
    refresh(ui);
    tell(
        ui,
        &if closed {
            format!("{name} was closed.")
        } else {
            format!("{name} could not be asked to close. Close the game itself.")
        },
    );
}

/// Start a title, after what a game that is there already asks for. If nothing
/// comes of it, what was suspended for it goes on.
pub(crate) fn before_start(ui: &Ui, product_id: &str, name: &str) {
    if !accounts_allow(ui, product_id) {
        return;
    }
    let Some(change) = begin_change(ui, product_id) else {
        return;
    };
    let running = others(ui, product_id);
    let (ui, product_id, name) = (ui.clone(), product_id.to_string(), name.to_string());
    glib::spawn_future_local(async move {
        let _change = change;
        let mut aside = Vec::new();
        let go = has_way(&ui, running, &name, &mut aside).await && !is_leaving(&ui);
        if go && start_title(&ui, &product_id, &name) {
            until_it_runs(&ui, &product_id).await;
        } else {
            go_back(&ui, aside).await;
        }
    });
}

/// Until a title that was just started can be suspended for another, or has
/// ended.
async fn until_it_runs(ui: &Ui, product_id: &str) {
    // Of the others there is no record.
    if !is_on(ui) || is_elsewhere(&ui.model.borrow(), product_id) {
        return;
    }
    let key = product_id.to_ascii_uppercase();
    // Its record follows its first process within moments, if there is one.
    let mut looks = 25;
    while looks > 0 {
        glib::timeout_future(Duration::from_millis(200)).await;
        refresh(ui);
        let started = launch(&ui.model.borrow(), &key).map(|game| game.state);
        let Some(ready) = ui.running.borrow().get(&key).map(|launch| launch.ready) else {
            return;
        };
        match started {
            None | Some(State::Starting) => looks -= i32::from(ready),
            _ => return,
        }
    }
}

/// Whether a title can start: another one is suspended first if Settings says
/// so, or else if the player wants that, and one that takes the memory can be
/// ended. `aside` gets those that were suspended.
async fn has_way(ui: &Ui, running: Vec<Game>, name: &str, aside: &mut Vec<String>) -> bool {
    let unasked = |game: &Game| is_on(ui) || game.is_moving();
    let (unasked, ask): (Vec<Game>, Vec<Game>) = running.into_iter().partition(unasked);
    if !make_way(ui, unasked, name, None, aside).await {
        return false;
    }
    for game in ask {
        let other = &game.record.name;
        let dialog = adw::AlertDialog::new(
            Some(&format!("{other} is running")),
            Some(&format!(
                "Suspend it to play {name}, and go on with it later. Save first: a suspended \
                 game is lost at a restart, shutdown or sign-out, and when you close Ferestre. \
                 Online play is disconnected."
            )),
        );
        dialog.add_response("cancel", "Cancel");
        dialog.add_response("both", "Play both");
        dialog.add_response("suspend", "Suspend it and play");
        dialog.set_response_appearance("suspend", adw::ResponseAppearance::Suggested);
        dialog.set_default_response(Some("suspend"));
        dialog.set_close_response("cancel");
        let answer = dialog.choose_future(&ui.window).await;
        let other = &game.record.product_id;
        match answer.as_str() {
            // It may have closed meanwhile, or be about to.
            "suspend" if !can_suspend(ui, other) => {}
            "suspend" if suspend_now(ui, other, Some(name), None).await => {
                aside.push(game.record.id)
            }
            "both" => {}
            _ => return false,
        }
    }
    has_room(ui, name).await
}

/// Whether to start a title with what the suspended games leave free.
async fn has_room(ui: &Ui, name: &str) -> bool {
    loop {
        let Ok(Some((held, free))) = run(ui, |games| Ok(games.tight())).await else {
            return true;
        };
        let names: Vec<&str> = held.iter().map(|game| game.record.name.as_str()).collect();
        let dialog = adw::AlertDialog::new(
            Some("Not much memory is free"),
            Some(&format!(
                "{:.1} GB is free for {name}, because {} suspended. A game that is ended here \
                 loses what it has not saved.",
                free as f64 / (1u64 << 30) as f64,
                match names.as_slice() {
                    [one] => format!("{one} is"),
                    many => format!("{} are", many.join(" and ")),
                },
            )),
        );
        dialog.add_response("cancel", "Cancel");
        for game in &held {
            let label = format!("End {} without saving", game.record.name);
            dialog.add_response(&game.record.id, &label);
            dialog.set_response_appearance(&game.record.id, adw::ResponseAppearance::Destructive);
        }
        dialog.add_response("play", &format!("Play {name} anyway"));
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        let answer = dialog.choose_future(&ui.window).await;
        match answer.as_str() {
            "play" => return true,
            "cancel" => return false,
            id => {
                let id = id.to_string();
                if let Err(error) = run(ui, move |games| games.end(&id)).await {
                    tell(ui, &format!("{error:#}."));
                    return false;
                }
            }
        }
    }
}

pub(crate) fn settings_group(ui: &Ui, paths: &Paths) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder()
        .title("Suspend games (experimental)")
        .build();
    let config = paths.config_dir().to_path_buf();
    let on = settings::suspend_games(&config);
    if let Err(error) = &on {
        let row = plain_row("Could not read settings", Some(&format!("{error:#}")));
        row.add_css_class("error");
        group.add(&row);
    }
    let on = on.unwrap_or(false);
    let switch = adw::SwitchRow::builder()
        .title("Suspend games")
        .subtitle(suspend::desktop_problem(paths).map_or_else(
            || {
                format!(
                    "Put a game aside and go on later where you were. Choosing another game \
                     suspends the one that runs, without asking. For games started from now on, \
                     but not those with anti-cheat. {LOST}"
                )
            },
            str::to_string,
        ))
        .subtitle_lines(6)
        .active(on)
        .build();
    switch.set_widget_name("suspend-games");
    group.add(&switch);
    if on {
        let swap = suspend::swap();
        let row = plain_row("Memory of suspended games goes to", Some(swap.text()));
        row.set_subtitle_lines(4);
        if matches!(swap, Swap::Nowhere | Swap::Unmovable) {
            row.add_css_class("warning");
        }
        group.add(&row);
        group.add(&most_row(ui, &config));
    }
    let ui = ui.clone();
    switch.connect_active_notify(move |switch| {
        let on = switch.is_active();
        if let Err(error) = settings::set_suspend_games(&config, on) {
            tell(&ui, &format!("{error:#}"));
        } else if on {
            explain(&ui);
        }
        render(&ui);
    });
    group
}

/// How many games can be suspended at a time.
fn most_row(ui: &Ui, config: &Path) -> adw::ComboRow {
    let choices: Vec<usize> = settings::SUSPENDED_GAMES.collect();
    let labels: Vec<String> = choices.iter().map(usize::to_string).collect();
    let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
    let most = settings::most_suspended_games(config);
    let row = adw::ComboRow::builder()
        .title("Suspended games at a time")
        .subtitle(match &most {
            Ok(_) => "Each one takes memory until you resume or end it".to_string(),
            Err(error) => format!("{error:#}"),
        })
        .use_markup(false)
        .model(&gtk::StringList::new(&labels))
        .build();
    row.set_widget_name("most-suspended-games");
    let most = most.unwrap_or(settings::DEFAULT_SUSPENDED_GAMES);
    let at = choices.iter().position(|n| *n == most);
    row.set_selected(at.unwrap_or(0) as u32);
    let (ui, config) = (ui.clone(), config.to_path_buf());
    row.connect_selected_notify(move |row| {
        let Some(most) = choices.get(row.selected() as usize) else {
            return;
        };
        if let Err(error) = settings::set_most_suspended_games(&config, *most) {
            tell(&ui, &format!("{error:#}"));
        }
    });
    row
}

/// Once, as it is turned on.
fn explain(ui: &Ui) {
    let dialog = adw::AlertDialog::new(
        Some("Suspended games are not saved"),
        Some(
            "This is like Quick Resume on an Xbox, but a suspended game is lost at a restart, \
             shutdown or sign-out, and when you close Ferestre. It stays in this computer's memory, \
             and may also be lost when that runs out. Save in the game before you suspend it.\n\n\
             When you choose another game, the one that runs is suspended at once, without a \
             question. Online play is disconnected. Games with anti-cheat cannot \
             be suspended.\n\nThis is experimental. It has been tried with only a few games, and not \
             while the computer sleeps. A game may not go on as it should, or end itself after a \
             longer pause.",
        ),
    );
    dialog.add_response("ok", "OK");
    dialog.set_default_response(Some("ok"));
    dialog.set_close_response("ok");
    dialog.present(Some(&ui.window));
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn game(product_id: &str, player: Option<&str>, at: Option<u64>) -> Game {
        let record = json!({
            "id": "0123456789abcdef", "product-id": product_id, "name": "Fixture",
            "prefix": "/games/fixture/pfx", "player": player, "boot": "", "run": 1,
            "run-started": 1, "suspended-at": at,
        });
        Game {
            record: serde_json::from_value(record).unwrap(),
            state: State::Suspended,
        }
    }

    #[test]
    fn a_suspended_game_keeps_the_account_it_was_started_with() {
        let own = game("9NTESTSUSPND", Some("one"), None);
        assert!(needs_account(&own, Some("one")) && needs_account(&own, None));
        assert!(!needs_account(&own, Some("other")));
        // Started when the client did not say whose it was.
        let unknown = game("9NTESTSUSPND", None, None);
        assert!(needs_account(&unknown, Some("one")));
        let local = game("LOCAL-FIXTURE", None, None);
        assert!(!needs_account(&local, Some("one")) && !needs_account(&local, None));
    }

    #[test]
    fn closing_names_the_suspended_games_and_no_other() {
        assert!(ended_by_closing(&[]).is_none());
        let mut runs = game("LOCAL-RUNS", None, None);
        runs.state = State::Running;
        let mut launches = vec![runs];
        assert!(ended_by_closing(&launches).is_none());
        launches.push(game("LOCAL-X", None, None));
        let (ids, text) = ended_by_closing(&launches).unwrap();
        assert_eq!(ids, ["0123456789abcdef"]);
        assert!(text.starts_with("Fixture is suspended. Closing Ferestre ends it"));
        launches.push(game("LOCAL-Y", None, None));
        let (ids, text) = ended_by_closing(&launches).unwrap();
        assert_eq!(ids.len(), 2);
        assert!(text.starts_with("Fixture, Fixture are suspended. Closing Ferestre ends them"));
    }

    #[test]
    fn when_a_game_was_suspended_is_a_time_and_not_how_long_ago() {
        let now = glib::DateTime::now_local().unwrap();
        let at = |time: &glib::DateTime| since(&game("LOCAL-X", None, Some(time.to_unix() as u64)));
        let time = now.format("%H:%M").unwrap();
        assert_eq!(at(&now), format!("suspended at {time}"));
        let before = at(&now.add_days(-2).unwrap());
        assert!(before.starts_with("suspended on ") && before.ends_with(time.as_str()));
        assert_eq!(since(&game("LOCAL-X", None, None)), "suspended");
    }
}
