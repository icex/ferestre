//! The login's one bar: the launches it is for, what opens it, and the workers
//! behind its widgets.
//!
//! Each game has a social worker from its start to its end, as only that one
//! can tell a new achievement from an old one. Its sound has a worker only
//! while somebody looks at it. What they say comes to the main loop as
//! [`Control::News`] and is kept for its game ([`Workers::hear`]). The bar gets
//! that of the game it is about, and the unlocks of every game.
//!
//! Friends, chats and parties belong to a Player and not to a game, so they
//! have one worker, for the Player of the game that the bar is about. A game
//! that was started without one, as those are that the player added, has the
//! account that is the Player in Ferestre now, for these alone: see
//! [`Workers::look_at_accounts`].

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use ferestre_core::accounts;
use ferestre_core::bar::audio::{self, Audio, AudioCommand};
use ferestre_core::bar::hold::Hold;
use ferestre_core::bar::overlay::{Overlay, StopError, STOP_ANSWER};
use ferestre_core::bar::sign_out;
use ferestre_core::bar::social::people::{self, People, View};
use ferestre_core::bar::social::{self, Social, SocialCommand};
use ferestre_core::bar::trigger::{Button, Shortcut};
use ferestre_core::bar::Launch;
use ferestre_core::deadline::CLIENT_QUESTION;
use ferestre_core::paths::Paths;
use ferestre_core::presence;
use ferestre_core::settings;
use ferestre_trigger::{Dirs, Triggers};
use futures_channel::mpsc::UnboundedSender;
use serde_json::json;

use crate::bar::Bar;
use crate::chat::Handed;
use crate::games;
use crate::pads::Feed;
use crate::state::{
    AchievementsState, AudioState, AudioStatus, List, Nobody, Picture, Request, SocialStatus,
    Sources, Stop, Update,
};
use crate::{emit, Control};

/// Set while the bar runs on X11 for the sake of one game.
const FOR_FOCUS_VAR: &str = "FERESTRE_OVERLAY_FOR_FOCUS";
/// How long the end of this process waits for the clients of its games, which
/// end by themselves once it is gone, and for the next game's start.
const END_WITHIN: Duration = Duration::from_millis(1500);

/// In a test the test is the workers: it is told what they would be.
pub struct Told;

impl Sources for Told {
    fn launch(&self, _: &Launch) -> Update {
        Update::default()
    }

    fn request(&self, request: Request) {
        emit(json!({"event": "request", "request": request}));
    }
}

/// What a worker said, from its own thread.
pub enum News {
    Game(String, What),
    People(people::Update),
    /// The client's own account, or that it could not be asked.
    Default(u32, Result<Option<String>, ()>),
    Stays(games::Outcome),
}

/// The Player in Ferestre when nobody has chosen one: the client's own account.
#[derive(Default)]
struct OwnAccount {
    /// Nothing before the first answer.
    is: Option<Result<Option<String>, ()>>,
    /// Counts the questions. An answer to an earlier one is out of date.
    number: u32,
    asking: bool,
}

pub enum What {
    Social(social::Update),
    /// With the number of the worker, see [`Game::audio_number`].
    Audio(u32, audio::AudioState),
}

/// One launch with its workers, and the last that they said.
struct Game {
    launch: Launch,
    social: Option<Social>,
    audio: Option<Audio>,
    /// Counts the audio workers. One that was told to go may still say
    /// something.
    audio_number: u32,
    /// Its Player signs out, and nothing more is read for them until that has
    /// ended. See [`Workers::look_at_sign_out`].
    signed_out: bool,
    known: Update,
}

/// The workers of the login's bar.
pub struct Workers {
    pub overlay: Arc<Overlay>,
    pub dirs: Dirs,
    send: UnboundedSender<Control>,
    client: PathBuf,
    cache: PathBuf,
    people: RefCell<Option<People>>,
    /// Whom it is about, and while it is about nobody the reason.
    whose: RefCell<Option<String>>,
    nobody: Cell<Nobody>,
    /// The last that it said.
    view: RefCell<Option<Arc<View>>>,
    default: RefCell<OwnAccount>,
    games: RefCell<BTreeMap<String, Game>>,
    /// The game the bar is about.
    current: RefCell<Option<String>>,
    /// What somebody looks at.
    watched: RefCell<BTreeSet<List>>,
    /// The social workers of games that are over, as the client reads once more,
    /// and what plays the next one.
    ending: RefCell<Vec<JoinHandle<()>>>,
    triggers: RefCell<Option<Triggers>>,
    /// A game is making room for another one.
    changing: Arc<AtomicBool>,
}

/// Registers this process as the login's bar. Nothing if there is one.
/// `wayland_windows`: it can be shown over those too.
pub fn start(
    send: &UnboundedSender<Control>,
    wayland_windows: bool,
) -> Result<Option<Rc<Workers>>> {
    let paths = Paths::from_env()?;
    let runtime = paths
        .var("XDG_RUNTIME_DIR")
        .context("no runtime directory")?;
    let dirs = Dirs {
        runtime: runtime.into(),
        config: paths.config_dir().into(),
        state: paths.state_dir().into(),
    };
    let changed = send.clone();
    let overlay = Overlay::start(&dirs.runtime, wayland_windows, move || {
        let _ = changed.unbounded_send(Control::Launches);
    })?;
    Ok(overlay.map(|overlay| {
        Rc::new(Workers {
            overlay: Arc::new(overlay),
            dirs,
            send: send.clone(),
            // A client that is not there says so itself.
            client: paths.xodus_cli().unwrap_or_else(|| "xodus-cli".into()),
            cache: paths.cache_dir().into(),
            people: RefCell::default(),
            whose: RefCell::default(),
            nobody: Cell::default(),
            view: RefCell::default(),
            default: RefCell::default(),
            games: RefCell::default(),
            current: RefCell::default(),
            watched: RefCell::default(),
            ending: RefCell::default(),
            triggers: RefCell::default(),
            changing: Arc::default(),
        })
    }))
}

impl Workers {
    /// Listens for what opens the bar, once there is one to open. The thread
    /// that waits for the controller's button reads the pads for the bar too.
    pub fn listen(&self, feed: &Arc<Feed>, hold: &Hold) {
        let (send, writer) = (self.send.clone(), feed.writer());
        let ending = self.send.clone();
        let triggers = ferestre_trigger::start(
            &self.dirs,
            hold,
            move |toggle| {
                let source = toggle.source;
                let _ = send.unbounded_send(Control::Toggle { source });
            },
            move |why| {
                let _ = ending.unbounded_send(Control::EndChat(why));
            },
            move |pads| writer.add(pads),
        );
        triggers.set_game_running(!self.games.borrow().is_empty());
        self.triggers.replace(Some(triggers));
    }

    /// Gives every new game its worker, and ends those of the games that have
    /// gone.
    pub fn follow(&self) {
        let launches = self.overlay.launches();
        let is_there = |id: &String| launches.iter().any(|launch| launch.id == *id);
        let (mut games, gone): (BTreeMap<_, _>, BTreeMap<_, _>) = self
            .games
            .take()
            .into_iter()
            .partition(|(id, _)| is_there(id));
        self.ending.borrow_mut().retain(|end| !end.is_finished());
        for game in gone.into_values() {
            self.let_go(game.social);
        }
        for launch in &launches {
            if !games.contains_key(&launch.id) {
                games.insert(launch.id.clone(), self.begin(launch));
                self.look_at_old_client();
            }
        }
        if let Some(triggers) = &*self.triggers.borrow() {
            triggers.set_game_running(!games.is_empty());
        }
        self.current.borrow_mut().take_if(|id| !is_there(id));
        if self.current.borrow().is_none() {
            // The one that the bar will most likely open over.
            if let Some(game) = games.values().max_by_key(|game| game.launch.start_time) {
                self.show_people_of(game);
            }
        }
        self.games.replace(games);
        if self.watched.borrow().contains(&List::Games) {
            // One of them may have ended.
            self.read_games();
        }
    }

    fn read_games(&self) {
        let (running, send) = (self.overlay.launches(), self.send.clone());
        let current = self.current.borrow().clone();
        std::thread::spawn(move || {
            let front = running
                .iter()
                .find(|launch| Some(&launch.id) == current.as_ref());
            let update = Update {
                games: Some(games::read(&running)),
                aside: front.map(games::aside),
                ..Update::default()
            };
            tell(&send, update);
        });
    }

    /// One at a time: two would start two games.
    fn play_instead(&self, launch: &Launch, product: String, other: String, suspend: bool) {
        let launch = launch.clone();
        let (overlay, send) = (self.overlay.clone(), self.send.clone());
        let changing = self.changing.clone();
        let change = std::thread::spawn(move || {
            let changed = if changing.swap(true, Ordering::SeqCst) {
                Err(games::Stays::Busy)
            } else {
                let changed = games::change(&overlay, &launch, &product, suspend);
                changing.store(false, Ordering::SeqCst);
                changed
            };
            if let Err(stays) = changed {
                let _ = send.unbounded_send(Control::News(News::Stays(games::Outcome {
                    launch: launch.id,
                    game: launch.name,
                    other,
                    stays,
                })));
            }
        });
        // This process may be told to end with the game that closes.
        self.ending.borrow_mut().push(change);
    }

    /// Whether one game is to make room for another right now.
    pub fn is_changing(&self) -> bool {
        self.changing.load(Ordering::SeqCst)
    }

    /// Whom Friends is about while the bar is about this game.
    fn player_of(&self, game: &Game) -> Result<String, Nobody> {
        if let Some(player) = &game.launch.player {
            return if game.signed_out {
                Err(Nobody::SignedOut)
            } else {
                Ok(player.clone())
            };
        }
        let player = match accounts::load(&self.dirs.config) {
            Ok(Some(roles)) => Some(roles.player),
            Ok(None) => match &self.default.borrow().is {
                Some(Ok(player)) => player.clone(),
                Some(Err(())) => return Err(Nobody::Unreadable),
                None => return Err(Nobody::Loading),
            },
            Err(_) => return Err(Nobody::Unreadable),
        };
        match player {
            Some(player) if self.is_leaving(Some(&player)) => Err(Nobody::SignedOut),
            Some(player) => Ok(player),
            None => Err(Nobody::NotSignedIn),
        }
    }

    /// Asks the client for its own account, if that is the one that counts.
    fn ask_default(&self) {
        let mut default = self.default.borrow_mut();
        let has_roles = !matches!(accounts::load(&self.dirs.config), Ok(None));
        // While somebody signs out the answer can be the one who leaves.
        if has_roles || default.asking || sign_out::leaving(&self.dirs.runtime).is_some() {
            return;
        }
        default.asking = true;
        default.number += 1;
        let (number, client, send) = (default.number, self.client.clone(), self.send.clone());
        std::thread::spawn(move || {
            let answer = accounts::fetch_within(&client, CLIENT_QUESTION).map_err(drop);
            let is = answer.map(|all| presence::player(&all, None).map(|p| p.id.clone()));
            let _ = send.unbounded_send(Control::News(News::Default(number, is)));
        });
    }

    /// What was known of the client's own account no longer counts.
    fn forget_default(&self) {
        let mut default = self.default.borrow_mut();
        (default.is, default.asking) = (None, false);
        default.number += 1;
    }

    /// Once a second. The Player that is chosen in Ferestre can change while a
    /// game without one of its own runs, or sign out. The updates are for the
    /// bar.
    pub fn look_at_accounts(&self) -> Vec<Update> {
        let mut updates: Vec<_> = self.look_at_sign_out().into_iter().collect();
        let leaving = sign_out::leaving(&self.dirs.runtime);
        let is_out = |leaving: &sign_out::Leaving| {
            let whose = self.whose.borrow();
            whose.as_deref().is_some_and(|player| leaving.is(player))
        };
        if let Some(leaving) = leaving.filter(is_out) {
            updates.extend(self.signed_out(leaving.player()));
        }
        updates.extend(self.look_at_player());
        updates
    }

    fn look_at_player(&self) -> Option<Update> {
        let games = self.games.borrow();
        let current = self.current.borrow();
        let game = match &*current {
            Some(id) => games.get(id),
            None => games.values().max_by_key(|game| game.launch.start_time),
        }?;
        if game.launch.player.is_none() && self.default.borrow().is.is_none() {
            self.ask_default();
        }
        let (whose, nobody) = (self.whose.borrow().clone(), self.nobody.get());
        self.show_people_of(game);
        let is_other = *self.whose.borrow() != whose;
        let has_news = is_other || self.nobody.get() != nobody;
        (has_news && current.is_some()).then(|| Update {
            people_gone: is_other,
            nobody: Some(self.nobody.get()),
            ..Update::default()
        })
    }

    /// From here on Friends is this game's Player's. Their friends are read at
    /// once, so that they are there when somebody looks.
    fn show_people_of(&self, game: &Game) {
        let player = self.player_of(game);
        self.nobody
            .set(player.as_ref().err().copied().unwrap_or_default());
        let player = player.ok();
        let before = self.whose.replace(player.clone());
        let mut people = self.people.borrow_mut();
        if let Some(people) = &*people {
            if before != player {
                self.view.take();
                people.set_player(player);
            }
            return;
        }
        let config = people::Config {
            client: self.client.clone(),
            player,
            cache: self.cache.clone(),
            state: self.dirs.state.clone(),
            language: None,
            ahead: true,
        };
        let send = self.send.clone();
        // If it does not start, it is tried again in a second.
        *people = People::start(config, move |update| {
            let _ = send.unbounded_send(Control::News(News::People(update)));
        })
        .ok();
    }

    /// It may have been updated since the last game began. The achievements of a
    /// game have a worker of their own, which asks anyway.
    fn look_at_old_client(&self) {
        let is_old = |view: &Arc<View>| view.support == people::Support::TooOld;
        if self.view.borrow().as_ref().is_some_and(is_old) {
            if let Some(people) = &*self.people.borrow() {
                people.send(people::Command::Refresh);
            }
        }
    }

    /// Whether this Player signs out right now.
    fn is_leaving(&self, player: Option<&str>) -> bool {
        let leaving = || sign_out::leaving(&self.dirs.runtime);
        player.is_some_and(|player| leaving().is_some_and(|leaving| leaving.is(player)))
    }

    fn begin(&self, launch: &Launch) -> Game {
        if self.is_leaving(launch.player.as_deref()) {
            return Game {
                launch: launch.clone(),
                social: None,
                audio: None,
                audio_number: 0,
                signed_out: true,
                known: Update {
                    achievements: Some(AchievementsState {
                        status: SocialStatus::SignInNeeded,
                        message: Some(social::Failure::SignedOut.message().into()),
                        ..AchievementsState::default()
                    }),
                    ..Update::default()
                },
            };
        }
        let config = social::Config {
            client: self.client.clone(),
            player: launch.player.clone(),
            title_id: launch.title_id.clone(),
            cache: self.cache.clone(),
            language: None,
        };
        let (id, send) = (launch.id.clone(), self.send.clone());
        let social = Social::start(config, move |update| {
            let what = What::Social(update);
            let _ = send.unbounded_send(Control::News(News::Game(id.clone(), what)));
        });
        let mut known = Update::default();
        if let Err(error) = &social {
            known.achievements = Some(AchievementsState {
                status: SocialStatus::Failed,
                message: Some(format!("Its helper did not start: {error}.")),
                ..AchievementsState::default()
            });
        }
        Game {
            launch: launch.clone(),
            social: social.ok(),
            audio: None,
            audio_number: 0,
            signed_out: false,
            known,
        }
    }

    /// The window signs this Player out. Their games keep nothing more of them,
    /// and the bar shows nothing more. `None` is one the window cannot name:
    /// then no game keeps anything.
    pub fn signed_out(&self, player: Option<&str>) -> Option<Update> {
        for game in self.games.borrow_mut().values_mut() {
            let of = game.launch.player.as_deref();
            if of.is_none() || (player.is_some() && of != player) {
                continue;
            }
            game.signed_out = true;
            if let Some(social) = &game.social {
                social.send(SocialCommand::SignedOut);
            }
        }
        self.forget_default();
        if let Some(people) = &*self.people.borrow() {
            people.signed_out(player);
        }
        let mut whose = self.whose.borrow_mut();
        whose.take_if(|whose| player.is_none_or(|player| *whose == player))?;
        self.view.take();
        self.nobody.set(Nobody::SignedOut);
        Some(Update {
            people_gone: true,
            nobody: Some(Nobody::SignedOut),
            ..Update::default()
        })
    }

    /// The window holds a lock for as long as it signs somebody out. A game
    /// that began, or a bar that started, too late to be told sees it here.
    /// After it the client knows whether the account is still signed in, so the
    /// games of its Player begin again and ask. The update is for the bar.
    fn look_at_sign_out(&self) -> Option<Update> {
        let changed = |game: &Game| {
            let player = game.launch.player.as_deref();
            player.is_some() && self.is_leaving(player) != game.signed_out
        };
        let (now_out, over): (Vec<_>, Vec<_>) = (self.games.borrow().iter())
            .filter(|(_, game)| changed(game))
            .map(|(id, game)| (id.clone(), game.launch.player.clone(), game.signed_out))
            .partition(|(_, _, signed_out)| !signed_out);
        let mut update = None;
        for (_, player, _) in now_out {
            update = self.signed_out(player.as_deref()).or(update);
        }
        for (id, ..) in over {
            update = self.begin_again(&id).or(update);
        }
        update
    }

    fn begin_again(&self, id: &str) -> Option<Update> {
        let mut games = self.games.borrow_mut();
        let game = games.get_mut(id)?;
        let new = self.begin(&game.launch);
        self.let_go(std::mem::replace(&mut game.social, new.social));
        game.signed_out = new.signed_out;
        game.known = Update {
            audio: game.known.audio.take(),
            achievements: (new.known.achievements).or(Some(AchievementsState::default())),
            ..new.known
        };
        let current = self.current.borrow().clone();
        let is_current = current.as_deref() == Some(id);
        if is_current || (current.is_none() && self.whose.borrow().is_none()) {
            self.show_people_of(game);
        }
        if !is_current {
            return None;
        }
        for list in &*self.watched.borrow() {
            if *list != List::Audio {
                self.watch(game, *list, true);
            }
        }
        Some(Update {
            audio: None,
            nobody: Some(self.nobody.get()),
            ..game.known.clone()
        })
    }

    /// The client's last read can take seconds.
    fn let_go(&self, social: Option<Social>) {
        if let Some(social) = social {
            let end = std::thread::spawn(move || social.finish());
            self.ending.borrow_mut().push(end);
        }
    }

    /// Takes in what a worker said. The part of it that is for the bar now.
    pub fn hear(&self, news: News) -> Option<Update> {
        let (launch, what) = match news {
            News::Game(launch, what) => (launch, what),
            News::People(news) => return self.hear_people(news),
            News::Default(number, is) => {
                let mut default = self.default.borrow_mut();
                if number != default.number {
                    return None;
                }
                (default.is, default.asking) = (Some(is), false);
                drop(default);
                return self.look_at_player();
            }
            News::Stays(outcome) => return self.hear_stays(outcome),
        };
        let mut games = self.games.borrow_mut();
        let game = games.get_mut(&launch);
        let mut update = Update::default();
        match what {
            // No game's in particular.
            What::Social(social::Update::Picture { url, path }) => {
                update.picture = Some(Picture { url, path });
                return Some(update);
            }
            What::Social(social::Update::Unlocked(new)) => {
                update.unlocked = Some(new.achievement.into());
                update.unlocked_in = Some(launch);
                return game.map(|_| update);
            }
            What::Social(social::Update::Finished) => return None,
            What::Social(social::Update::Player(name)) => {
                let known = &mut game?.known;
                known.player_name = Some(name);
                update.player_name.clone_from(&known.player_name);
            }
            What::Social(social::Update::Achievements(state)) => {
                let known = &mut game?.known;
                known.achievements = Some(state.into());
                update.achievements.clone_from(&known.achievements);
            }
            What::Audio(number, state) => {
                let game = game.filter(|game| game.audio_number == number)?;
                game.known.audio = Some(state.into());
                update.audio.clone_from(&game.known.audio);
            }
        }
        (*self.current.borrow() == Some(launch)).then_some(update)
    }

    /// The player may have closed the bar to see what the game asks.
    fn hear_stays(&self, outcome: games::Outcome) -> Option<Update> {
        let is_current = self.current.borrow().as_ref() == Some(&outcome.launch);
        let update = Update {
            stays: Some(outcome.stays),
            ..Update::default()
        };
        if !(is_current && self.watched.borrow().contains(&List::Games)) {
            std::thread::spawn(move || outcome.notify());
        }
        is_current.then_some(update)
    }

    fn hear_people(&self, news: people::Update) -> Option<Update> {
        let news = self.people.borrow().as_ref()?.take(news)?;
        let mut update = Update::default();
        match news {
            people::News::View(view) => {
                self.view.replace(Some(view.clone()));
                // Before the bar opened it is not about anybody.
                self.current.borrow().as_ref()?;
                update.people = Some(view);
            }
            people::News::Notice(notice) => update.said = Some(notice),
            people::News::Picture { url, path } => {
                update.picture = Some(Picture { url, path });
            }
        }
        Some(update)
    }

    /// Whether somebody looks at one of a game's lists.
    fn watch(&self, game: &mut Game, list: List, on: bool) {
        match (list, &game.social) {
            (List::Audio, _) => self.watch_audio(game, on),
            (List::Achievements, Some(social)) => {
                social.send(SocialCommand::ShowAchievements(on));
            }
            // These are not a game's.
            (List::Achievements, None) | (List::Friends | List::Games, _) => {}
        }
    }

    fn watch_audio(&self, game: &mut Game, on: bool) {
        // The one there was ends here, and what it still says does not count.
        game.audio = None;
        game.audio_number += 1;
        if !on {
            return;
        }
        let Some(folder) = self.overlay.folder(&game.launch.id) else {
            return;
        };
        let (id, number) = (game.launch.id.clone(), game.audio_number);
        let send = self.send.clone();
        let started = Audio::start(&game.launch, &folder, move |state| {
            let what = What::Audio(number, state);
            let _ = send.unbounded_send(Control::News(News::Game(id.clone(), what)));
        });
        match started {
            Ok(audio) => game.audio = Some(audio),
            Err(error) => {
                let state = AudioState {
                    status: AudioStatus::Unavailable(format!("Its helper did not start: {error}.")),
                    volume: 1.0,
                    muted: false,
                };
                game.known.audio = Some(state.clone());
                self.tell(Update {
                    audio: Some(state),
                    ..Update::default()
                });
            }
        }
    }

    fn tell(&self, update: Update) {
        tell(&self.send, update);
    }

    fn picture(&self, url: String, px: u32) {
        let games = self.games.borrow();
        // They come from their host without an account, so any game's will do.
        let current = self.current.borrow();
        let own = current.as_ref().and_then(|id| games.get(id));
        let all = own.into_iter().chain(games.values());
        match all.filter_map(|game| game.social.as_ref()).next() {
            Some(social) => social.send(SocialCommand::Picture { url, px }),
            None => self.tell(Update {
                picture: Some(Picture { url, path: None }),
                ..Update::default()
            }),
        }
    }

    fn stop(&self) {
        let Some(id) = self.current.borrow().clone() else {
            return;
        };
        let (overlay, send) = (self.overlay.clone(), self.send.clone());
        // It waits for the game's answer.
        std::thread::spawn(move || {
            let stop = match overlay.request_stop(&id, STOP_ANSWER) {
                Ok(result) => result.into(),
                Err(StopError::Ended) => Stop::Ended,
                Err(StopError::Busy) => Stop::Busy,
                Err(StopError::NoAnswer) => Stop::NoAnswer,
            };
            tell(
                &send,
                Update {
                    stop: Some(stop),
                    stop_of: Some(id),
                    ..Update::default()
                },
            );
        });
    }

    /// For the end of the process.
    fn end(&self) {
        self.current.take();
        for game in self.games.take().into_values() {
            self.let_go(game.social);
        }
        let ending = self.ending.take();
        let deadline = Instant::now() + END_WITHIN;
        while !ending.iter().all(JoinHandle::is_finished) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

fn tell(send: &UnboundedSender<Control>, update: Update) {
    let _ = send.unbounded_send(Control::State(Box::new(update)));
}

impl Sources for Workers {
    fn launch(&self, launch: &Launch) -> Update {
        // It may have registered a moment ago.
        self.follow();
        let before = self.current.replace(Some(launch.id.clone()));
        let mut games = self.games.borrow_mut();
        if let Some(game) = games.get(&launch.id) {
            if game.launch.player.is_none() {
                self.ask_default();
            }
            self.show_people_of(game);
        }
        if before.as_ref() != Some(&launch.id) {
            for (id, on) in [(before.as_ref(), false), (Some(&launch.id), true)] {
                if let Some(game) = id.and_then(|id| games.get_mut(id)) {
                    for list in &*self.watched.borrow() {
                        self.watch(game, *list, on);
                    }
                }
            }
        }
        games
            .get(&launch.id)
            .map(|game| Update {
                people: self.view.borrow().clone(),
                nobody: Some(self.nobody.get()),
                ..game.known.clone()
            })
            .unwrap_or_default()
    }

    fn request(&self, request: Request) {
        let mut games = self.games.borrow_mut();
        let id = self.current.borrow().clone();
        let game = id.and_then(|id| games.get_mut(&id));
        match request {
            Request::Watch(list, on) => {
                let is_lone = |game: &&mut Game| game.launch.player.is_none();
                if list == List::Friends && on && game.as_ref().is_some_and(is_lone) {
                    // Somebody may have signed in since the last time.
                    self.ask_default();
                }
                let mut watched = self.watched.borrow_mut();
                let changed = if on {
                    watched.insert(list)
                } else {
                    watched.remove(&list)
                };
                if list == List::Games && on && changed {
                    self.read_games();
                }
                if let Some(game) = game.filter(|_| changed) {
                    self.watch(game, list, on);
                }
            }
            Request::Refresh(List::Audio) => {
                if let Some(game) = game {
                    self.watch_audio(game, true);
                }
            }
            Request::Refresh(List::Games) => self.read_games(),
            // Whose they are was not known.
            Request::Refresh(List::Friends) => self.ask_default(),
            Request::Refresh(List::Achievements) => {
                if let Some(social) = game.and_then(|game| game.social.as_ref()) {
                    social.send(SocialCommand::RefreshAchievements);
                }
            }
            Request::SetVolume(volume) => {
                if let Some(audio) = game.and_then(|game| game.audio.as_ref()) {
                    audio.send(AudioCommand::SetVolume(volume));
                }
            }
            Request::SetMuted(on) => {
                if let Some(audio) = game.and_then(|game| game.audio.as_ref()) {
                    audio.send(AudioCommand::SetMuted(on));
                }
            }
            Request::Picture { url, px } => {
                drop(games);
                self.picture(url, px);
            }
            Request::People(command) => {
                if let Some(people) = &*self.people.borrow() {
                    people.send(command);
                }
            }
            Request::Press(item) => {
                if let Some(people) = &*self.people.borrow() {
                    people.press(&item);
                }
            }
            Request::Stop => self.stop(),
            Request::Suspend => {
                if let Some(id) = &*self.current.borrow() {
                    self.overlay.request_suspend(id);
                }
            }
            Request::PlayInstead {
                product_id,
                name,
                suspend,
            } => {
                if let Some(game) = game {
                    self.play_instead(&game.launch, product_id, name, suspend);
                }
            }
        }
    }
}

/// Where the widgets' places are kept.
pub fn layout_file() -> Option<PathBuf> {
    let paths = Paths::from_env().ok()?;
    Some(paths.state_dir().join("bar.json"))
}

/// What else closes the open bar, from Ferestre's settings: two of its own
/// buttons together, and on X11 the shortcut, which nobody else hears while the
/// bar has the keyboard.
pub fn closers(config: &Path) -> (u16, Option<Shortcut>) {
    let button = settings::in_game_bar_button(config).unwrap_or_default();
    let pair = Some(button)
        .filter(|button| *button == Button::ViewMenu)
        .and_then(Button::mask);
    let keys = ferestre_trigger::chooses_keys()
        .then(|| settings::in_game_bar_shortcut(config).ok())
        .flatten();
    (pair.unwrap_or(0), keys)
}

/// Lets go of everything, for the end of this process or a new start.
pub fn end(bar: &Rc<Bar>, workers: Option<&Rc<Workers>>) {
    if let Some(workers) = workers {
        workers.triggers.take();
    }
    bar.shut_down();
    if let Some(workers) = workers {
        workers.end();
    }
}

/// Starts this program again with another display method. The launches find
/// the new one by themselves, as after a crash. A chat with a call goes on.
pub fn restart(bar: &Rc<Bar>, workers: &Rc<Workers>, backend: Option<&str>) {
    use std::os::unix::process::CommandExt;
    // That would forget which game comes next.
    if workers.is_changing() {
        return;
    }
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    emit(json!({"event": "restarting", "backend": backend.unwrap_or("auto")}));
    let chat = bar.hand_over_chat();
    end(bar, Some(workers));
    let mut command = std::process::Command::new(exe);
    Handed::give(chat.as_ref(), &mut command);
    match backend {
        Some(backend) => command.args(["--backend", backend]).env(FOR_FOCUS_VAR, "1"),
        None => command.env_remove(FOR_FOCUS_VAR),
    };
    let error = command.exec();
    emit(json!({"event": "unavailable", "reason": format!("starting again: {error}")}));
    std::process::exit(1);
}

/// Whether this process was started again on X11 for a game.
pub fn is_for_focus() -> bool {
    std::env::var_os(FOR_FOCUS_VAR).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn view_and_menu_together_are_the_only_pair_of_the_bars_own() {
        let dir = std::env::temp_dir().join(format!("overlay-closers-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for button in Button::ALL {
            settings::set_in_game_bar_button(&dir, button).unwrap();
            let pair = if button == Button::ViewMenu {
                button.mask().unwrap()
            } else {
                0
            };
            assert_eq!(closers(&dir).0, pair, "{button:?}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
