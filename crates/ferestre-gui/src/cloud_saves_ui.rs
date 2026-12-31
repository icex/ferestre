//! The window's half of Xbox cloud saves: the switch, the line on a game's page
//! and the questions. `ferestre run` and `ferestre saves` do the work and say how
//! it goes on their stderr (see `ferestre_core::cloud_saves::events`).

use super::*;
use ferestre_core::cloud_saves::client;
use ferestre_core::cloud_saves::events::{self, Asked, Event, Question, Side};
use ferestre_core::cloud_saves::state::{Mode, Settings};
use ferestre_core::cloud_saves::sync::Answer;
use ferestre_core::paths::Paths;
use ferestre_core::presence;

const SWITCH: &str = "Sync saves with Xbox (experimental)";

/// The Player, as far as the saves need to know.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Player {
    id: String,
    label: String,
    /// The client can sync saves.
    can_sync: bool,
}

impl Player {
    pub(super) fn of(
        profiles: &accounts::Profiles,
        roles: Option<&accounts::Selection>,
    ) -> Option<Self> {
        let player = presence::player(profiles, roles)?;
        Some(Self {
            id: player.id.clone(),
            label: player.label.clone(),
            can_sync: client::supported(profiles),
        })
    }
}

/// What a launch, or a sync that was asked for here, has said.
struct Going {
    last: Event,
    /// The game has not started yet.
    is_before: bool,
    /// The cloud was asked, so it is worth saying what came of it.
    has_asked: bool,
    /// Its process group, for a launch.
    pgid: Option<u32>,
    /// The player does not want to wait: start it again without syncing.
    skips: bool,
}

impl Going {
    fn new(pgid: Option<u32>) -> Self {
        Self {
            last: Event::Checking { is_after: false },
            is_before: true,
            has_asked: false,
            pgid,
            skips: false,
        }
    }

    /// Takes in what is said. `true` if what came of it is worth telling.
    fn hear(&mut self, event: &Event) -> bool {
        self.last = event.clone();
        match event {
            Event::Checking { is_after } => {
                self.has_asked = true;
                // Also the first thing that is said, if the game came back after
                // a restart.
                self.is_before &= !is_after;
            }
            Event::Uploading { .. } => self.has_asked = true,
            Event::Synced { .. } | Event::Local { .. } | Event::Waiting { .. } => {
                self.is_before = false;
            }
            _ => {}
        }
        let is_told = std::mem::take(&mut self.has_asked) && !self.skips;
        self.has_asked = is_told
            && matches!(
                event,
                Event::Checking { .. } | Event::Downloading { .. } | Event::Uploading { .. }
            );
        is_told
    }

    /// Whether the game is over, and its launch only uploads saves.
    fn is_uploading(&self) -> bool {
        !self.is_before && going_text(self).is_some()
    }
}

#[derive(Default)]
pub(super) struct State {
    player: Option<Player>,
    going: BTreeMap<String, Going>,
    /// The lines on the pages that are open.
    lines: Vec<Line>,
}

struct Line {
    product_id: String,
    name: String,
    place: glib::WeakRef<gtk::Box>,
}

/// The accounts were looked at.
pub(super) fn set_player(ui: &Ui, player: Option<Player>) {
    let is_new = ui.saves.borrow().player != player;
    ui.saves.borrow_mut().player = player;
    if is_new {
        render_soon(ui);
    }
}

fn config_dir(ui: &Ui) -> Option<PathBuf> {
    let model = ui.model.borrow();
    let paths = model.paths.as_ref()?;
    Some(paths.config_dir().to_path_buf())
}

/// The Player's choice for this game, or None if there is nothing to choose.
fn mode_for(ui: &Ui, product_id: &str) -> Option<Mode> {
    let state = ui.saves.borrow();
    let player = state.player.as_ref().filter(|player| player.can_sync)?;
    let settings = Settings::load(&config_dir(ui)?);
    // For a game that was turned off by itself there still is.
    let is_on = settings.mode(&player.id) != Mode::Off;
    is_on.then(|| settings.mode_for(&player.id, product_id))
}

pub(super) fn settings_group(ui: &Ui, paths: &Paths) -> Option<adw::PreferencesGroup> {
    let player = ui.saves.borrow().player.clone()?;
    if !player.can_sync {
        return None;
    }
    let config = paths.config_dir().to_path_buf();
    let mode = Settings::load(&config).mode(&player.id);
    let text = "Your saves are downloaded before a game starts and uploaded after it ends.";
    let text = match mode {
        Mode::Download => format!("{text} Now only downloads are turned on."),
        _ => text.to_string(),
    };
    let switch = adw::SwitchRow::builder()
        .title(SWITCH)
        .subtitle(text)
        .subtitle_lines(4)
        .active(mode != Mode::Off)
        .build();
    switch.set_widget_name("sync-saves");
    let group = adw::PreferencesGroup::builder().title("Saves").build();
    group.add(&switch);
    let ui = ui.clone();
    switch.connect_active_notify(move |switch| {
        let mode = match switch.is_active() {
            true => Mode::Sync,
            false => Mode::Off,
        };
        if let Err(error) = Settings::set_mode(&config, &player.id, mode) {
            suspend_ui::tell(&ui, &format!("{error:#}"));
        }
        render(&ui);
    });
    Some(group)
}

/// What the menu of a game offers: to turn this game off, or on again.
pub(super) fn menu_item(ui: &Ui, product_id: &str) -> Option<&'static str> {
    Some(match mode_for(ui, product_id)? {
        Mode::Off => "Sync saves",
        _ => "Stop syncing saves",
    })
}

/// That was chosen.
pub(super) fn switch_game(ui: &Ui, product_id: &str) {
    let is_off = mode_for(ui, product_id) == Some(Mode::Off);
    set_game(ui, product_id, is_off);
}

fn set_game(ui: &Ui, product_id: &str, on: bool) {
    let player = ui.saves.borrow().player.as_ref().map(|it| it.id.clone());
    let Some((player, config)) = player.zip(config_dir(ui)) else {
        return;
    };
    if let Err(error) = Settings::set_game(&config, &player, product_id, on) {
        suspend_ui::tell(ui, &format!("{error:#}"));
    }
    update_lines(ui, product_id);
    render(ui);
}

/// A time as in "today, 14:32".
fn when(time: Option<u64>) -> String {
    let text = || {
        let at = glib::DateTime::from_unix_local(i64::try_from(time?).ok()?).ok()?;
        let now = glib::DateTime::now_local().ok()?;
        let yesterday = now.add_days(-1).ok()?;
        let form = if at.ymd() == now.ymd() {
            "today, %H:%M"
        } else if at.ymd() == yesterday.ymd() {
            "yesterday, %H:%M"
        } else {
            "%-d %b %Y, %H:%M"
        };
        at.format(form).ok()
    };
    text().map_or_else(|| "time not known".into(), |text| text.to_string())
}

fn side_text(side: Option<Side>) -> String {
    side.map_or_else(
        || "no save".into(),
        |side| format!("{}, {}", when(side.time), events::size_text(side.size)),
    )
}

/// The line on a game's page. It has nothing in it if saves are not synced.
pub(super) fn line(ui: &Ui, product_id: &str, name: &str) -> gtk::Box {
    let place = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    place.set_visible(false);
    place.set_widget_name("saves-line");
    let mut state = ui.saves.borrow_mut();
    state.lines.retain(|line| line.place.upgrade().is_some());
    state.lines.push(Line {
        product_id: product_id.to_string(),
        name: name.to_string(),
        place: place.downgrade(),
    });
    drop(state);
    update_lines(ui, product_id);
    place
}

/// What the line offers to do.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Offer {
    Upload,
    Choose,
    PlayWithout,
}

impl Offer {
    fn label(self) -> &'static str {
        match self {
            Self::Upload => "Upload Now",
            Self::Choose => "Choose Now",
            Self::PlayWithout => "Play Without Syncing",
        }
    }
}

/// What to say while a sync goes on.
fn going_text(going: &Going) -> Option<(String, Option<Offer>)> {
    let offer = (going.is_before && going.pgid.is_some()).then_some(Offer::PlayWithout);
    let begun = match going.is_before {
        true => "Syncing saves…",
        false => "Uploading saves…",
    };
    let text = match going.last {
        Event::Checking { .. } => begun.to_string(),
        Event::Downloading { done, total } | Event::Uploading { done, total } if total > 0 => {
            let (done, total) = (events::size_text(done), events::size_text(total));
            format!("{begun} {done} of {total}")
        }
        Event::Downloading { .. } | Event::Uploading { .. } => begun.to_string(),
        _ => return None,
    };
    Some((text, offer))
}

/// What to say otherwise, from `ferestre saves status --json`.
fn status_text(status: &serde_json::Value) -> Option<(String, Option<Offer>)> {
    if status["mode"].as_str()? == "off" {
        return None;
    }
    let (text, offer) = match (status["why"].as_str(), status["synced_at"].as_u64()) {
        (None, Some(at)) => (format!("Saves synced {}", when(Some(at))), None),
        (None, None) => return None,
        (Some("question"), _) => (events::text("question").into(), Some(Offer::Choose)),
        (Some("waiting" | "network" | "timeout" | "stopped" | "other"), _) => {
            ("Not uploaded yet.".into(), Some(Offer::Upload))
        }
        (Some(why @ ("partly" | "elsewhere" | "unauthorized" | "in-use")), _) => {
            (events::waiting_text(why).into(), Some(Offer::Upload))
        }
        (Some(why), _) => (events::waiting_text(why).into(), None),
    };
    let text = match status["others_stay"] == true {
        true => format!("{text} Some of this game's saves stay on this PC."),
        false => text,
    };
    Some((text, offer))
}

/// Draw the lines of this game again.
fn update_lines(ui: &Ui, product_id: &str) {
    let places = || {
        let state = ui.saves.borrow();
        let lines = state.lines.iter();
        let its = lines.filter(|line| line.product_id.eq_ignore_ascii_case(product_id));
        let places = its.filter_map(|line| Some((line.name.clone(), line.place.upgrade()?)));
        places.collect::<Vec<_>>()
    };
    if places().is_empty() {
        return;
    }
    let key = product_id.to_ascii_uppercase();
    let going = ui.saves.borrow().going.get(&key).and_then(going_text);
    if let Some((text, offer)) = going {
        for (name, place) in places() {
            show(ui, product_id, &name, &place, &text, offer);
        }
        return;
    }
    if mode_for(ui, product_id).is_none_or(|mode| mode == Mode::Off) {
        for (_, place) in places() {
            place.set_visible(false);
        }
        return;
    }
    let mut command = command(ui, &["--json", "saves", "status", product_id]);
    let (ui, product_id) = (ui.clone(), product_id.to_string());
    glib::spawn_future_local(async move {
        let output = gio::spawn_blocking(move || {
            command.stderr(std::process::Stdio::null());
            deadline::output(&mut command, deadline::CLIENT_QUESTION)
        });
        let Ok(Ok(output)) = output.await else {
            return;
        };
        let status = serde_json::from_slice(&output.stdout).ok();
        let said = status.as_ref().and_then(status_text);
        // A sync may have begun meanwhile, and says more.
        let key = product_id.to_ascii_uppercase();
        let is_going = |state: &State| state.going.get(&key).and_then(going_text).is_some();
        if is_going(&ui.saves.borrow()) {
            return;
        }
        let state = ui.saves.borrow();
        let lines = state.lines.iter();
        let its = lines.filter(|line| line.product_id.eq_ignore_ascii_case(&product_id));
        let its = its.filter_map(|line| Some((line.name.clone(), line.place.upgrade()?)));
        let its: Vec<_> = its.collect();
        drop(state);
        for (name, place) in its {
            match &said {
                Some((text, offer)) => show(&ui, &product_id, &name, &place, text, *offer),
                None => place.set_visible(false),
            }
        }
    });
}

fn show(ui: &Ui, product_id: &str, name: &str, place: &gtk::Box, text: &str, offer: Option<Offer>) {
    // Only the text changes while bytes go by: a button keeps the focus.
    let old = place.first_child().and_downcast::<gtk::Label>();
    let button = place.last_child().and_downcast::<gtk::Button>();
    let had = button.and_then(|button| button.label());
    if let Some(label) = old.filter(|_| had.as_deref() == offer.map(Offer::label)) {
        label.set_label(text);
        place.set_visible(true);
        return;
    }
    while let Some(child) = place.first_child() {
        place.remove(&child);
    }
    let label = gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .wrap(true)
        // Else it asks for a narrow column.
        .natural_wrap_mode(gtk::NaturalWrapMode::None)
        .css_classes(["dim-label"])
        .build();
    place.append(&label);
    if let Some(offer) = offer {
        let button = gtk::Button::builder()
            .label(offer.label())
            .valign(gtk::Align::Center)
            .build();
        let (ui, id, name) = (ui.clone(), product_id.to_string(), name.to_string());
        button.connect_clicked(move |button| {
            button.set_sensitive(false);
            match offer {
                Offer::Upload | Offer::Choose => sync(&ui, &id, &name, None),
                Offer::PlayWithout => play_without(&ui, &id),
            }
        });
        place.append(&button);
    }
    place.set_visible(true);
}

fn command(ui: &Ui, args: &[&str]) -> std::process::Command {
    let mut command = std::process::Command::new(cli_binary());
    command.args(args).stdin(std::process::Stdio::null());
    match &ui.model.borrow().roles {
        Some(roles) => command.env(
            "FERESTRE_ACCOUNT_ROLES",
            serde_json::to_string(roles).unwrap_or_default(),
        ),
        None => command.env_remove("FERESTRE_ACCOUNT_ROLES"),
    };
    command
}

/// For the command line of a launch.
pub(super) fn arguments(answer: &(Answer, String)) -> Vec<String> {
    let (answer, token) = answer;
    let mut all = vec!["--saves".to_string(), answer.as_str().to_string()];
    if *answer != Answer::Skip {
        all.extend(["--saves-token".to_string(), token.clone()]);
    }
    all
}

/// A launch, or a sync from here, has said something.
pub(super) fn event(ui: &Ui, key: &str, name: &str, pgid: Option<u32>, event: Event) {
    let is_running = ui.running.borrow().get(key).map(|launch| launch.pgid);
    if pgid.is_some() && pgid != is_running {
        // Of a launch that is over.
        return;
    }
    let mut state = ui.saves.borrow_mut();
    let going = state
        .going
        .entry(key.to_string())
        .or_insert_with(|| Going::new(pgid));
    let was_before = going.is_before;
    let is_told = going.hear(&event);
    drop(state);
    let text = match event {
        Event::Local { why } if is_told && pgid.is_none() => Some(events::sync_text(why)),
        Event::Local { why } if is_told => Some(events::text(why)),
        Event::Waiting { why } if is_told => Some(events::waiting_text(why)),
        _ => None,
    };
    if let Some(text) = text {
        ui.toasts.add_toast(toast(format!("{name}: {text}")));
    }
    if matches!(event, Event::Uploading { done: 0, .. }) && !was_before && pgid.is_some() {
        ui.toasts
            .add_toast(toast(format!("Uploading the saves of {name}…")));
    }
    update_lines(ui, key);
}

/// Whether the game is over, and its launch only uploads saves.
pub(super) fn is_uploading(ui: &Ui, key: &str) -> bool {
    let state = ui.saves.borrow();
    state.going.get(key).is_some_and(Going::is_uploading)
}

/// The launch is over. `true` if it is to start again without syncing.
pub(super) fn launch_ended(ui: &Ui, key: &str) -> bool {
    let going = ui.saves.borrow_mut().going.remove(key);
    update_lines(ui, key);
    going.is_some_and(|going| going.skips)
}

/// Stop what waits for the cloud, and start the game without it.
fn play_without(ui: &Ui, product_id: &str) {
    let key = product_id.to_ascii_uppercase();
    let mut state = ui.saves.borrow_mut();
    // Else it has just started by itself.
    if let Some(going) = state.going.get_mut(&key).filter(|it| it.is_before) {
        if let Some(pgid) = going.pgid {
            going.skips = true;
            // Safety: the launch that this window started, which waits for the
            // cloud.
            unsafe { libc::kill(pgid as i32, libc::SIGTERM) };
        }
    }
}

/// The last question among the lines of a launch.
pub(super) fn question(lines: &[String]) -> Option<Asked> {
    lines
        .iter()
        .rev()
        .find_map(|line| match events::parse_relay(line)? {
            Event::Ask(asked) => Some(asked),
            _ => None,
        })
}

/// Sync a game that does not run.
fn sync(ui: &Ui, product_id: &str, name: &str, answer: Option<(Answer, String)>) {
    let mut command = command(ui, &["saves", "sync", product_id]);
    command.args(answer.iter().flat_map(arguments));
    command.env(launch_state::TAG, launch_state::tag());
    command
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped());
    let (sender, mut said) = futures_channel::mpsc::unbounded();
    let (ui, key, name) = (
        ui.clone(),
        product_id.to_ascii_uppercase(),
        name.to_string(),
    );
    std::thread::spawn(move || {
        use std::io::BufRead;
        let Ok(mut child) = command.spawn() else {
            return;
        };
        let stderr = child.stderr.take().map(std::io::BufReader::new);
        for line in stderr
            .into_iter()
            .flat_map(|it| it.lines())
            .map_while(Result::ok)
        {
            let _ = sender.unbounded_send(line);
        }
        let _ = child.wait();
    });
    glib::spawn_future_local(async move {
        use futures_util::StreamExt;
        let mut asked = None;
        while let Some(line) = said.next().await {
            if let Some(why) = line.strip_prefix("!! ") {
                suspend_ui::tell(&ui, why);
            }
            match events::parse_relay(&line) {
                Some(Event::Ask(it)) => asked = Some(it),
                Some(it) => event(&ui, &key, &name, None, it),
                None => {}
            }
        }
        launch_ended(&ui, &key);
        if let Some(asked) = asked {
            ask(&ui, &key, &name, asked, false);
        }
    });
}

/// A question as people see it: heading, text, and the answers after Cancel.
struct Shown {
    heading: String,
    /// Pango markup.
    body: String,
    answers: Vec<(&'static str, &'static str)>,
}

fn shown(asked: &Asked, name: &str, player: &str, is_launch: bool) -> Shown {
    let in_markup = glib::markup_escape_text(name);
    let mut answers = Vec::new();
    let (heading, body) = match asked.question {
        Question::Choose => {
            answers.extend([("use-pc", "Use This PC"), ("use-cloud", "Use Xbox Cloud")]);
            (
                "Which save do you want to use?".to_string(),
                format!(
                    "{in_markup} was saved on this PC and somewhere else. Ferestre keeps a copy \
                     of the one you do not use.\n\n<b>This PC</b>: {}\n<b>Xbox cloud</b>: {}",
                    side_text(asked.here),
                    side_text(asked.there)
                ),
            )
        }
        Question::Owner => {
            answers.extend([("off", "Don't Sync"), ("mine", "Use")]);
            (
                format!("Use the saves on this PC for {player}?"),
                "Ferestre cannot tell which account they belong to. They would be uploaded to \
                 this one."
                    .to_string(),
            )
        }
        Question::Elsewhere => {
            answers.push(("retry", "Try Again"));
            if is_launch {
                answers.push(("skip", "Play Without Syncing"));
            }
            (
                format!("{name} is open on another device"),
                "It has not finished syncing. Close the game there first.".to_string(),
            )
        }
        Question::NoLocal => {
            answers.push(("retry", "Try Again"));
            if is_launch {
                answers.push(("skip", "Play"));
            }
            (
                "Your save could not be downloaded".to_string(),
                format!(
                    "There is no save of {in_markup} on this PC. The game would start from the \
                     beginning."
                ),
            )
        }
        Question::Damaged => {
            if is_launch {
                answers.push(("skip", "Play Without Syncing"));
            }
            answers.push(("use-cloud", "Use Xbox Cloud"));
            let time = asked.there.and_then(|side| side.time);
            (
                "The save on this PC is damaged".to_string(),
                format!(
                    "Use the one from the Xbox cloud, saved {}? Ferestre keeps the damaged one.",
                    match time {
                        Some(_) => when(time),
                        None => "at an unknown time".into(),
                    }
                ),
            )
        }
    };
    Shown {
        heading,
        body,
        answers,
    }
}

/// Ask, and do what the answer is. `is_launch`: the game was about to start, and
/// does so with the answer. Cancel starts and changes nothing.
pub(super) fn ask(ui: &Ui, product_id: &str, name: &str, asked: Asked, is_launch: bool) {
    let player = ui.saves.borrow().player.as_ref().map(|it| it.label.clone());
    let player = player.unwrap_or_else(|| "this account".into());
    let shown = shown(&asked, name, &player, is_launch);
    let dialog = adw::AlertDialog::new(Some(&shown.heading), None);
    dialog.set_body_use_markup(true);
    dialog.set_body(&shown.body);
    dialog.add_response("cancel", "Cancel");
    for (id, label) in &shown.answers {
        dialog.add_response(id, label);
    }
    // No answer is the likelier one, so none stands out and Enter has none.
    dialog.set_default_response(None);
    dialog.set_close_response("cancel");
    let (ui, product_id, name) = (ui.clone(), product_id.to_string(), name.to_string());
    glib::spawn_future_local(async move {
        let answer = dialog.choose_future(&ui.window).await;
        let answer = match answer.as_str() {
            "cancel" => return,
            "retry" => None,
            "off" => {
                set_game(&ui, &product_id, false);
                None
            }
            id => Answer::parse(id).map(|answer| (answer, asked.token)),
        };
        if is_launch {
            start_title_with(&ui, &product_id, &name, answer);
        } else if mode_for(&ui, &product_id).is_some_and(|mode| mode != Mode::Off) {
            sync(&ui, &product_id, &name, answer);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asked(question: Question) -> Asked {
        Asked {
            question,
            token: "a".repeat(64),
            here: Some(Side {
                time: None,
                size: 12_000_000,
            }),
            there: None,
        }
    }

    #[test]
    fn a_question_says_both_sides_and_takes_no_name_for_markup() {
        let it = shown(&asked(Question::Choose), "<b>Game & Co", "Player", true);
        assert!(
            it.body.contains("&lt;b&gt;Game &amp; Co was saved"),
            "{}",
            it.body
        );
        assert!(it.body.contains("<b>This PC</b>: time not known, 12 MB"));
        assert!(it.body.contains("<b>Xbox cloud</b>: no save"));
        // A heading is no markup.
        let it = shown(&asked(Question::Owner), "Game", "A & B", true);
        assert_eq!(it.heading, "Use the saves on this PC for A & B?");
    }

    #[test]
    fn every_answer_is_one_that_the_launch_knows() {
        for question in [
            Question::Choose,
            Question::Owner,
            Question::Elsewhere,
            Question::NoLocal,
            Question::Damaged,
        ] {
            for is_launch in [false, true] {
                let answers = shown(&asked(question), "Game", "Player", is_launch).answers;
                assert!(!answers.is_empty());
                for (id, _) in answers {
                    let is_known = Answer::parse(id).is_some() || ["retry", "off"].contains(&id);
                    assert!(is_known, "{id}");
                    // Without a game to start there is nothing to skip.
                    assert!(is_launch || id != "skip");
                }
            }
        }
    }

    #[test]
    fn the_line_says_what_can_be_done() {
        let of = |status: serde_json::Value| status_text(&status);
        assert!(of(serde_json::json!({"mode":"off","why":null,"synced_at":5})).is_none());
        assert!(of(serde_json::json!({"mode":"sync","why":null,"synced_at":null})).is_none());
        let (text, offer) =
            of(serde_json::json!({"mode":"sync","why":"network","synced_at":5})).unwrap();
        assert!(text == "Not uploaded yet." && offer == Some(Offer::Upload));
        let (text, offer) =
            of(serde_json::json!({"mode":"sync","why":"question","synced_at":5})).unwrap();
        assert!(text.starts_with("Choose a save") && offer == Some(Offer::Choose));
        let (text, offer) =
            of(serde_json::json!({"mode":"sync","why":"quota","synced_at":5,"others_stay":true}))
                .unwrap();
        assert!(text.contains("full") && text.ends_with("stay on this PC.") && offer.is_none());
        let now = glib::DateTime::now_local().unwrap().to_unix() as u64;
        let (text, _) = of(serde_json::json!({"mode":"sync","why":null,"synced_at":now})).unwrap();
        assert!(text.starts_with("Saves synced today, "), "{text}");
    }

    /// A game that came back after a restart was synced before that, by another
    /// launch.
    #[test]
    fn the_first_thing_that_is_said_can_be_after_the_game() {
        let mut going = Going::new(Some(1));
        going.hear(&Event::Checking { is_after: true });
        assert!(going.is_uploading());
        let (text, offer) = going_text(&going).unwrap();
        assert_eq!(text, "Uploading saves…");
        assert!(offer.is_none(), "there is nothing to play without");

        let mut going = Going::new(Some(1));
        going.hear(&Event::Checking { is_after: false });
        assert!(!going.is_uploading());
        assert!(going_text(&going).unwrap().1 == Some(Offer::PlayWithout));
        going.hear(&Event::Synced { at: 1 });
        going.hear(&Event::Checking { is_after: true });
        assert!(going.is_uploading());
    }
}
