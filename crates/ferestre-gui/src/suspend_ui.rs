//! Suspended games in the window: the switch, what a game's buttons do, and
//! what is asked before another game starts. See `ferestre_core::suspend`.
use super::*;
use ferestre_core::paths::Paths;
use ferestre_core::settings;
use ferestre_core::suspend::cover::{keep_ready, Cover};
use ferestre_core::suspend::place::{InMemory, Place, Places};
use ferestre_core::suspend::restart::{self, Kept};
use ferestre_core::suspend::{self, Again, Game, Games, Record, Resumed, State, Suspended};
use std::time::Duration;

const LOST: &str =
    "Like Quick Resume, but lost at a restart, shutdown or sign-out. Closing Ferestre \
                    can keep them. Save first.";
/// Under the buttons of a game that can be suspended.
pub(crate) const NOTE: &str = "Save before you suspend a game: it is lost at a restart, \
                               shutdown or sign-out. Online play is disconnected.";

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
        let mut ready = None;
        loop {
            // For the picture of a game that is resumed here.
            let is_likely = ui.window.is_active()
                && ui
                    .model
                    .borrow()
                    .launches
                    .iter()
                    .any(|game| game.state == State::Suspended);
            if !is_likely {
                ready = None;
            } else if ready.is_none() {
                ready = Some(keep_ready());
            }
            for gone in run(&ui, |games| Ok(games.tend())).await.unwrap_or_default() {
                match gone.again {
                    // It tells the player itself, wherever they are.
                    Some(again) => start_again(&ui, again),
                    None => tell(&ui, &suspend::gone_text(&gone.name)),
                }
            }
            glib::timeout_future_seconds(1).await;
        }
    });
}

/// Start a game whose launch has ended, and that cannot go on.
fn start_again(ui: &Ui, mut again: Again) {
    let paths = ui.model.borrow().paths.clone();
    let failed = paths.and_then(|paths| again.start(&paths).err());
    if let Some(error) = failed {
        let name = &again.name;
        tell(
            ui,
            &format!("{name} could not be resumed, and cannot be started again: {error}."),
        );
    }
}

/// The suspended games, as the player is asked about them when the window closes.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Held {
    /// By launch.
    pub ids: Vec<String>,
    /// All of them are on the disk too: they can go on from there once they have ended.
    pub are_on_the_disk: bool,
    pub text: String,
}

impl Held {
    /// What ends them is called.
    pub(crate) fn end_label(&self) -> &'static str {
        match self.ids.len() {
            _ if self.are_on_the_disk => "Keep on the disk only",
            1 => "Close game",
            _ => "Close games",
        }
    }
}

/// The suspended games, which closing the window ends if the player wants that, and what to
/// say of it.
pub(crate) fn held_at_close(launches: &[Game]) -> Option<Held> {
    let suspended = launches
        .iter()
        .filter(|game| game.state == State::Suspended);
    let (kept, others): (Vec<&Game>, Vec<&Game>) = suspended.clone().partition(|game| {
        matches!(game.record.kept, Some(Kept::Yes { .. })) && game.record.is_checked()
    });
    let names = |games: &[&Game]| -> String {
        let names: Vec<_> = games.iter().map(|game| game.record.name.as_str()).collect();
        names.join(", ")
    };
    let all: Vec<&Game> = suspended.collect();
    let (are, them, they, the_game) = match all.len() {
        0 => return None,
        1 => ("is", "it", "it has", "the game"),
        _ => ("are", "them", "they have", "the games"),
    };
    let ends = match (kept.len(), others.len()) {
        (0, _) => format!("If you close {the_game}, what {they} not saved is lost."),
        (1, 0) => "It is on the disk too. If you keep it only there, its memory is free, and it \
                   takes longer to come back."
            .into(),
        (_, 0) => "They are on the disk too. If you keep them only there, their memory is free, \
                   and they take longer to come back."
            .into(),
        _ => format!(
            "If you close the games, these stay on the disk and can be resumed from there: {}. \
             What the others have not saved is lost: {}.",
            names(&kept),
            names(&others)
        ),
    };
    Some(Held {
        ids: all.iter().map(|game| game.record.id.clone()).collect(),
        are_on_the_disk: others.is_empty(),
        text: format!(
            "{} {are} suspended. If you keep {them} suspended, you can resume {them} when you \
             open Ferestre again. {ends}",
            names(&all)
        ),
    })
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

/// End these launches, but none that was resumed since. What is kept of them on the
/// disk stays. Returns whether none of
/// them is suspended any more, and says so if one is.
pub(crate) async fn end_to_close(ui: &Ui, ids: Vec<String>) -> bool {
    let done = run(ui, move |games| {
        let mut failed = Ok(());
        for game in games.suspended() {
            if ids.contains(&game.record.id) {
                failed = failed.and(games.put_down(&game.record.id));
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
/// so, with what the launch `said` of it: that is no crash of the game's.
pub(crate) fn still_there(ui: &Ui, product_id: &str, name: &str, said: Option<&str>) -> bool {
    refresh(ui);
    let state = suspended(&ui.model.borrow(), product_id).map(|game| game.state);
    match state {
        Some(State::Kept) => match said.and_then(restart::not_yet) {
            Some(why) => tell(ui, &why),
            None => tell(
                ui,
                &format!("{name} is on the disk and can still be resumed."),
            ),
        },
        Some(_) => tell(ui, &suspend::unattended_text(name)),
        None => {}
    }
    state.is_some()
}

pub(crate) fn refresh(ui: &Ui) {
    let Some(games) = games(ui) else {
        return;
    };
    let now = games.all();
    let mut known = adopt(&mut ui.running.borrow_mut(), &now);
    known |= came_back(&mut ui.running.borrow_mut(), &now, |id| {
        let processes = games.processes(id).into_iter();
        processes.rev().find_map(launch_state::tag_of)
    });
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

/// A game that came back from the disk still has the marker of the launch that started
/// it, which is what its processes are known by. Returns whether that changed any.
fn came_back(
    running: &mut BTreeMap<String, stop::Launch>,
    now: &[Game],
    tag_of: impl Fn(&str) -> Option<String>,
) -> bool {
    let mut changed = false;
    for game in now.iter().filter(|game| game.state == State::Running) {
        let key = game.record.product_id.to_ascii_uppercase();
        let starting =
            |launch: &&mut stop::Launch| !launch.ready && game.record.run() == Some(launch.pgid);
        let Some(launch) = running.get_mut(&key).filter(starting) else {
            continue;
        };
        if let Some(tag) = tag_of(&game.record.id).filter(|tag| *tag != launch.tag) {
            launch.tag = tag;
            launch.ready = true;
            changed = true;
        }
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
    let launches = model.launches.iter().filter(|game| {
        game.state != State::Gone && game.record.product_id.eq_ignore_ascii_case(product_id)
    });
    // One that waits on the disk is behind one that runs.
    launches.min_by_key(|game| game.state == State::Kept)
}

/// Whether a game is suspended, in memory or on the disk.
pub(crate) fn waits(game: &Game) -> bool {
    matches!(game.state, State::Suspended | State::Kept)
}

pub(crate) fn suspended<'a>(model: &'a Model, product_id: &str) -> Option<&'a Game> {
    launch(model, product_id).filter(|game| waits(game))
}

/// What becomes of a suspended game at a restart, or what it can do after one.
pub(crate) fn outlook(game: &Game) -> String {
    match (&game.state, &game.record.kept) {
        (State::Kept, _) => restart::outlook(&game.record),
        (_, Some(kept)) => kept.text(),
        _ => "lost at a restart, shutdown or sign-out".into(),
    }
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
        held.find(|game| waits(game) && needs_account(game, player))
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
    let done = run_quietly(ui, work).await;
    refresh(ui);
    done
}

async fn run_quietly<T: Send + 'static>(
    ui: &Ui,
    work: impl FnOnce(&Games) -> anyhow::Result<T> + Send + 'static,
) -> anyhow::Result<T> {
    let games = games(ui).ok_or_else(|| anyhow::anyhow!("no state folder"))?;
    let done = gio::spawn_blocking(move || work(&games)).await;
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
    let text = format!("Suspending {name}. This can take some seconds.");
    let done = run_long(ui, text, move |games| {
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
            if let Ok(Some((held, free))) = run(&ui, |games| Ok(games.tight())).await {
                tell(&ui, &suspend::tight_text(&held, free, "another game"));
            }
        }
    });
}

/// [`run`], and say what it does if that takes a while.
async fn run_long<T: Send + 'static>(
    ui: &Ui,
    text: String,
    work: impl FnOnce(&Games) -> anyhow::Result<T> + Send + 'static,
) -> anyhow::Result<T> {
    let told = {
        let ui = ui.clone();
        glib::spawn_future_local(async move {
            glib::timeout_future_seconds(1).await;
            ui.toasts.add_toast(toast(text));
        })
    };
    let done = run(ui, work).await;
    told.abort();
    done
}

/// Let the game of a launch go on.
async fn bring_back<T: Send + 'static>(
    ui: &Ui,
    name: &str,
    work: impl FnOnce(&Games) -> anyhow::Result<T> + Send + 'static,
) -> anyhow::Result<T> {
    let text = format!("Bringing {name} back into memory. This can take a minute.");
    run_long(ui, text, work).await
}

/// Resume a game, or have it started again if it can never go on, which its new launch
/// tells the player. While it only cannot go on now, they are asked. Returns whether
/// it runs then.
async fn resume(ui: &Ui, record: &Record) -> bool {
    let Some(paths) = ui.model.borrow().paths.clone() else {
        return false;
    };
    let (mut drops, mut record) = (false, record.clone());
    loop {
        let (of, paths) = (record.clone(), paths.clone());
        let name = &record.name;
        let done = bring_back(ui, name, move |games| match drops {
            true => games.drop_and_start(&of, &paths),
            false => games.resume_or_start(&of, &paths),
        });
        let error = match done.await {
            Ok(Resumed::GoesOn) => return true,
            Ok(Resumed::Again(again)) => return again.is_back,
            Err(error) => error,
        };
        // Then there is nothing to ask about.
        let now = suspended(&ui.model.borrow(), &record.product_id).cloned();
        let Some(now) = now.filter(|_| !is_leaving(ui)) else {
            tell(ui, &format!("{error:#}."));
            return false;
        };
        // The next answer is about the game as it is now.
        record = now.record;
        let name = &record.name;
        Cover::leave();
        window_activation::present(ui);
        let dialog = adw::AlertDialog::new(
            Some(&format!("{name} cannot go on yet")),
            Some(&suspend::again::later_text(&error)),
        );
        dialog.add_response("cancel", "Later");
        dialog.add_response("again", "Start again without it");
        dialog.add_response("retry", "Try again");
        dialog.set_response_appearance("again", adw::ResponseAppearance::Destructive);
        dialog.set_response_appearance("retry", adw::ResponseAppearance::Suggested);
        dialog.set_default_response(Some("retry"));
        dialog.set_close_response("cancel");
        match dialog.choose_future(&ui.window).await.as_str() {
            "retry" => drops = false,
            "again" => drops = true,
            _ => return false,
        }
    }
}

fn tell_suspended(ui: &Ui, name: &str) {
    let kept = {
        let model = ui.model.borrow();
        let mut held = model.launches.iter();
        let game = held.find(|game| game.state == State::Suspended && game.record.name == name);
        game.and_then(|game| Some(game.record.kept.as_ref()?.text()))
    };
    let text = kept.unwrap_or_else(|| "It is lost at a restart, shutdown or sign-out.".into());
    ui.toasts
        .add_toast(toast(format!("{name} is suspended. {text}")));
}

/// How to start `ferestre` for a title that can be suspended, apart from this window's
/// AppImage. `None` where it is started as ever.
pub(crate) fn launch_command(ui: &Ui, product_id: &str) -> Option<std::process::Command> {
    let can_be = is_on(ui) && !is_elsewhere(&ui.model.borrow(), product_id);
    can_be.then(suspend::apart::command).flatten()
}

/// Whether Settings has a running game suspended for the one that is chosen.
fn is_on(ui: &Ui) -> bool {
    let model = ui.model.borrow();
    let paths = model.paths.as_ref();
    paths.is_some_and(|paths| settings::suspend_games(paths.config_dir()).unwrap_or(false))
}

/// Whether a title is still to be put aside: it runs and can be suspended, or
/// its memory is being moved.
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
        Cover::leave();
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
    let paths = ui.model.borrow().paths.clone();
    let Some(paths) = paths.filter(|_| !aside.is_empty()) else {
        return Cover::leave();
    };
    for id in aside {
        let paths = paths.clone();
        let done = run(ui, move |games| match games.get(&id) {
            Some(game) if game.state == State::Suspended => {
                games.resume_or_start(&game.record, &paths).map(drop)
            }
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
    if game.state == State::Kept {
        // Its launch brings it back.
        return before_start(ui, product_id, &game.record.name);
    }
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
        // From the press on. It goes if nothing comes of this.
        let _cover = Cover::comes(&game.record);
        let (id, name) = (game.record.id.clone(), game.record.name.clone());
        let mut aside = Vec::new();
        if make_way(&ui, running, &name, Some(&id), &mut aside).await {
            // If it was started again, what was suspended for it stays so.
            if resume(&ui, &game.record).await {
                return;
            }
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
    let is_on_disk =
        suspended(&ui.model.borrow(), product_id).is_some_and(|game| game.state == State::Kept);
    let dialog = adw::AlertDialog::new(
        Some(&format!("End {name}?")),
        Some(if is_on_disk {
            "It is suspended on the disk. If you end it, that is deleted, and what the game has \
             not saved is lost."
        } else {
            "It is suspended, and only a game that runs can save. Resume it and close it, or \
             end it now and lose what it has not saved."
        }),
    );
    dialog.add_response("cancel", "Cancel");
    dialog.add_response("end", "End without saving");
    if !is_on_disk {
        dialog.add_response("close", "Resume and close it");
    }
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
            let done = bring_back(&ui, &name, move |games| games.resume_to_close(&id));
            if let Err(error) = done.await {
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
        return Cover::leave();
    }
    let Some(change) = begin_change(ui, product_id) else {
        return;
    };
    let running = others(ui, product_id);
    let (ui, product_id, name) = (ui.clone(), product_id.to_string(), name.to_string());
    glib::spawn_future_local(async move {
        let _change = change;
        // If the bar has suspended a game for this one, its picture is there.
        let cover = Cover::starts(&product_id, &name);
        let mut aside = Vec::new();
        let go = has_way(&ui, running, &name, &mut aside).await && !is_leaving(&ui);
        if go && start_title(&ui, &product_id, &name) {
            keep_cover(&ui, &product_id, cover);
            until_it_runs(&ui, &product_id).await;
        } else {
            drop(cover);
            go_back(&ui, aside).await;
        }
    });
}

/// Until the window of this title is there, which the picture itself looks for. But
/// whatever there is to ask is asked here.
fn keep_cover(ui: &Ui, product_id: &str, cover: Option<Cover>) {
    let Some(cover) = cover else { return };
    let (ui, key) = (ui.clone(), product_id.to_ascii_uppercase());
    glib::spawn_future_local(async move {
        let mut looks = 300;
        while looks > 0 && ui.running.borrow().contains_key(&key) {
            if ui.window.visible_dialog().is_some() {
                Cover::leave();
                break;
            }
            looks -= 1;
            glib::timeout_future(Duration::from_millis(200)).await;
        }
        drop(cover);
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
                 game is lost at a restart, shutdown or sign-out. Online play is disconnected."
            )),
        );
        dialog.add_response("cancel", "Cancel");
        dialog.add_response("both", "Play both");
        dialog.add_response("suspend", "Suspend it and play");
        dialog.set_response_appearance("suspend", adw::ResponseAppearance::Suggested);
        dialog.set_default_response(Some("suspend"));
        dialog.set_close_response("cancel");
        Cover::leave();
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
        let dialog = adw::AlertDialog::new(
            Some("Not much memory is free"),
            Some(&format!(
                "{} A game that you end here loses it too.",
                suspend::tight_text(&held, free, name)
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
        Cover::leave();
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
    let lets_go = on && settings::suspend_over_restart(&config).unwrap_or(false);
    let switch = adw::SwitchRow::builder()
        .title("Suspend games")
        .subtitle(suspend::session_problem(paths, lets_go).map_or_else(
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
        place_rows(ui, paths, &group);
        group.add(&most_row(ui, &config));
        group.add(&picture_row(ui, &config));
        group.add(&restart_row(ui, paths, &config));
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

/// Whether suspended games are also written to the disk.
fn restart_row(ui: &Ui, paths: &Paths, config: &Path) -> adw::SwitchRow {
    let on = settings::suspend_over_restart(config);
    let text = match &on {
        Ok(_) => restart::SWITCH.to_string(),
        Err(error) => format!("{error:#}"),
    };
    let is_on = on.as_ref().is_ok_and(|on| *on);
    let row = adw::SwitchRow::builder()
        .title("Keep suspended games after a restart (experimental)")
        .subtitle(text)
        .use_markup(false)
        .subtitle_lines(12)
        .active(is_on)
        .build();
    row.set_widget_name("suspend-over-restart");
    if is_on {
        // A big file of the runtime is read for it.
        let (row, paths) = (row.downgrade(), paths.clone());
        glib::spawn_future_local(async move {
            let problem = gio::spawn_blocking(move || restart::runtime_problem(&paths)).await;
            if let Some((row, why)) = row.upgrade().zip(problem.unwrap_or_default()) {
                row.set_subtitle(&format!("{why} {}", restart::SWITCH));
            }
        });
    }
    let (ui, config) = (ui.clone(), config.to_path_buf());
    row.connect_active_notify(move |row| {
        let on = row.is_active();
        if let Err(error) = settings::set_suspend_over_restart(&config, on) {
            return tell(&ui, &format!("{error:#}"));
        }
        if on {
            let (ui, row, config) = (ui.clone(), row.clone(), config.clone());
            glib::spawn_future_local(async move {
                let problem = gio::spawn_blocking(restart::problem).await;
                if let Some(why) = problem.unwrap_or_default() {
                    tell(&ui, &why);
                    let _ = settings::set_suspend_over_restart(&config, false);
                    row.set_active(false);
                } else {
                    // The row says what else there is.
                    render(&ui);
                }
            });
        }
    });
    row
}

thread_local! {
    /// What the drives said last, to show until they answer again.
    static PLACE: RefCell<Option<Place>> = const { RefCell::new(None) };
}

/// [`PlaceRows::asked`] once its rows have left the page.
const GONE: u32 = u32::MAX;
const NO_NVME: &str =
    "This is the default here: Ferestre found no NVMe drive that it can write to. \
                       You can choose a disk all the same.";

/// Where suspended games go. What the rows say is asked of the drives, which may
/// take a while, so it is filled in later.
#[derive(Clone)]
struct PlaceRows {
    ui: Ui,
    paths: Paths,
    to: adw::ComboRow,
    folder: adw::ActionRow,
    choose: gtk::Button,
    default: gtk::Button,
    /// What there is to know about the place, a warning mostly.
    note: adw::ActionRow,
    memory: adw::ActionRow,
    graphics: adw::ActionRow,
    /// The rows are being filled in, not used.
    filling: Rc<Cell<bool>>,
    /// How often, or [`GONE`].
    asked: Rc<Cell<u32>>,
}

fn place_rows(ui: &Ui, paths: &Paths, group: &adw::PreferencesGroup) {
    let button = |label: &str| {
        let button = gtk::Button::builder().label(label);
        button.valign(gtk::Align::Center).build()
    };
    let plain = |title: &str| {
        let row = plain_row(title, None);
        row.set_subtitle_lines(6);
        group.add(&row);
        row
    };
    let to = adw::ComboRow::builder()
        .title("Suspended games go to")
        .use_markup(false)
        .subtitle_lines(4)
        .model(&gtk::StringList::new(&["A disk", "Memory (RAM) only"]))
        .build();
    to.set_widget_name("suspend-to");
    group.add(&to);
    let rows = PlaceRows {
        ui: ui.clone(),
        paths: paths.clone(),
        to,
        folder: plain("Folder for suspended games"),
        choose: button("Choose…"),
        default: button("Use the default"),
        note: plain(""),
        memory: plain("Memory of suspended games"),
        graphics: plain("Graphics memory of suspended games"),
        filling: Rc::default(),
        asked: Rc::default(),
    };
    rows.choose.set_widget_name("suspend-folder");
    rows.default.set_widget_name("suspend-folder-default");
    rows.default
        .set_tooltip_text(Some("Let Ferestre choose the folder"));
    rows.folder.add_suffix(&rows.default);
    rows.folder.add_suffix(&rows.choose);
    rows.note.set_widget_name("suspend-place-note");
    rows.note.set_title_lines(6);
    rows.fill(PLACE.with_borrow(Clone::clone));
    rows.ask();

    // The buttons belong to rows that they keep, until those leave the page.
    let page = Rc::new(rows.clone());
    group.connect_destroy(glib::clone!(
        #[strong]
        page,
        move |_| page.asked.set(GONE)
    ));
    let used = Rc::downgrade(&page);
    page.to.connect_selected_notify(move |to| {
        let Some(rows) = used.upgrade().filter(|rows| !rows.filling.get()) else {
            return;
        };
        let disk = to.selected() == 0;
        rows.change(move |places| places.allow_disk(disk));
    });
    let used = Rc::downgrade(&page);
    page.default.connect_clicked(move |_| {
        if let Some(rows) = used.upgrade() {
            // This button goes away.
            rows.choose.grab_focus();
            rows.change(|places| places.forget_choice(true));
        }
    });
    let used = Rc::downgrade(&page);
    page.choose.connect_clicked(move |_| {
        let Some(rows) = used.upgrade() else {
            return;
        };
        let own = settings::suspend_to(rows.paths.config_dir()).ok();
        let own = own.and_then(|to| to.folder).unwrap_or_default();
        let target = gtk::Entry::builder().text(own.to_string_lossy()).build();
        // The page may be drawn anew while the folder is looked for.
        let chosen = rows.as_ref().clone();
        target.connect_text_notify(move |target| {
            let folder = PathBuf::from(target.text().as_str());
            chosen.change(move |places| places.choose(&folder).map(drop));
        });
        let title = "Choose folder for suspended games";
        folder_picker::open_titled(&rows.ui, target.upcast_ref(), title);
    });
}

impl PlaceRows {
    /// Do this with the settings, and show what came of it.
    fn change(&self, work: impl FnOnce(&Places) -> anyhow::Result<()> + Send + 'static) {
        let (rows, places) = (self.clone(), Places::of(&self.paths));
        glib::spawn_future_local(async move {
            let done = gio::spawn_blocking(move || work(&places)).await;
            if let Ok(Err(error)) = done {
                tell(&rows.ui, &format!("{error:#}."));
            }
            if rows.asked.get() == GONE {
                render(&rows.ui);
            } else {
                rows.ask();
            }
        });
    }

    /// Ask the drives. Only the last answer counts.
    fn ask(&self) {
        let asked = self.asked.get() + 1;
        self.asked.set(asked);
        let (rows, places) = (self.clone(), Places::of(&self.paths));
        glib::spawn_future_local(async move {
            let place = gio::spawn_blocking(move || places.find()).await.ok();
            if rows.asked.get() == asked {
                PLACE.set(place.clone());
                rows.fill(place);
            }
        });
    }

    fn fill(&self, place: Option<Place>) {
        let own = settings::suspend_to(self.paths.config_dir()).unwrap_or_default();
        let in_memory = match &place {
            Some(place) => matches!(place, Place::Memory(InMemory::Chosen | InMemory::NoNvme)),
            None => own.disk == Some(false),
        };
        self.filling.set(true);
        self.to.set_selected(in_memory.into());
        self.filling.set(false);
        self.to.set_subtitle(if in_memory {
            "Nothing is written to a disk. The game stays in memory, so there is less room for the \
             next one"
        } else {
            "It counts from the next suspend. Games that are suspended now stay where they are"
        });
        self.folder.set_visible(!in_memory);
        self.default.set_visible(own.folder.is_some());
        let text = match &place {
            Some(Place::Disk(it)) => {
                let is_default = if own.folder.is_none() {
                    " (default)"
                } else {
                    ""
                };
                format!("{}{is_default}\n{}", it.path.display(), it.text())
            }
            Some(Place::Memory(InMemory::Unusable(path, _))) => path.display().to_string(),
            Some(Place::Memory(_)) => String::new(),
            None => "Looking at the drives…".into(),
        };
        self.folder.set_subtitle(&text);
        let is_default = place == Some(Place::Memory(InMemory::NoNvme));
        let note = if is_default {
            Some(NO_NVME.to_string())
        } else {
            place.as_ref().and_then(Place::warning)
        };
        self.note.set_visible(note.is_some());
        self.note.set_title(&note.unwrap_or_default());
        mark(&self.note, !is_default);
        self.memory.set_visible(place.is_some());
        self.graphics.set_visible(place.is_some());
        let Some(place) = place else {
            return;
        };
        let (memory, graphics) = (
            suspend::memory_goes_to(&self.paths, &place),
            suspend::graphics_go_to(&self.paths, &place),
        );
        for (row, text, moves) in [
            (&self.memory, memory.0.as_str(), memory.1),
            (&self.graphics, graphics.0.as_str(), graphics.1),
        ] {
            row.set_subtitle(text);
            // Where nothing goes to a disk, that has been said already.
            mark(row, !moves && place.folder().is_some());
        }
    }
}

fn mark(row: &adw::ActionRow, warns: bool) {
    if warns {
        row.add_css_class("warning");
    } else {
        row.remove_css_class("warning");
    }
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

/// Whether the game's last picture is there meanwhile.
fn picture_row(ui: &Ui, config: &Path) -> adw::SwitchRow {
    let on = settings::suspend_picture(config);
    let row = adw::SwitchRow::builder()
        .title("Keep the game's picture on the screen")
        .subtitle(match &on {
            Ok(_) => {
                "While a full-screen game is suspended or comes back, instead of the desktop. \
                      Escape or B hides it"
                    .to_string()
            }
            Err(error) => format!("{error:#}"),
        })
        .subtitle_lines(3)
        .use_markup(false)
        .active(on.unwrap_or(false))
        .build();
    row.set_widget_name("suspend-picture");
    let (ui, config) = (ui.clone(), config.to_path_buf());
    row.connect_active_notify(move |row| {
        if let Err(error) = settings::set_suspend_picture(&config, row.is_active()) {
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
             shutdown or sign-out. If you close Ferestre, you can keep it suspended. Much of it \
             stays in this computer's memory, and it may also be lost when that runs out. Save in \
             the game before you suspend it.\n\n\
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
    fn a_game_from_the_disk_is_known_by_the_marker_it_was_started_with() {
        // This very process stands for its `ferestre run`.
        let mut back = game("LOCAL-FIXTURE", None, None);
        let own = std::process::id();
        let launch = |tag: &str| stop::Launch {
            tag: tag.into(),
            ..stop::Launch::new(own, std::time::Instant::now())
        };
        let boot = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").unwrap();
        let stat = std::fs::read_to_string("/proc/self/stat").unwrap();
        let started = stat.rsplit(')').next().unwrap().split_whitespace().nth(19);
        let mut record = serde_json::to_value(&back.record).unwrap();
        record["boot"] = json!(boot.trim());
        record["run"] = json!(own);
        record["run-started"] = json!(started.unwrap().parse::<u64>().unwrap());
        back.record = serde_json::from_value(record).unwrap();
        back.state = State::Running;
        let mut running = BTreeMap::from([("LOCAL-FIXTURE".to_string(), launch("new"))]);
        let mut known = |games: &[Game], tag: &str| {
            let changed = came_back(&mut running, games, |_| Some(tag.into()));
            (changed, running["LOCAL-FIXTURE"].clone())
        };
        let now = [back];
        assert!(!known(&now, "new").0, "it was just started");
        let (changed, launch) = known(&now, "old");
        assert!(changed && launch.ready && launch.tag == "old");
        assert!(!known(&now, "older").0);
    }

    #[test]
    fn closing_names_the_suspended_games_and_no_other() {
        assert!(held_at_close(&[]).is_none());
        let mut runs = game("LOCAL-RUNS", None, None);
        runs.state = State::Running;
        let mut launches = vec![runs];
        assert!(held_at_close(&launches).is_none());
        launches.push(game("LOCAL-X", None, None));
        let held = held_at_close(&launches).unwrap();
        assert_eq!(held.ids, ["0123456789abcdef"]);
        assert_eq!(held.end_label(), "Close game");
        assert!(held
            .text
            .starts_with("Fixture is suspended. If you keep it suspended, you can"));
        assert!(held.text.ends_with("what it has not saved is lost."));
        launches.push(game("LOCAL-Y", None, None));
        let held = held_at_close(&launches).unwrap();
        assert_eq!((held.ids.len(), held.end_label()), (2, "Close games"));
        assert!(held
            .text
            .starts_with("Fixture, Fixture are suspended. If you keep them suspended"));
    }

    #[test]
    fn closing_loses_nothing_of_a_game_that_is_on_the_disk_too() {
        let mut kept = game("LOCAL-X", None, None);
        kept.record.kept = Some(Kept::Yes { bytes: 1 << 30 });
        let held = held_at_close(std::slice::from_ref(&kept)).unwrap();
        assert!(held.ids.len() == 1 && held.are_on_the_disk);
        assert_eq!(held.end_label(), "Keep on the disk only");
        assert!(!held.text.contains("lost"), "{}", held.text);
        let mut other = game("LOCAL-Y", None, None);
        other.record.name = "Other".into();
        let held = held_at_close(&[kept.clone(), other]).unwrap();
        assert!(held.ids.len() == 2 && !held.are_on_the_disk);
        assert_eq!(held.end_label(), "Close games");
        assert!(held.text.contains("from there: Fixture."), "{}", held.text);
        assert!(held.text.ends_with("is lost: Other."), "{}", held.text);
        // One that waits there since a restart is not asked about.
        kept.state = State::Kept;
        assert!(held_at_close(&[kept]).is_none());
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
