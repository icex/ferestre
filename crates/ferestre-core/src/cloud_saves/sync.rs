//! Syncing one game's saves, before it starts and after it has ended.

use anyhow::{ensure, Context, Result};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::backup::{self, Backups, Content, NoRoom, Note, Why};
use super::client::{Changed, Cloud, Failure, Listed, Listing, Named, Outcome, Plan, Pushed, Put};
use super::decide::{decide, Agreed, Decision, Facts, Here, There};
use super::events::{self, Asked, Event, Question, Side};
use super::identity::{self, Saves};
use super::state::{self, Base, Container, Folder, Known, Mode, Pending, State, Work};
use super::step;
use super::wgs::{self, Local, Placing, Whole};

/// After the service has refused, it is not asked again for this long.
const REFUSED_FOR: u64 = 24 * 60 * 60;
/// 100 ns steps from 1601 to 1970.
const TICKS_TO_1970: u64 = 116_444_736_000_000_000;
/// 2015: there was no such save before.
const EARLIEST: u64 = 1_420_070_400;

/// One game of one Player, in one prefix.
#[derive(Clone, Debug)]
pub struct Site {
    pub product: String,
    pub game_version: Option<String>,
    /// The Player's save namespace.
    pub player: String,
    pub prefix: PathBuf,
    /// Whose turn it is in this prefix, see [`state::turn`].
    pub turn: String,
    pub family: String,
    pub aumid: String,
    pub saves: Saves,
    /// The one that the game is started with, if any.
    pub xuid: Option<u64>,
    pub mode: Mode,
    /// Where the base is kept, and what is under way.
    pub dir: PathBuf,
    pub backups: Backups,
    /// Seconds since 1970.
    pub now: u64,
}

/// What the player chose.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    UsePc,
    UseCloud,
    /// The saves that were here before are this Player's.
    Mine,
    /// Play once without syncing.
    Skip,
}

impl Answer {
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "use-pc" => Some(Self::UsePc),
            "use-cloud" => Some(Self::UseCloud),
            "mine" => Some(Self::Mine),
            "skip" => Some(Self::Skip),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::UsePc => "use-pc",
            Self::UseCloud => "use-cloud",
            Self::Mine => "mine",
            Self::Skip => "skip",
        }
    }
}

/// How a sync was asked for.
#[derive(Clone, Debug, Default)]
pub struct How {
    /// With the token of the question.
    pub answer: Option<(Answer, String)>,
    /// The player asked for this sync, so the service is asked again even if it
    /// has refused today.
    pub by_hand: bool,
}

/// What is known of a game that is about to start, for after its end.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Session {
    /// There was no folder with saves: one that is there later was made by
    /// this Player.
    was_absent: bool,
    skipped: bool,
    /// Both sides had the same when the game started.
    was_compared: bool,
}

impl Session {
    pub fn was_compared(&self) -> bool {
        self.was_compared
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Before {
    Play(Session),
    Ask(Asked),
    /// The player pressed Stop.
    Stopped,
}

/// Which side of a game a sync is on.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Before,
    After,
    /// After a game that has left its saves as they were.
    Unchanged,
}

/// How a sync ended.
enum End {
    Said(Event),
    Stopped,
}

type Tell<'a> = &'a mut dyn FnMut(Event);

fn local(code: &str) -> End {
    End::Said(Event::Local {
        why: events::why(code),
    })
}

fn waiting(code: &str) -> End {
    End::Said(Event::Waiting {
        why: events::why(code),
    })
}

fn named(listed: &[Listed]) -> Vec<Named> {
    let mut named: Vec<Named> = listed
        .iter()
        .map(|it| Named {
            name: it.name.clone(),
            etag: it.etag.clone(),
        })
        .collect();
    named.sort();
    named
}

fn named_of(state: &State) -> Vec<Named> {
    let mut named: Vec<Named> = state
        .containers
        .iter()
        .map(|it| Named {
            name: it.name.clone(),
            etag: it.etag.clone(),
        })
        .collect();
    named.sort();
    named
}

/// A time of a save, if a clock can have shown it.
fn seconds(time: u64, now: u64) -> Option<u64> {
    let time = time.checked_sub(TICKS_TO_1970)? / 10_000_000;
    // A day for the time zones of others.
    (EARLIEST..=now.saturating_add(86_400))
        .contains(&time)
        .then_some(time)
}

fn ticks(now: u64) -> u64 {
    now.saturating_mul(10_000_000).saturating_add(TICKS_TO_1970)
}

/// Bound to both sides as they are: if one changes, an answer is void.
fn token(here: &Local, listed: &[Listed]) -> String {
    let here = match here {
        Local::Absent => State::default().digest(),
        Local::Whole(whole) => whole.state.digest(),
        Local::Damaged { index_hash } | Local::Unsure { index_hash } => {
            format!("damaged:{index_hash}")
        }
        Local::UnknownVersion => "unknown".into(),
    };
    let mut hasher = Sha256::new();
    hasher.update(here);
    for it in named(listed) {
        for text in [it.name, it.etag] {
            hasher.update([0]);
            hasher.update(text);
        }
    }
    format!("{:x}", hasher.finalize())
}

/// Saves that are gone here: all of them, or more than half of at least four.
fn most_are_gone(agreed: &State, here: &State) -> bool {
    let all = agreed.containers.len();
    let gone = agreed
        .containers
        .iter()
        .filter(|it| here.get(&it.name).is_none());
    let gone = gone.count();
    gone > 0 && (gone == all || all >= 4 && gone * 2 > all)
}

/// The two sides, as far as a sync has got to know them.
struct Sides {
    base: Base,
    here: Local,
    listing: Listing,
    /// All of the cloud's saves, once they were downloaded.
    there: Option<Content>,
}

impl Sides {
    /// The state here; none if there is no folder.
    fn state(&self) -> State {
        self.here
            .whole()
            .map(|it| it.state.clone())
            .unwrap_or_default()
    }

    fn is_cloud_empty(&self) -> bool {
        self.listing.containers.is_empty()
    }
}

/// Why a step of a sync did not work.
enum Trouble {
    Cloud(Failure),
    Here(anyhow::Error),
}

impl From<Failure> for Trouble {
    fn from(failure: Failure) -> Self {
        Self::Cloud(failure)
    }
}

impl From<anyhow::Error> for Trouble {
    fn from(error: anyhow::Error) -> Self {
        Self::Here(error)
    }
}

type Step<T> = Result<T, Trouble>;

impl Site {
    /// `state_dir` is the one that all accounts share: another Store account
    /// must not lose the base.
    pub fn dirs(
        state_dir: &Path,
        product: &str,
        player: &str,
        saves: &Saves,
    ) -> (PathBuf, Backups) {
        let dir = state_dir
            .join("cloud-saves")
            .join(player)
            .join(saves.scid.plain());
        let backups = state_dir.join("save-backups").join(product);
        (dir, Backups::new(backups.join("cloud").join(player)))
    }

    /// The name of the game's folder.
    fn leaf(&self) -> Option<String> {
        self.saves.leaf(self.xuid)
    }

    fn read(&self) -> Result<Local> {
        match self.leaf() {
            Some(leaf) => wgs::read(&self.saves.root.join(leaf)),
            None => Ok(Local::Absent),
        }
    }

    fn folder(&self, here: &Local) -> Folder {
        let index_id = here.whole().map(|whole| whole.index.id.clone());
        Folder {
            prefix: self.prefix.clone(),
            turn: self.turn.clone(),
            leaf: index_id.is_some().then(|| self.leaf()).flatten(),
            index_id,
        }
    }

    fn lock(&self) -> Result<Option<std::fs::File>> {
        wgs::make_dir(&self.dir)?;
        // A program that is just being started has our files for a moment.
        let patience = Instant::now() + Duration::from_millis(500);
        loop {
            let lock = crate::running::try_lock(&self.dir.join("lock"))?;
            if lock.is_some() || Instant::now() > patience {
                return Ok(lock);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// The base. None if it is of a newer Ferestre.
    fn base(&self) -> Result<Option<Base>> {
        let scid = self.saves.scid.plain();
        let new = || Base::new(&self.player, &self.product, &scid, &self.family);
        Ok(match state::load(&self.dir)? {
            Known::Newer => None,
            Known::Base(base) if base.player == self.player && base.scid == scid => Some(*base),
            _ => Some(new()),
        })
    }

    fn work(&self) -> PathBuf {
        self.dir.join("work")
    }

    fn note(&self, why: Why) -> Note<'_> {
        Note {
            why,
            now: self.now,
            game_version: self.game_version.as_deref(),
        }
    }

    /// Before the game starts. What goes wrong is said, and does not keep it
    /// from starting. With `can_ask` a question ends the launch.
    pub fn before(&self, cloud: &dyn Cloud, how: &How, can_ask: bool, tell: Tell) -> Before {
        let mut session = Session::default();
        let end = self.try_before(cloud, how, &mut session, tell);
        let event = match end {
            Ok(End::Stopped) => return Before::Stopped,
            Ok(End::Said(Event::Ask(asked))) if can_ask => return Before::Ask(asked),
            Ok(End::Said(event)) => event,
            Err(error) => self.failed(error),
        };
        session.was_compared = matches!(event, Event::Synced { .. });
        tell(event);
        Before::Play(session)
    }

    fn failed(&self, error: anyhow::Error) -> Event {
        eprintln!("-- the saves were not synced: {error:#}");
        let why = match error.is::<NoRoom>() {
            true => "no-room",
            false => "local",
        };
        Event::Local { why }
    }

    fn try_before(
        &self,
        cloud: &dyn Cloud,
        how: &How,
        session: &mut Session,
        tell: Tell,
    ) -> Result<End> {
        let Some(_lock) = self.lock()? else {
            return Ok(local("in-use"));
        };
        let Some(mut base) = self.base()? else {
            return Ok(local("newer"));
        };
        self.recover(&mut base)?;
        let here = self.read()?;
        session.was_absent = matches!(here, Local::Absent);
        self.look_for_a_copy(&mut base, &here)?;
        if matches!(how.answer, Some((Answer::Skip, _))) {
            session.skipped = true;
            return Ok(local("skipped"));
        }
        self.settle(cloud, base, here, how, Phase::Before, tell)
    }

    /// Whether the saves here are ones that this PC had before, and not those that
    /// it had last: then no game has made them now, but somebody has put an old
    /// copy of the prefix back.
    fn look_for_a_copy(&self, base: &mut Base, here: &Local) -> Result<()> {
        let Some(whole) = here.whole() else {
            return Ok(());
        };
        let digest = whole.state.digest();
        if base.seen.last() == Some(&digest) {
            return Ok(());
        }
        let is_other = |it: &State| !it.is_empty() && it.digest() != digest;
        // An upload whose end is not known may be what is agreed on.
        let sent = match &base.work {
            Some(Work::Upload { target }) => Some(target),
            _ => None,
        };
        let agreed = self.agreed(base, here);
        let is_old = agreed.is_some()
            && agreed.into_iter().chain(sent).any(is_other)
            && (base.seen.contains(&digest) || self.was_of_another(&digest));
        base.put_back |= is_old;
        base.saw(digest);
        base.save(&self.dir)
    }

    /// Whether another Player's saves of this game were these.
    fn was_of_another(&self, digest: &String) -> bool {
        let scid = self.saves.scid.plain();
        let all = self.dir.parent().and_then(Path::parent);
        let players = all.and_then(|all| std::fs::read_dir(all).ok());
        let mut dirs = players
            .into_iter()
            .flatten()
            .flatten()
            .map(|it| it.path().join(&scid));
        dirs.any(|dir| match state::load(&dir) {
            Ok(Known::Base(base)) => base.player != self.player && base.seen.contains(digest),
            _ => false,
        })
    }

    /// After the game and its Wine have ended. `session` is None if this launch
    /// did not look before the start.
    pub fn after(&self, cloud: &dyn Cloud, session: Option<Session>, tell: Tell) {
        let end = self.try_after(cloud, session.unwrap_or_default(), tell);
        match end {
            Ok(End::Said(Event::Ask(asked))) => {
                let why = match asked.question {
                    Question::Elsewhere => "elsewhere",
                    _ => "question",
                };
                tell(Event::Waiting { why });
            }
            Ok(End::Said(event)) => tell(event),
            Ok(End::Stopped) => tell(Event::Waiting { why: "stopped" }),
            Err(error) => tell(self.failed(error)),
        }
    }

    fn try_after(&self, cloud: &dyn Cloud, session: Session, tell: Tell) -> Result<End> {
        let Some(_lock) = self.lock()? else {
            return Ok(waiting("in-use"));
        };
        let Some(mut base) = self.base()? else {
            return Ok(local("newer"));
        };
        self.recover(&mut base)?;
        let here = self.read()?;
        let Some(whole) = here.whole() else {
            return Ok(match here {
                Local::Absent => local("skipped"),
                _ => {
                    self.pend(&mut base, "damaged")?;
                    local("damaged")
                }
            });
        };
        if session.was_absent && !whole.state.is_empty() {
            // Whatever the base said, it was not of this folder. Nor was an
            // upload that is still written down.
            let is_first = self.agreed(&base, &here).is_none_or(State::is_empty);
            if is_first {
                base.made_here = true;
                base.folder = Some(self.folder(&here));
                base.agreed = base.agreed.filter(State::is_empty);
                base.work = None;
                base.put_back = false;
            }
        }
        let digest = whole.state.digest();
        let agreed = self.agreed(&base, &here);
        let is_unchanged = agreed.is_some_and(|it| it.digest() == digest) && base.work.is_none();
        base.saw(digest);
        if is_unchanged {
            if session.was_compared {
                let at = base.synced_at.unwrap_or(self.now);
                return Ok(End::Said(Event::Synced { at }));
            }
            if session.skipped {
                return Ok(local("skipped"));
            }
            let how = How::default();
            return self.settle(cloud, base, here, &how, Phase::Unchanged, tell);
        }
        // From here on a crash costs nothing: the next start sees it.
        self.pend(&mut base, "waiting")?;
        if session.skipped {
            return Ok(waiting("waiting"));
        }
        if self.mode != Mode::Sync {
            self.pend(&mut base, "download-only")?;
            return Ok(local("download-only"));
        }
        let how = How::default();
        self.settle(cloud, base, here, &how, Phase::After, tell)
    }

    /// Write down that this PC may have something new, when there is no saying.
    pub fn is_waiting(&self, why: &str) {
        let note = || -> Result<()> {
            if let (Some(_lock), Some(mut base)) = (self.lock()?, self.base()?) {
                self.pend(&mut base, why)?;
            }
            Ok(())
        };
        if let Err(error) = note() {
            eprintln!("-- it was not written down that saves wait: {error:#}");
        }
    }

    fn pend(&self, base: &mut Base, why: &str) -> Result<()> {
        let since = base.pending.as_ref().map_or(self.now, |it| it.since);
        let why = events::why(why).to_string();
        base.pending = Some(Pending { since, why });
        base.save(&self.dir)
    }

    /// The agreed state, if it was made with this folder.
    fn agreed<'a>(&self, base: &'a Base, here: &Local) -> Option<&'a State> {
        let agreed = base.agreed.as_ref()?;
        let folder = base.folder.as_ref()?;
        // Without a folder there is nothing to compare with but the prefix; and
        // then only a state without saves counts, see `decide`.
        (*folder == self.folder(here)).then_some(agreed)
    }

    /// Put right what a crash has left in the folder. Needs no network.
    fn recover(&self, base: &mut Base) -> Result<()> {
        let (leaf, from, to) = match &base.work {
            Some(Work::Download {
                leaf,
                from_index,
                to_index,
                ..
            })
            | Some(Work::Restore {
                leaf,
                from_index,
                to_index,
            }) => (leaf.clone(), from_index.clone(), to_index.clone()),
            _ => return Ok(()),
        };
        // Only ever the name of a folder below the package's.
        if identity::leaf_xuid(&leaf).is_none() {
            base.work = None;
            return base.save(&self.dir);
        }
        let folder = self.saves.root.join(&leaf);
        let present = wgs::index_hash(&folder)?;
        if present == from {
            wgs::sweep(&folder, from.is_empty())?;
            if from.is_empty() {
                // Made for the download, and empty again. Else it stays.
                let _ = std::fs::remove_dir(&folder);
            }
            base.work = None;
        } else if present == to {
            self.placed(base, &folder)?;
        } else {
            // A game has saved in between: what was agreed on is not certain.
            base.work = None;
            base.agreed = None;
            base.made_here = false;
        }
        base.save(&self.dir)
    }

    /// The new index is there: see that all is right, and write it down.
    fn placed(&self, base: &mut Base, folder: &Path) -> Result<()> {
        let here = wgs::read(folder)?;
        match base.work.take() {
            Some(Work::Download { target, .. }) => {
                let whole = here
                    .whole()
                    .context("the downloaded saves cannot be read")?;
                let is_right = whole.state.digest() == target.digest();
                ensure!(is_right, "the downloaded saves are not right");
                base.saw(target.digest());
                base.agreed = Some(target);
                base.folder = Some(self.folder(&here));
                self.is_synced(base);
            }
            // A change that is made here, as a game would make it.
            _ => {
                if let Some(whole) = here.whole() {
                    base.saw(whole.state.digest());
                }
                base.put_back = false;
                self.pend(base, "waiting")?;
            }
        }
        base.save(&self.dir)?;
        wgs::sweep(folder, false)
    }

    fn is_synced(&self, base: &mut Base) {
        base.synced_at = Some(self.now);
        base.pending = None;
        base.refused_at = None;
        base.made_here = false;
        base.put_back = false;
        base.work = None;
    }

    /// Ask the cloud, decide, and do it.
    fn settle(
        &self,
        cloud: &dyn Cloud,
        mut base: Base,
        here: Local,
        how: &How,
        phase: Phase,
        tell: Tell,
    ) -> Result<End> {
        let is_refused = base
            .refused_at
            .is_some_and(|at| self.now.checked_sub(at).is_some_and(|it| it < REFUSED_FOR));
        if is_refused && !how.by_hand {
            self.pend(&mut base, "forbidden")?;
            return Ok(local("forbidden"));
        }
        tell(Event::Checking {
            is_after: phase != Phase::Before,
        });
        let nothing_here = matches!(here, Local::Absent);
        // An upload takes the lock itself.
        let listing = match cloud.list(phase == Phase::Before) {
            Ok(listing) => listing,
            Err(failure) => {
                let asked = Asked {
                    question: match failure.code == "locked" {
                        true => Question::Elsewhere,
                        false => Question::NoLocal,
                    },
                    token: token(&here, &[]),
                    here: None,
                    there: None,
                };
                let is_question = failure.code == "locked"
                    || nothing_here && !is_final(&failure.code) && failure.code != "cancelled";
                return match is_question {
                    true => Ok(End::Said(Event::Ask(asked))),
                    false => self.trouble(&mut base, Trouble::Cloud(failure), phase),
                };
            }
        };
        if let Err(why) = self.check_owner(&base, &listing) {
            self.pend(&mut base, why)?;
            return Ok(local(why));
        }
        base.owner = Some(listing.owner.clone());
        let mut sides = Sides {
            base,
            here,
            listing,
            there: None,
        };
        let done = self.act(cloud, &mut sides, how, phase, tell);
        let is_cut = matches!(&done, Err(Trouble::Cloud(failure)) if is_passing(&failure.code));
        // What was downloaded so far serves the next try.
        let _ = std::fs::remove_dir_all(match is_cut {
            true => self.work().join("push"),
            false => self.work(),
        });
        match done {
            Ok(end) => Ok(end),
            Err(trouble) => self.trouble(&mut sides.base, trouble, phase),
        }
    }

    /// Whether these are one person's saves.
    fn check_owner(&self, base: &Base, listing: &Listing) -> Result<(), &'static str> {
        let xuid = identity::parse_xuid(&listing.owner);
        // Also of an empty folder: a download would go into it.
        let is_of_other = self
            .leaf()
            .and_then(|leaf| identity::leaf_xuid(&leaf))
            .is_some_and(|its| its != 0 && its != xuid);
        let was_other = base.owner.as_ref().is_some_and(|it| *it != listing.owner);
        match is_of_other || was_other {
            true => Err("other-owner"),
            false => Ok(()),
        }
    }

    fn trouble(&self, base: &mut Base, trouble: Trouble, phase: Phase) -> Result<End> {
        let failure = match trouble {
            Trouble::Here(error) => return Err(error),
            Trouble::Cloud(failure) => failure,
        };
        if failure.code == "forbidden" {
            base.refused_at = Some(self.now);
        }
        let code = match failure.code.as_str() {
            "cancelled" => "stopped",
            "changed" if phase == Phase::After => "question",
            "locked" | "lock-lost" => "elsewhere",
            code => code,
        };
        if phase == Phase::Unchanged && (is_passing(code) || events::why(code) == "other") {
            // Nothing waits here.
            return Ok(local("not-compared"));
        }
        // Another device would take that mixture for a save.
        let is_partly = matches!(base.work, Some(Work::Upload { .. })) && is_passing(code);
        let left = if is_partly { "partly" } else { code };
        if phase == Phase::After || base.pending.is_some() || base.refused_at.is_some() {
            self.pend(base, left)?;
        }
        Ok(match phase {
            Phase::Before if failure.code == "cancelled" => End::Stopped,
            Phase::Before | Phase::Unchanged => local(code),
            Phase::After => waiting(left),
        })
    }

    fn facts(&self, sides: &Sides) -> Facts {
        let agreed = self.agreed(&sides.base, &sides.here);
        let there = match sides.is_cloud_empty() {
            // Also if it had saves and now says that there never were any. It
            // may be wrong, and then the player can say so.
            true => There::Empty,
            false => There::Saves {
                as_agreed: agreed
                    .is_some_and(|it| named_of(it) == named(&sides.listing.containers)),
                digest: sides.there.as_ref().map(|it| it.state.digest()),
            },
        };
        let here = match &sides.here {
            Local::Absent => Here::Absent,
            Local::Whole(whole) => Here::Whole {
                digest: whole.state.digest(),
                is_empty: whole.state.is_empty(),
            },
            Local::Damaged { .. } | Local::Unsure { .. } => Here::Unreadable,
            Local::UnknownVersion => Here::UnknownVersion,
        };
        Facts {
            most_are_gone: agreed.is_some_and(|it| most_are_gone(it, &sides.state())),
            agreed: agreed.map(|it| Agreed {
                digest: it.digest(),
                is_empty: it.is_empty(),
            }),
            made_here: sides.base.made_here
                && sides.base.folder.as_ref() == Some(&self.folder(&sides.here)),
            here,
            there,
            put_back: sides.base.put_back,
        }
    }

    fn act(
        &self,
        cloud: &dyn Cloud,
        sides: &mut Sides,
        how: &How,
        phase: Phase,
        tell: Tell,
    ) -> Step<End> {
        if let Some(Work::Upload { target }) = sides.base.work.clone() {
            self.look_what_became_of(cloud, sides, &target, tell)?;
        }
        loop {
            let question = match decide(&self.facts(sides)) {
                Decision::Compare => {
                    self.fetch_all(cloud, sides, tell)?;
                    continue;
                }
                Decision::Nothing | Decision::Agree => {
                    self.agree(sides)?;
                    return Ok(self.synced(sides, phase));
                }
                Decision::Play => return Err(Failure::new("not-found").into()),
                Decision::CannotRead => {
                    self.pend(&mut sides.base, "damaged")?;
                    return Ok(local("damaged"));
                }
                // The game has just ended: the next start does it.
                Decision::Download if phase != Phase::Before => {
                    self.pend(&mut sides.base, "next-start")?;
                    return Ok(waiting("next-start"));
                }
                Decision::Download => {
                    self.download(cloud, sides, tell)?;
                    return Ok(self.synced(sides, phase));
                }
                Decision::Upload => return self.upload_and_say(cloud, sides, phase, tell),
                Decision::AskNoLocal => Question::NoLocal,
                Decision::AskElsewhere => Question::Elsewhere,
                Decision::OfferCloud => Question::Damaged,
                Decision::Ask => Question::Choose,
                Decision::AskOwner if self.mode != Mode::Sync => return Ok(local("download-only")),
                Decision::AskOwner => Question::Owner,
            };
            let token = token(&sides.here, &sides.listing.containers);
            let answer = how.answer.as_ref().filter(|(_, its)| *its == token);
            return match (question, answer.map(|(answer, _)| *answer)) {
                (Question::Choose | Question::Damaged, Some(Answer::UseCloud)) => {
                    self.back_up_both(cloud, sides, tell)?;
                    self.download(cloud, sides, tell)?;
                    Ok(self.synced(sides, phase))
                }
                (Question::Choose, Some(Answer::UsePc)) => {
                    self.back_up_both(cloud, sides, tell)?;
                    // The cloud's state is what the upload is to replace.
                    let there = sides.there.as_ref().map(|it| it.state.clone());
                    sides.base.agreed = Some(there.unwrap_or_default());
                    sides.base.folder = Some(self.folder(&sides.here));
                    sides.base.put_back = false;
                    self.upload_and_say(cloud, sides, phase, tell)
                }
                (Question::Owner, Some(Answer::Mine)) => {
                    self.upload_and_say(cloud, sides, phase, tell)
                }
                _ => {
                    self.pend(&mut sides.base, "question")?;
                    Ok(End::Said(Event::Ask(self.asked(sides, question, token))))
                }
            };
        }
    }

    fn asked(&self, sides: &Sides, question: Question, token: String) -> Asked {
        let state = sides.state();
        let listed = &sides.listing.containers;
        let latest = listed.iter().filter_map(|it| it.time.parse().ok()).max();
        Asked {
            question,
            token,
            here: (!state.is_empty()).then(|| Side {
                time: seconds(state.time(), self.now),
                size: state.size(),
            }),
            there: (!listed.is_empty()).then(|| Side {
                time: seconds(latest.unwrap_or(0), self.now),
                size: listed.iter().fold(0, |sum, it| it.size.saturating_add(sum)),
            }),
        }
    }

    fn synced(&self, sides: &Sides, phase: Phase) -> End {
        if phase == Phase::Before {
            self.back_up_agreed(sides);
        }
        let at = sides.base.synced_at.unwrap_or(self.now);
        End::Said(Event::Synced { at })
    }

    /// Both sides have the same.
    fn agree(&self, sides: &mut Sides) -> Result<()> {
        let agreed = self.agreed(&sides.base, &sides.here).cloned();
        let there = sides.there.as_ref().map(|it| it.state.clone());
        sides.base.agreed = Some(match (there, sides.is_cloud_empty()) {
            (_, true) => State::default(),
            (Some(there), _) => there,
            // Nothing was downloaded because it is all as agreed.
            (None, _) => agreed.context("nothing was agreed on")?,
        });
        sides.base.folder = Some(self.folder(&sides.here));
        if let Some(whole) = sides.here.whole() {
            sides.base.saw(whole.state.digest());
        }
        self.is_synced(&mut sides.base);
        sides.base.save(&self.dir)
    }

    /// Keep what both sides have, so that an upload after the game replaces
    /// nothing that is not in a backup. Without one, the upload makes it.
    fn back_up_agreed(&self, sides: &Sides) {
        let digest = sides.base.agreed.as_ref().map(State::digest);
        let keep = || -> Result<()> {
            let here = self.read()?;
            let Some(whole) = here.whole().filter(|it| !it.state.is_empty()) else {
                return Ok(());
            };
            let its = whole.state.digest();
            if Some(&its) == digest.as_ref() && !self.backups.has(&its) {
                self.back_up_here(&here, Why::Played)?;
            }
            Ok(())
        };
        if let Err(error) = keep() {
            eprintln!("-- the saves were not backed up: {error:#}");
        }
        self.backups.tidy(digest.as_deref(), self.now);
    }

    fn back_up_here(&self, here: &Local, why: Why) -> Result<()> {
        if let (Some(leaf), false) = (self.leaf(), matches!(here, Local::Absent)) {
            let folder = self.saves.root.join(leaf);
            self.backups.of_folder(&folder, here, &self.note(why))?;
        }
        Ok(())
    }

    fn back_up_both(&self, cloud: &dyn Cloud, sides: &mut Sides, tell: Tell) -> Step<()> {
        self.fetch_all(cloud, sides, tell)?;
        self.back_up_here(&sides.here, Why::Choice)?;
        if let Some(there) = sides.there.as_ref().filter(|it| !it.state.is_empty()) {
            self.backups.of_cloud(there, &self.note(Why::Choice))?;
        }
        Ok(())
    }

    /// All that the cloud has, exactly as it was listed.
    fn fetch_all(&self, cloud: &dyn Cloud, sides: &mut Sides, tell: Tell) -> Step<()> {
        if sides.there.is_some() {
            return Ok(());
        }
        let there = match sides.is_cloud_empty() {
            true => Content {
                state: State::default(),
                files: Default::default(),
            },
            false => {
                let content = self.fetch(cloud, "all", None, &sides.listing.containers, tell)?;
                if named_of(&content.state) != named(&sides.listing.containers) {
                    return Err(Failure::new("changed").into());
                }
                content
            }
        };
        sides.there = Some(there);
        Ok(())
    }

    fn fetch(
        &self,
        cloud: &dyn Cloud,
        name: &str,
        want: Option<&[Named]>,
        listed: &[Listed],
        tell: Tell,
    ) -> Step<Content> {
        let size = listed
            .iter()
            .fold(0u64, |sum, it| sum.saturating_add(it.size));
        // It is downloaded, backed up and put in place.
        backup::check_room(&self.dir, size.saturating_mul(2))?;
        backup::check_room(&self.prefix, size)?;
        step("fetch");
        let into = self.work().join(name);
        wgs::make_dir(&into)?;
        tell(Event::Downloading {
            done: 0,
            total: size,
        });
        let mut progress = |done, total| tell(Event::Downloading { done, total });
        Ok(cloud.fetch(&into, want, &mut progress)?)
    }

    /// The cloud's saves come here.
    fn download(&self, cloud: &dyn Cloud, sides: &mut Sides, tell: Tell) -> Step<()> {
        let agreed = self
            .agreed(&sides.base, &sides.here)
            .cloned()
            .unwrap_or_default();
        let mut content = match &sides.there {
            Some(there) => there.clone(),
            None => {
                // What has its old etag is here already.
                let old = named_of(&agreed);
                let new: Vec<Listed> = sides
                    .listing
                    .containers
                    .iter()
                    .filter(|it| {
                        !named(std::slice::from_ref(it))
                            .iter()
                            .all(|it| old.contains(it))
                    })
                    .cloned()
                    .collect();
                let want = named(&new);
                let new = match want.is_empty() {
                    true => Content {
                        state: State::default(),
                        files: Default::default(),
                    },
                    false => self.fetch(cloud, "new", Some(&want), &new, tell)?,
                };
                if named_of(&new.state) != want {
                    return Err(Failure::new("changed").into());
                }
                let kept = agreed.containers.iter().filter(|it| {
                    let is_there =
                        |listed: &&Listed| listed.name == it.name && listed.etag == it.etag;
                    sides
                        .listing
                        .containers
                        .iter()
                        .any(|listed| is_there(&listed))
                });
                let mut containers = new.state.containers;
                containers.extend(kept.cloned());
                Content {
                    state: State::new(containers),
                    files: new.files,
                }
            }
        };
        if let Some(whole) = sides.here.whole() {
            for (hash, file) in &whole.files {
                content
                    .files
                    .entry(hash.clone())
                    .or_insert_with(|| file.clone());
            }
        }
        step("before the backup");
        let digest = sides.here.whole().map(|whole| whole.state.digest());
        if !digest.is_some_and(|digest| self.backups.renew(&digest)) {
            self.back_up_here(&sides.here, Why::Download)?;
        }
        let xuid = identity::parse_xuid(&sides.listing.owner);
        let leaf = self
            .leaf()
            .unwrap_or_else(|| identity::leaf_name(xuid, self.saves.scid));
        let old = self.place(&mut sides.base, sides.here.whole(), &leaf, &content, true)?;
        let folder = self.saves.root.join(&leaf);
        if let Err(error) = self.placed(&mut sides.base, &folder) {
            // All that the old index names is still there.
            wgs::replace_index(&folder, &old)?;
            return Err(error.into());
        }
        sides.here = self.read()?;
        Ok(())
    }

    /// Put saves in the folder `leaf`. Returns the bytes of the old index. The
    /// new one is in place then; `placed` is what follows.
    fn place(
        &self,
        base: &mut Base,
        present: Option<&Whole>,
        leaf: &str,
        content: &Content,
        is_download: bool,
    ) -> Result<Vec<u8>> {
        let folder = self.saves.root.join(leaf);
        backup::check_room(&self.saves.root, content.state.size())?;
        let placing = Placing::plan(
            &folder,
            present,
            &content.state,
            &self.aumid,
            ticks(self.now),
        )?;
        let (from_index, to_index) = (placing.from.clone(), placing.to.clone());
        let leaf = leaf.to_string();
        base.work = Some(match is_download {
            true => Work::Download {
                leaf,
                from_index,
                to_index,
                index_id: placing.id.clone(),
                target: content.state.clone(),
            },
            false => Work::Restore {
                leaf,
                from_index,
                to_index,
            },
        });
        base.save(&self.dir)?;
        let old = wgs::index_bytes(&folder)?;
        placing.write(&|hash| content.file(hash))?;
        placing.commit()?;
        Ok(old)
    }

    fn upload_and_say(
        &self,
        cloud: &dyn Cloud,
        sides: &mut Sides,
        phase: Phase,
        tell: Tell,
    ) -> Step<End> {
        if self.mode != Mode::Sync {
            self.pend(&mut sides.base, "download-only")?;
            return Ok(local("download-only"));
        }
        self.upload(cloud, sides, tell)?;
        Ok(self.synced(sides, phase))
    }

    /// The saves here go to the cloud, in the place of the agreed state.
    fn upload(&self, cloud: &dyn Cloud, sides: &mut Sides, tell: Tell) -> Step<()> {
        let whole = sides
            .here
            .whole()
            .context("there is nothing to upload")?
            .clone();
        if whole.state.check().is_err() {
            return Err(Failure::new("not-supported").into());
        }
        let agreed = self
            .agreed(&sides.base, &sides.here)
            .cloned()
            .unwrap_or_default();
        if !agreed.is_empty() && !self.backups.renew(&agreed.digest()) {
            self.fetch_all(cloud, sides, tell)?;
            let there = sides.there.as_ref().context("nothing was downloaded")?;
            if there.state.digest() != agreed.digest() {
                return Err(Failure::new("changed").into());
            }
            self.backups.of_cloud(there, &self.note(Why::Upload))?;
        }
        let plan = plan(&sides.listing.owner, &agreed, &whole.state);
        let blobs = self.work().join("push");
        // A copy that was cut short is not to be taken for a whole one.
        let _ = std::fs::remove_dir_all(&blobs);
        wgs::make_dir(&blobs)?;
        let mut size = 0;
        for blob in plan.put.iter().flat_map(|it| &it.blobs) {
            let to = blobs.join(&blob.sha256);
            if blob.atom.is_none() && !to.exists() {
                size += blob.size;
                backup::check_room(&blobs, blob.size)?;
                let from = whole.files.get(&blob.sha256);
                wgs::copy_new(from.context("a part of a save is missing")?, &to)?;
            }
        }
        sides.base.agreed = Some(agreed.clone());
        sides.base.folder = Some(self.folder(&sides.here));
        sides.base.made_here = false;
        sides.base.work = Some(Work::Upload {
            target: whole.state.clone(),
        });
        self.pend(&mut sides.base, "waiting")?;
        tell(Event::Uploading {
            done: 0,
            total: size,
        });
        let mut progress = |done, total| tell(Event::Uploading { done, total });
        step("push");
        // What is done is agreed on, also if the rest never is: a save that is
        // gone from the cloud after that was deleted by somebody else.
        let base = &mut sides.base;
        let mut changed = |changed: Changed| {
            let known = base.agreed.take().unwrap_or_default();
            base.agreed = Some(with(known, &whole.state, changed));
            if let Err(error) = base.save(&self.dir) {
                eprintln!("-- it was not written down what is uploaded: {error:#}");
            }
        };
        let pushed = match cloud.push(&plan, &blobs, &mut progress, &mut changed) {
            Ok(pushed) => pushed,
            Err(failure) => {
                if failure.outcome == Outcome::NotDone {
                    sides.base.work = None;
                }
                return Err(failure.into());
            }
        };
        step("pushed");
        let now = after_push(&agreed, &whole.state, &pushed);
        // The upload stays written down, and the next sync looks.
        sides.base.agreed = Some(now.ok_or_else(|| Failure::new("client"))?);
        sides.base.saw(whole.state.digest());
        self.is_synced(&mut sides.base);
        sides.base.save(&self.dir)?;
        Ok(())
    }

    /// An upload was begun and its end is not known. If the cloud has only what
    /// it had and what we sent, that is the new base, and the rest is still to
    /// be sent. Else somebody else has saved, which a question will settle.
    fn look_what_became_of(
        &self,
        cloud: &dyn Cloud,
        sides: &mut Sides,
        target: &State,
        tell: Tell,
    ) -> Step<()> {
        // Of another folder than the one that is here now, it says nothing about
        // what is here.
        let is_of_this = sides.base.folder.as_ref() == Some(&self.folder(&sides.here));
        let agreed = sides.base.agreed.clone().unwrap_or_default();
        if is_of_this && named_of(&agreed) != named(&sides.listing.containers) {
            self.fetch_all(cloud, sides, tell)?;
            let there = sides
                .there
                .as_ref()
                .map(|it| it.state.clone())
                .unwrap_or_default();
            let is_ours = |it: &Container| {
                let is_sent = target.get(&it.name).is_some_and(|ours| ours.same(it));
                let is_old = agreed.get(&it.name).is_some_and(|old| old.etag == it.etag);
                is_sent || is_old
            };
            // One that is gone was deleted by us only if we meant to.
            let was_deleted =
                |it: &Container| there.get(&it.name).is_some() || target.get(&it.name).is_none();
            if there.containers.iter().all(is_ours) && agreed.containers.iter().all(was_deleted) {
                sides.base.agreed = Some(there);
            }
        }
        sides.base.work = None;
        sides.base.save(&self.dir)?;
        Ok(())
    }

    /// Put a backup in the place of the saves here, as a change that is made on
    /// this PC. The next sync compares it like any other.
    pub fn restore(&self, number: u32) -> Result<()> {
        let _lock = self.lock()?.context("These saves are being synced")?;
        let newer = "A newer Ferestre has synced these saves. Update to go on.";
        let mut base = self.base()?.context(newer)?;
        self.recover(&mut base)?;
        let content = self.backups.open(number)?;
        let here = self.read()?;
        let owner = base.owner.as_deref().map(identity::parse_xuid);
        let its = self.leaf().and_then(|leaf| identity::leaf_xuid(&leaf));
        ensure!(
            its.is_none_or(|its| its == 0 || Some(its) == owner),
            events::text("other-owner")
        );
        let leaf = self
            .leaf()
            .or_else(|| Some(identity::leaf_name(owner?, self.saves.scid)));
        let leaf = leaf.context("Start the game once first: it has no saves on this PC yet")?;
        self.back_up_here(&here, Why::Restore)?;
        let old = self.place(&mut base, here.whole(), &leaf, &content, false)?;
        let folder = self.saves.root.join(leaf);
        let read = wgs::read(&folder)?;
        let digest = read.whole().map(|it| it.state.digest());
        if digest != Some(content.state.digest()) {
            wgs::replace_index(&folder, &old)?;
            anyhow::bail!("The backup could not be put back; the saves are as they were");
        }
        self.placed(&mut base, &folder)
    }

    /// What there is to say about these saves without asking anybody.
    pub fn status(&self) -> Status {
        let base = match state::load(&self.dir) {
            Ok(Known::Base(base)) if base.player == self.player => Some(*base),
            _ => None,
        };
        let pending = base.as_ref().and_then(|it| it.pending.as_ref());
        Status {
            mode: self.mode,
            why: pending.map(|it| events::why(&it.why)),
            synced_at: base.as_ref().and_then(|it| it.synced_at),
            others_stay: self.saves.others_stay,
        }
    }
}

/// What the page of a game shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Status {
    pub mode: Mode,
    /// Why this PC and the cloud do not have the same, as far as is known.
    pub why: Option<&'static str>,
    pub synced_at: Option<u64>,
    pub others_stay: bool,
}

/// Codes after which it makes no sense to ask whether to try again.
fn is_final(code: &str) -> bool {
    matches!(
        code,
        "forbidden" | "no-title-identity" | "no-client" | "unsupported"
    )
}

/// Codes after which the same can work a little later.
fn is_passing(code: &str) -> bool {
    matches!(
        code,
        "network" | "timeout" | "throttled" | "unavailable" | "cancelled" | "stopped"
    )
}

/// The state of the cloud after one step of the upload of `target`.
fn with(agreed: State, target: &State, changed: Changed) -> State {
    let mut containers = agreed.containers;
    match changed {
        Changed::Deleted(name) => containers.retain(|it| it.name != name),
        Changed::Stored(new) => {
            let new = State::new(vec![new]).containers;
            let is_sent = |it: &Container| target.get(&it.name).is_some_and(|its| its.same(it));
            if new.iter().all(is_sent) {
                containers.retain(|it| it.name != new[0].name);
                containers.extend(new);
            }
        }
    }
    State::new(containers)
}

/// What to send so that the cloud has `target` instead of `agreed`.
fn plan(owner: &str, agreed: &State, target: &State) -> Plan {
    let put = target.containers.iter().filter_map(|container| {
        let old = agreed.get(&container.name);
        if old.is_some_and(|old| old.same(container)) {
            return None;
        }
        let blobs = container.blobs.iter().map(|blob| {
            let mut old = old.into_iter().flat_map(|old| &old.blobs);
            let same = old.find(|it| it.sha256 == blob.sha256 && it.size == blob.size);
            state::Blob {
                atom: same.and_then(|it| it.atom.clone()),
                ..blob.clone()
            }
        });
        Some(Put {
            name: container.name.clone(),
            display_name: container.display_name.clone(),
            time: container.time.to_string(),
            blobs: blobs.collect(),
        })
    });
    let gone = agreed
        .containers
        .iter()
        .filter(|it| target.get(&it.name).is_none());
    Plan {
        schema: 1,
        owner: owner.to_string(),
        expect: named_of(agreed),
        put: put.collect(),
        delete: gone.map(|it| it.name.clone()).collect(),
    }
}

/// The state of the cloud after an upload, if it is what was sent.
fn after_push(agreed: &State, target: &State, pushed: &Pushed) -> Option<State> {
    let containers = target.containers.iter().map(|container| {
        let mut there = pushed
            .containers
            .iter()
            .filter(|it| it.name == container.name);
        let there = there.next()?;
        let stored = pushed.stored.iter().find(|it| it.name == container.name);
        let known = stored.or_else(|| agreed.get(&container.name))?;
        // The parts in the order in which the digest has them.
        let known = State::new(vec![known.clone()]).containers.pop()?;
        (known.same(container) && known.etag == there.etag).then_some(known)
    });
    let containers: Vec<Container> = containers.collect::<Option<_>>()?;
    (containers.len() == pushed.containers.len()).then(|| State::new(containers))
}
