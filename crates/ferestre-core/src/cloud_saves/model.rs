//! Several PCs, one cloud and thousands of random steps: whatever happens, no
//! save that somebody made is lost, and none gets to another Player.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::Once;

use super::backup::{Backups, Content};
use super::client::{
    Changed, Cloud, Failure, Listed, Listing, Named, Outcome, Plan, Progress, Pushed,
};
use super::events::{Asked, Event, Question};
use super::identity::{leaf_name, leaf_xuid, Saves};
use super::state::*;
use super::sync::{Answer, Before, How, Session, Site};
use super::wgs::{self, Guid, Placing};
use super::{Killed, LEFT};

const SCID: &str = "00000000-0000-0000-0000-00004d5e6f70";
/// The XUIDs of the two Players.
const OWNERS: [u64; 2] = [0x9000000000001, 0x9000000000002];
const NOW: u64 = 1_790_000_000;

/// Numbers that are the same for the same seed.
struct Random(u64);

impl Random {
    fn below(&mut self, limit: u64) -> u64 {
        // SplitMix64.
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut it = self.0;
        it = (it ^ it >> 30).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        it = (it ^ it >> 27).wrapping_mul(0x94d0_49bb_1331_11eb);
        (it ^ it >> 31) % limit
    }

    fn one_in(&mut self, limit: u64) -> bool {
        self.below(limit) == 0
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Fault {
    None,
    /// The connection goes after this many saves were stored or deleted, or
    /// parts of them downloaded.
    CutAfter(u32),
    /// And with it the launcher.
    KilledAfter(u32),
    /// It goes with the answer to the first save that is stored or deleted.
    LoseAnswer,
}

/// One Player's saves in the cloud.
struct Fake {
    owner: String,
    state: RefCell<State>,
    parts: RefCell<BTreeMap<String, Vec<u8>>>,
    etags: Cell<u64>,
    is_offline: Cell<bool>,
    is_elsewhere: Cell<bool>,
    fault: Cell<Fault>,
    writes: Cell<u32>,
}

impl Fake {
    fn new(owner: u64) -> Self {
        Self {
            owner: format!("{owner:016X}"),
            state: RefCell::default(),
            parts: RefCell::default(),
            etags: Cell::new(0),
            is_offline: Cell::new(false),
            is_elsewhere: Cell::new(false),
            fault: Cell::new(Fault::None),
            writes: Cell::new(0),
        }
    }

    fn answer(&self) -> Result<(), Failure> {
        match self.is_offline.get() {
            true => Err(Failure {
                outcome: Outcome::NotDone,
                ..Failure::new("network")
            }),
            false => Ok(()),
        }
    }

    fn listed(&self) -> Vec<Listed> {
        let state = self.state.borrow();
        let listed = state.containers.iter().map(|it| Listed {
            name: it.name.clone(),
            display_name: it.display_name.clone(),
            etag: it.etag.clone(),
            time: it.time.to_string(),
            size: it.size,
        });
        listed.collect()
    }

    fn named(&self) -> Vec<Named> {
        let mut named: Vec<_> = self
            .listed()
            .into_iter()
            .map(|it| Named {
                name: it.name,
                etag: it.etag,
            })
            .collect();
        named.sort();
        named
    }

    fn lose_answer(&self) -> Result<(), Failure> {
        match self.fault.get() {
            Fault::LoseAnswer => Err(Failure::new("network")),
            _ => Ok(()),
        }
    }

    fn fail_here(&self) -> Result<(), Failure> {
        match self.fault.get() {
            Fault::CutAfter(0) => Err(Failure::new("network")),
            Fault::KilledAfter(0) => std::panic::panic_any(Killed),
            Fault::CutAfter(left) => {
                self.fault.set(Fault::CutAfter(left - 1));
                Ok(())
            }
            Fault::KilledAfter(left) => {
                self.fault.set(Fault::KilledAfter(left - 1));
                Ok(())
            }
            Fault::None | Fault::LoseAnswer => Ok(()),
        }
    }
}

impl Cloud for Fake {
    fn list(&self, lock: bool) -> Result<Listing, Failure> {
        self.answer()?;
        if lock && self.is_elsewhere.get() {
            return Err(Failure::new("locked"));
        }
        Ok(Listing {
            owner: self.owner.clone(),
            never_saved: self.state.borrow().is_empty(),
            containers: self.listed(),
        })
    }

    fn fetch(
        &self,
        into: &Path,
        want: Option<&[Named]>,
        progress: Progress,
    ) -> Result<Content, Failure> {
        self.answer()?;
        let mut state = self.state.borrow().clone();
        if let Some(want) = want {
            let is_wanted = |it: &Container| want.iter().any(|want| want.name == it.name);
            state.containers.retain(is_wanted);
        }
        let mut files = BTreeMap::new();
        for blob in state.containers.iter().flat_map(|it| &it.blobs) {
            self.fail_here()?;
            super::step("a part comes");
            let file = into.join(&blob.sha256);
            std::fs::write(&file, &self.parts.borrow()[&blob.sha256]).unwrap();
            files.insert(blob.sha256.clone(), file);
            progress(1, 2);
        }
        Ok(Content { state, files })
    }

    fn push(
        &self,
        plan: &Plan,
        blobs: &Path,
        progress: Progress,
        changed: &mut dyn FnMut(Changed),
    ) -> Result<Pushed, Failure> {
        self.answer()?;
        let not_done = |code| Failure {
            outcome: Outcome::NotDone,
            ..Failure::new(code)
        };
        assert_eq!(plan.owner, self.owner, "an upload for somebody else");
        if self.is_elsewhere.get() {
            return Err(not_done("locked"));
        }
        if plan.expect != self.named() {
            return Err(not_done("changed"));
        }
        let mut stored = Vec::new();
        for put in &plan.put {
            self.fail_here()?;
            progress(1, 2);
            let old = self.state.borrow().get(&put.name).cloned();
            let blobs = put.blobs.iter().map(|blob| {
                let mut blob = blob.clone();
                if let Some(atom) = &blob.atom {
                    let mut kept = old.iter().flat_map(|it| &it.blobs);
                    let kept = kept.find(|it| it.atom.as_ref() == Some(atom));
                    assert_eq!(kept.map(|it| &it.sha256), Some(&blob.sha256));
                    return blob;
                }
                let bytes = std::fs::read(blobs.join(&blob.sha256)).unwrap();
                assert_eq!(wgs::sha256(&bytes), blob.sha256);
                self.parts.borrow_mut().insert(blob.sha256.clone(), bytes);
                blob.atom = Some(Guid::random().unwrap().to_string());
                blob
            });
            let blobs: Vec<Blob> = blobs.collect();
            self.etags.set(self.etags.get() + 1);
            let container = Container {
                name: put.name.clone(),
                display_name: put.display_name.clone(),
                etag: format!("\"{}\"", self.etags.get()),
                time: put.time.parse().unwrap(),
                size: blobs.iter().map(|blob| blob.size).sum(),
                blobs,
            };
            let mut state = self.state.borrow().clone();
            state.containers.retain(|it| it.name != put.name);
            state.containers.push(container.clone());
            *self.state.borrow_mut() = State::new(state.containers);
            self.writes.set(self.writes.get() + 1);
            // The connection can go before the client has heard of it.
            self.lose_answer()?;
            changed(Changed::Stored(container.clone()));
            stored.push(container);
        }
        for name in &plan.delete {
            self.fail_here()?;
            self.state
                .borrow_mut()
                .containers
                .retain(|it| it.name != *name);
            self.writes.set(self.writes.get() + 1);
            self.lose_answer()?;
            changed(Changed::Deleted(name.clone()));
        }
        self.fail_here()?;
        Ok(Pushed {
            stored,
            containers: self.listed(),
        })
    }
}

/// A PC. Its two Players share a prefix, which is the worst case.
struct Pc {
    dir: PathBuf,
    now: u64,
}

fn player(who: usize) -> String {
    who.to_string().repeat(64)
}

impl Pc {
    fn prefix(&self) -> PathBuf {
        self.dir.join("prefix")
    }

    fn site(&self, who: usize) -> Site {
        let saves = Saves {
            root: self.prefix().join("wgs"),
            scid: Guid::parse(SCID).unwrap(),
            others_stay: false,
        };
        let (dir, backups) = Site::dirs(&self.dir.join("state"), "9TEST", &player(who), &saves);
        Site {
            product: "9TEST".into(),
            game_version: None,
            player: player(who),
            prefix: self.prefix(),
            turn: turn(&self.dir.join("state"), &self.prefix(), &player(who), true).unwrap(),
            family: "Name_x".into(),
            aumid: "Name_x!Game".into(),
            saves,
            xuid: None,
            mode: Mode::Sync,
            dir,
            backups,
            now: self.now,
        }
    }

    fn leaf(&self) -> PathBuf {
        let site = self.site_without_turn();
        let leaf = site.leaf(None);
        let scid = Guid::parse(SCID).unwrap();
        // As the runtime names a new one.
        site.root.join(leaf.unwrap_or_else(|| leaf_name(0, scid)))
    }

    fn site_without_turn(&self) -> Saves {
        Saves {
            root: self.prefix().join("wgs"),
            scid: Guid::parse(SCID).unwrap(),
            others_stay: false,
        }
    }

    fn here(&self) -> State {
        let here = wgs::read(&self.leaf()).unwrap();
        // A first download that was cut short has no index yet.
        let is_begun = matches!(&here, wgs::Local::Damaged { index_hash } if index_hash.is_empty());
        assert!(
            is_begun || matches!(here, wgs::Local::Whole(_) | wgs::Local::Absent),
            "the folder is not whole: {here:?}"
        );
        here.whole().map(|it| it.state.clone()).unwrap_or_default()
    }

    /// A game writes this state, with file names and an etag of its own.
    fn save(&self, state: State, bytes: &BTreeMap<String, Vec<u8>>) {
        let leaf = self.leaf();
        let here = wgs::read(&leaf).unwrap();
        let new = self.dir.join("new");
        std::fs::create_dir_all(&new).unwrap();
        let had = here.whole().map(|it| it.files.clone()).unwrap_or_default();
        for (hash, bytes) in bytes {
            std::fs::write(new.join(hash), bytes).unwrap();
        }
        let placing = Placing::plan(&leaf, here.whole(), &state, "x", self.now).unwrap();
        let find = |hash: &str| had.get(hash).cloned().or_else(|| Some(new.join(hash)));
        placing.write(&find).unwrap();
        placing.commit().unwrap();
        wgs::sweep(&leaf, false).unwrap();
    }

    fn backups(&self) -> BTreeSet<String> {
        let mut found = BTreeSet::new();
        let all = self.dir.join("state/save-backups/9TEST/cloud");
        for who in std::fs::read_dir(all).into_iter().flatten().flatten() {
            let backups = Backups::new(who.path());
            for backup in backups.all() {
                // Every one of them can be put back.
                found.insert(backups.open(backup.number).unwrap().state.digest());
            }
        }
        found
    }
}

/// Run a sync that may be killed; None if it was.
fn killable<T>(after: Option<u32>, body: impl FnOnce() -> T) -> Option<T> {
    static QUIET: Once = Once::new();
    QUIET.call_once(|| {
        let usual = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if !info.payload().is::<Killed>() {
                usual(info);
            }
        }));
    });
    LEFT.set(after);
    let done = catch_unwind(AssertUnwindSafe(body));
    LEFT.set(None);
    match done {
        Ok(done) => Some(done),
        Err(panic) if panic.is::<Killed>() => None,
        Err(panic) => std::panic::resume_unwind(panic),
    }
}

/// One save, whatever the cloud calls it.
fn digest_of(container: &Container) -> String {
    State::new(vec![container.clone()]).digest()
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).into_iter().flatten().flatten() {
        match entry.path().is_dir() {
            true => copy_dir(&entry.path(), &to.join(entry.file_name())),
            false => {
                std::fs::copy(entry.path(), to.join(entry.file_name())).unwrap();
            }
        }
    }
}

struct World {
    pcs: Vec<Pc>,
    clouds: Vec<Fake>,
    random: Random,
    saved: u32,
    /// For each PC the saves that its prefix has had, and a copy of the prefix
    /// with those that it had then.
    known: Vec<BTreeSet<String>>,
    /// The cloud's saves that the player has decided against there.
    given_up: Vec<BTreeSet<String>>,
    copies: Vec<Option<(PathBuf, BTreeSet<String>)>>,
    /// Every question gets an answer.
    is_settling: bool,
}

impl World {
    fn new(dir: &Path, seed: u64, count: usize) -> Self {
        let pcs = (0..count).map(|at| Pc {
            dir: dir.join(format!("{seed}-{at}")),
            now: NOW,
        });
        Self {
            pcs: pcs.collect(),
            clouds: OWNERS.map(Fake::new).into(),
            random: Random(seed),
            saved: 0,
            known: vec![BTreeSet::new(); count],
            given_up: vec![BTreeSet::new(); count],
            copies: vec![None; count],
            is_settling: false,
        }
    }

    /// All states that somebody could want back.
    fn present(&self) -> BTreeSet<String> {
        let here = self.pcs.iter().map(Pc::here);
        let there = self.clouds.iter().map(|it| it.state.borrow().clone());
        let states = here.chain(there).filter(|it| !it.is_empty());
        states.map(|it| it.digest()).collect()
    }

    fn check(&self, before: &BTreeSet<String>, what: &str) {
        let mut left = self.present();
        if before.is_subset(&left) {
            return;
        }
        left.extend(self.pcs.iter().flat_map(Pc::backups));
        // An upload that was cut leaves a state in the cloud that no game made.
        // Its saves are all in others.
        assert!(before.is_subset(&left), "a save is lost by {what}");
    }

    /// What the cloud loses has been in this prefix, unless the player chose:
    /// else nobody here has seen what is replaced.
    fn check_replaced(&mut self, pc: usize, who: usize, there: &State, was_chosen: bool) {
        let now = self.clouds[who].state.borrow().clone();
        if was_chosen {
            // Also if it is cut, and only the next sync ends it.
            self.given_up[pc].extend(there.containers.iter().map(digest_of));
        }
        for it in &there.containers {
            let is_there = now.get(&it.name).is_some_and(|now| now.same(it));
            let its = digest_of(it);
            let is_known = self.known[pc].contains(&its) || self.given_up[pc].contains(&its);
            assert!(is_there || is_known, "a save was replaced unseen");
        }
        self.look(pc);
    }

    /// The saves that are there now have been in this prefix.
    fn look(&mut self, pc: usize) {
        let here = self.pcs[pc].here();
        self.known[pc].extend(here.containers.iter().map(digest_of));
    }

    fn delete_prefix(&mut self, pc: usize) {
        let _ = std::fs::remove_dir_all(self.pcs[pc].prefix());
        self.known[pc].clear();
    }

    /// Somebody copies the prefix.
    fn copy_prefix(&mut self, pc: usize) {
        let to = self.pcs[pc].dir.join("copy");
        let _ = std::fs::remove_dir_all(&to);
        copy_dir(&self.pcs[pc].prefix(), &to);
        self.look(pc);
        self.copies[pc] = Some((to, self.known[pc].clone()));
    }

    fn was_seen(&self, pc: usize) -> bool {
        let digest = self.pcs[pc].here().digest();
        (0..2).any(|who| match load(&self.pcs[pc].site(who).dir).unwrap() {
            Known::Base(base) => base.seen.contains(&digest),
            _ => false,
        })
    }

    /// And puts the copy in its place later.
    fn put_copy_back(&mut self, pc: usize) {
        if let Some((copy, known)) = self.copies[pc].clone() {
            self.delete_prefix(pc);
            copy_dir(&copy, &self.pcs[pc].prefix());
            self.known[pc] = known;
        }
    }

    /// The Player `who` saves something in the game.
    fn play(&mut self, pc: usize, who: usize, may_delete: bool) {
        let mut state = self.pcs[pc].here();
        let mut bytes = BTreeMap::new();
        for _ in 0..=self.random.below(2) {
            self.saved += 1;
            let name = format!("slot{}", self.random.below(5));
            state.containers.retain(|it| it.name != name);
            if may_delete && self.random.one_in(4) {
                continue;
            }
            let blobs: Vec<Blob> = (0..=self.random.below(2))
                .map(|at| {
                    // Whose it is stands in every part.
                    let content = format!("{who} {} {at}", self.saved).into_bytes();
                    let sha256 = wgs::sha256(&content);
                    let size = content.len() as u64;
                    bytes.insert(sha256.clone(), content);
                    Blob {
                        name: format!("part{at}"),
                        atom: None,
                        size,
                        sha256,
                    }
                })
                .collect();
            state.containers.push(Container {
                name,
                display_name: String::new(),
                etag: format!("\"0x{}\"", self.saved),
                time: self.pcs[pc].now,
                size: blobs.iter().map(|blob| blob.size).sum(),
                blobs,
            });
        }
        self.pcs[pc].save(State::new(state.containers), &bytes);
    }

    /// The first Player saves this text in the save `name`.
    fn put(&mut self, pc: usize, name: &str, text: &str) {
        let content = format!("0 {text}").into_bytes();
        let blob = Blob {
            name: "data".into(),
            atom: None,
            size: content.len() as u64,
            sha256: wgs::sha256(&content),
        };
        let mut state = self.pcs[pc].here();
        state.containers.retain(|it| it.name != name);
        state.containers.push(Container {
            name: name.into(),
            display_name: String::new(),
            etag: "\"0x1\"".into(),
            time: self.pcs[pc].now,
            size: blob.size,
            blobs: vec![blob.clone()],
        });
        let bytes = BTreeMap::from([(blob.sha256, content)]);
        self.pcs[pc].save(State::new(state.containers), &bytes);
    }

    fn there(&self) -> String {
        self.clouds[0].state.borrow().digest()
    }

    /// Whether all that is on this PC was made by this Player.
    fn is_of(&self, pc: usize, who: usize) -> bool {
        let here = wgs::read(&self.pcs[pc].leaf()).unwrap();
        let start = format!("{who} ");
        here.whole().is_none_or(|whole| {
            let mut files = whole.files.values();
            files.all(|file| std::fs::read(file).unwrap().starts_with(start.as_bytes()))
        })
    }

    /// Before the start, with the answers of a player who knows whose saves
    /// these are. None if it was killed.
    fn before(
        &mut self,
        pc: usize,
        who: usize,
        kill: Option<u32>,
    ) -> Option<(Session, Vec<Question>)> {
        let mut how = How::default();
        let mut asked_all = Vec::new();
        let mut kill = kill;
        for _ in 0..5 {
            let site = self.pcs[pc].site(who);
            self.look(pc);
            let cloud = &self.clouds[who];
            let writes = cloud.writes.get();
            let before = self.present();
            let there = cloud.state.borrow().clone();
            let is_choice = matches!(how.answer, Some((Answer::UsePc, _)));
            let is_there = how.answer.is_some() || self.is_settling;
            let can_ask = is_there || !self.random.one_in(5);
            let done = killable(kill.take(), || {
                site.before(cloud, &how, can_ask, &mut |_| {})
            });
            self.check(&before, "a start");
            self.check_replaced(pc, who, &there, is_choice);
            match done? {
                Before::Play(session) => return Some((session, asked_all)),
                Before::Stopped => panic!("nobody has stopped it"),
                Before::Ask(asked) => {
                    let now = self.clouds[who].writes.get();
                    assert_eq!(now, writes, "a question changes nothing");
                    assert_eq!(self.present(), before, "a question changes nothing");
                    asked_all.push(asked.question);
                    let is_mine = self.is_of(pc, who);
                    let answer = match asked.question {
                        Question::Choose if is_mine && self.random.one_in(2) => Answer::UsePc,
                        Question::Choose | Question::Damaged => Answer::UseCloud,
                        Question::Owner if is_mine => Answer::Mine,
                        _ => Answer::Skip,
                    };
                    how.answer = Some((answer, asked.token));
                }
            }
        }
        panic!("the same question again and again: {asked_all:?}");
    }

    fn after(
        &mut self,
        pc: usize,
        who: usize,
        session: Option<Session>,
        kill: Option<u32>,
    ) -> Option<Event> {
        let site = self.pcs[pc].site(who);
        let before = self.present();
        self.look(pc);
        let there = self.clouds[who].state.borrow().clone();
        let mut last = None;
        let done = killable(kill, || {
            site.after(&self.clouds[who], session, &mut |event| last = Some(event));
        });
        self.check(&before, "an end");
        self.check_replaced(pc, who, &there, false);
        done.and(last)
    }

    fn check_players(&self) {
        for (who, cloud) in self.clouds.iter().enumerate() {
            let state = cloud.state.borrow();
            for blob in state.containers.iter().flat_map(|it| &it.blobs) {
                let bytes = &cloud.parts.borrow()[&blob.sha256];
                let is_theirs = bytes.starts_with(format!("{who} ").as_bytes());
                assert!(is_theirs, "a save of another Player is in this cloud");
            }
        }
    }

    fn kill(&mut self) -> Option<u32> {
        self.random.one_in(3).then(|| self.random.below(60) as u32)
    }

    fn weather(&mut self, who: usize) {
        let cloud = &self.clouds[who];
        cloud.is_offline.set(self.random.one_in(5));
        cloud.is_elsewhere.set(self.random.one_in(10));
        let after = self.random.below(3) as u32;
        cloud.fault.set(match self.random.below(8) {
            0 => Fault::CutAfter(after),
            1 => Fault::KilledAfter(after),
            2 => Fault::LoseAnswer,
            _ => Fault::None,
        });
    }

    fn step(&mut self) {
        let pc = self.random.below(self.pcs.len() as u64) as usize;
        // Mostly the same Player.
        let who = usize::from(self.random.one_in(6));
        self.pcs[pc].now = match self.random.below(8) {
            0 => 0,
            1 => 4_070_908_800,
            2 => NOW - 1_000_000,
            _ => NOW + u64::from(self.saved) * 60,
        };
        if self.random.one_in(25) {
            // Somebody deletes the prefix. That is their wish, and not that the
            // cloud's saves go too.
            self.delete_prefix(pc);
            return;
        }
        match self.random.below(40) {
            // What was saved with nobody looking cannot be known again.
            0 | 1 if self.was_seen(pc) => return self.copy_prefix(pc),
            2 | 3 => return self.put_copy_back(pc),
            _ => {}
        }
        self.weather(who);
        let kill = self.kill();
        let Some((session, _)) = self.before(pc, who, kill) else {
            return;
        };
        if self.random.one_in(4) {
            return;
        }
        if !self.random.one_in(5) {
            // A Player who plays with another one's saves takes them on: here
            // that game is not played.
            if !self.is_of(pc, who) {
                return;
            }
            self.play(pc, who, true);
        }
        self.weather(who);
        // The launcher was killed, or the PC was switched off.
        if self.random.one_in(5) {
            return;
        }
        let kill = self.kill();
        let session = (!self.random.one_in(10)).then_some(session);
        self.after(pc, who, session, kill);
        self.check_players();
    }

    /// With a good connection and an answer to each question all PCs come to
    /// have the same.
    fn settle(&mut self) {
        self.is_settling = true;
        for cloud in &self.clouds {
            cloud.is_offline.set(false);
            cloud.is_elsewhere.set(false);
            cloud.fault.set(Fault::None);
        }
        // An answer on one PC can be a new question on another.
        for round in 0..12 {
            let there = self.clouds[0].state.borrow().digest();
            if round > 1 && self.pcs.iter().all(|pc| pc.here().digest() == there) {
                break;
            }
            for pc in 0..self.pcs.len() {
                self.pcs[pc].now = NOW + 1_000_000;
                let leaf = self.pcs[pc].site_without_turn().leaf(None);
                let its = leaf.and_then(|leaf| leaf_xuid(&leaf)).unwrap_or(0);
                if !self.is_of(pc, 0) || its > OWNERS[0] {
                    // The other Player's, which are left alone.
                    self.delete_prefix(pc);
                }
                let mut tries = 0;
                while self.pcs[pc].here().digest() != self.clouds[0].state.borrow().digest()
                    || tries == 0
                {
                    let (session, _) = self.before(pc, 0, None).unwrap();
                    self.after(pc, 0, Some(session), None);
                    tries += 1;
                    assert!(tries < 6, "PC {pc} does not come to have the cloud's saves");
                }
            }
        }
        self.check_players();
        let there = self.clouds[0].state.borrow().digest();
        for pc in &self.pcs {
            assert_eq!(pc.here().digest(), there);
        }
    }
}

/// Every seed is a test of its own, and is named if it fails. More of them, or
/// one alone: `FERESTRE_SEEDS=0-1000 cargo test -p ferestre-core cloud_saves::model`.
fn seeds(usual: u64) -> std::ops::RangeInclusive<u64> {
    let asked = std::env::var("FERESTRE_SEEDS").ok();
    let asked = asked.and_then(|it| {
        let (first, last) = it.split_once('-').unwrap_or((&it, &it));
        Some(first.parse().ok()?..=last.parse().ok()?)
    });
    asked.unwrap_or(0..=usual)
}

struct Seed(u64);

impl Drop for Seed {
    fn drop(&mut self) {
        if std::thread::panicking() {
            eprintln!("this was seed {}", self.0);
        }
    }
}

#[test]
fn nothing_is_lost_whatever_happens() {
    let dir = tempfile::tempdir().unwrap();
    for seed in seeds(20) {
        let _name = Seed(seed);
        let mut world = World::new(dir.path(), seed, 2 + seed as usize % 2);
        for _ in 0..40 {
            world.step();
        }
        world.settle();
        for pc in &world.pcs {
            std::fs::remove_dir_all(&pc.dir).unwrap();
        }
    }
}

/// One PC and one Player: whatever ends a sync half way, there is nothing to
/// choose between.
#[test]
fn one_pc_alone_is_never_asked_to_choose() {
    let dir = tempfile::tempdir().unwrap();
    for seed in seeds(20) {
        let _name = Seed(seed);
        let mut world = World::new(dir.path(), seed, 1);
        for _ in 0..30 {
            world.weather(0);
            world.clouds[0].is_elsewhere.set(false);
            let kill = world.kill();
            let Some((session, asked)) = world.before(0, 0, kill) else {
                continue;
            };
            assert!(!asked.contains(&Question::Choose), "{asked:?}");
            world.play(0, 0, false);
            world.weather(0);
            let kill = world.kill();
            world.after(0, 0, Some(session), kill);
        }
        world.settle();
    }
}

/// A sync ended at each of its steps in turn, once for a download and once for
/// an upload, and then gone on with.
#[test]
fn an_end_at_every_step_is_made_good() {
    let dir = tempfile::tempdir().unwrap();
    for is_upload in [false, true] {
        for at in 0.. {
            let mut world = World::new(dir.path(), u64::from(is_upload) * 1000 + at, 2);
            let place = world.random.0;
            world.random = Random(7);
            for _ in 0..2 {
                for pc in 0..2 {
                    let (session, _) = world.before(pc, 0, None).unwrap();
                    world.play(pc, 0, false);
                    world.after(pc, 0, Some(session), None);
                }
            }
            let (session, _) = world.before(0, 0, None).unwrap();
            let new = world.clouds[0].state.borrow().digest();
            let ended = match is_upload {
                true => {
                    world.play(0, 0, false);
                    world.after(0, 0, Some(session), Some(at as u32)).is_none()
                }
                false => {
                    world.after(0, 0, Some(session), None);
                    let (session, _) = world.before(1, 0, None).unwrap();
                    world.play(1, 0, false);
                    world.after(1, 0, Some(session), None);
                    world.before(0, 0, Some(at as u32)).is_none()
                }
            };
            // No question: only one side has changed.
            let (_, asked) = world.before(0, 0, None).unwrap();
            assert_eq!(asked, [], "{is_upload} {at} {place}");
            let there = world.clouds[0].state.borrow().digest();
            assert_eq!(world.pcs[0].here().digest(), there, "{is_upload} {at}");
            assert_ne!(there, new);
            if !ended {
                assert!(at >= if is_upload { 5 } else { 10 }, "only {at} steps");
                break;
            }
        }
    }
}

/// A world with a first save of PC 0 in the cloud and on PC 1.
fn two_pcs(dir: &Path) -> World {
    let mut world = World::new(dir, 1, 2);
    let (session, _) = world.before(0, 0, None).unwrap();
    world.play(0, 0, false);
    let last = world.after(0, 0, Some(session), None);
    assert!(matches!(last, Some(Event::Synced { .. })), "{last:?}");
    let (_, asked) = world.before(1, 0, None).unwrap();
    assert_eq!(asked, []);
    world
}

fn start(world: &World, pc: usize, how: How, can_ask: bool) -> (Before, Vec<Event>) {
    let mut events = Vec::new();
    let site = world.pcs[pc].site(0);
    let done = site.before(&world.clouds[0], &how, can_ask, &mut |event| {
        events.push(event)
    });
    (done, events)
}

#[test]
fn two_changes_are_a_question_and_each_answer_keeps_the_other_save() {
    let dir = tempfile::tempdir().unwrap();
    for answer in [Answer::UsePc, Answer::UseCloud, Answer::Skip] {
        let mut world = two_pcs(&dir.path().join(answer.as_str()));
        for pc in [0, 1] {
            world.play(pc, 0, false);
        }
        world.after(0, 0, None, None);
        let last = world.after(1, 0, None, None);
        assert_eq!(last, Some(Event::Waiting { why: "question" }));
        let (here, there) = (world.pcs[1].here(), world.clouds[0].state.borrow().clone());
        let (Before::Ask(asked), _) = start(&world, 1, How::default(), true) else {
            panic!("no question");
        };
        assert_eq!(asked.question, Question::Choose);
        assert_eq!(asked.here.unwrap().size, here.size());
        assert_eq!(asked.there.unwrap().size, there.size());

        // An answer to another question is none.
        let how = How {
            answer: Some((answer, "f".repeat(64))),
            ..How::default()
        };
        if answer != Answer::Skip {
            assert!(matches!(start(&world, 1, how, true).0, Before::Ask(_)));
        }
        let how = How {
            answer: Some((answer, asked.token)),
            ..How::default()
        };
        let (done, _) = start(&world, 1, how, true);
        assert!(matches!(done, Before::Play(_)));
        let (now_here, now_there) = (world.pcs[1].here(), world.clouds[0].state.borrow().clone());
        let backups = world.pcs[1].backups();
        match answer {
            Answer::UsePc => assert_eq!(now_there.digest(), here.digest()),
            Answer::UseCloud => assert_eq!(now_here.digest(), there.digest()),
            _ => {
                assert_eq!(now_here.digest(), here.digest());
                assert_eq!(now_there.digest(), there.digest());
                continue;
            }
        }
        assert_eq!(now_here.digest(), now_there.digest());
        assert!(backups.contains(&here.digest()) && backups.contains(&there.digest()));
    }
}

#[test]
fn without_anybody_to_ask_both_saves_stay() {
    let dir = tempfile::tempdir().unwrap();
    let mut world = two_pcs(dir.path());
    for pc in [0, 1] {
        world.play(pc, 0, false);
        world.after(pc, 0, None, None);
    }
    let before = world.present();
    let writes = world.clouds[0].writes.get();
    let (done, events) = start(&world, 1, How::default(), false);
    assert!(matches!(done, Before::Play(_)));
    assert!(matches!(events.last(), Some(Event::Ask(asked)) if asked.question == Question::Choose));
    assert_eq!(
        (world.present(), world.clouds[0].writes.get()),
        (before, writes)
    );
}

#[test]
fn saves_from_before_are_uploaded_only_once_their_player_said_so() {
    let dir = tempfile::tempdir().unwrap();
    let mut world = World::new(dir.path(), 1, 1);
    world.play(0, 0, false);
    let last = world.after(0, 0, None, None);
    assert_eq!(last, Some(Event::Waiting { why: "question" }));
    let (Before::Ask(asked), _) = start(&world, 0, How::default(), true) else {
        panic!("no question");
    };
    assert_eq!((asked.question, asked.there), (Question::Owner, None));
    assert_eq!(world.clouds[0].writes.get(), 0);
    let how = How {
        answer: Some((Answer::Mine, asked.token)),
        ..How::default()
    };
    start(&world, 0, how, true);
    assert_eq!(
        world.clouds[0].state.borrow().digest(),
        world.pcs[0].here().digest()
    );
}

#[test]
fn a_game_first_played_without_a_network_is_uploaded_without_a_question() {
    let dir = tempfile::tempdir().unwrap();
    let mut world = World::new(dir.path(), 1, 1);
    world.clouds[0].is_offline.set(true);
    let (Before::Ask(asked), _) = start(&world, 0, How::default(), true) else {
        panic!("no question");
    };
    assert_eq!(asked.question, Question::NoLocal);
    let how = How {
        answer: Some((Answer::Skip, asked.token)),
        ..How::default()
    };
    let (Before::Play(session), _) = start(&world, 0, how, true) else {
        panic!("not played");
    };
    world.play(0, 0, false);
    world.after(0, 0, Some(session), None);
    world.clouds[0].is_offline.set(false);
    let (_, asked) = world.before(0, 0, None).unwrap();
    assert_eq!(asked, []);
    assert_eq!(
        world.clouds[0].state.borrow().digest(),
        world.pcs[0].here().digest()
    );
}

#[test]
fn a_download_only_player_uploads_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let mut world = two_pcs(dir.path());
    let writes = world.clouds[0].writes.get();
    world.play(1, 0, false);
    let site = Site {
        mode: Mode::Download,
        ..world.pcs[1].site(0)
    };
    let mut last = None;
    site.after(&world.clouds[0], None, &mut |event| last = Some(event));
    assert_eq!(
        last,
        Some(Event::Local {
            why: "download-only"
        })
    );
    site.before(&world.clouds[0], &How::default(), true, &mut |event| {
        last = Some(event)
    });
    assert_eq!(
        last,
        Some(Event::Local {
            why: "download-only"
        })
    );
    assert_eq!(world.clouds[0].writes.get(), writes);
}

#[test]
fn deleting_most_saves_is_asked_about_and_deleting_one_is_not() {
    let dir = tempfile::tempdir().unwrap();
    let mut world = two_pcs(dir.path());
    let old = world.pcs[1].here();
    world.pcs[1].save(State::default(), &BTreeMap::new());
    let last = world.after(1, 0, None, None);
    assert_eq!(last, Some(Event::Waiting { why: "question" }));
    assert_eq!(world.clouds[0].state.borrow().digest(), old.digest());

    let mut state = old.clone();
    let mut extra = state.containers[0].clone();
    extra.name = "another".into();
    state.containers.push(extra);
    let parts = world.clouds[0].parts.borrow().clone();
    world.pcs[1].save(State::new(state.containers), &parts);
    assert!(matches!(
        world.after(1, 0, None, None),
        Some(Event::Synced { .. })
    ));
    world.pcs[1].save(old.clone(), &BTreeMap::new());
    assert!(matches!(
        world.after(1, 0, None, None),
        Some(Event::Synced { .. })
    ));
    assert_eq!(world.clouds[0].state.borrow().digest(), old.digest());
}

#[test]
fn a_backup_that_is_put_back_is_a_new_change_of_this_pc() {
    let dir = tempfile::tempdir().unwrap();
    let mut world = two_pcs(dir.path());
    let old = world.pcs[1].here().digest();
    world.play(1, 0, false);
    world.after(1, 0, None, None);
    let new = world.pcs[1].here().digest();
    assert_ne!(old, new);
    let site = world.pcs[1].site(0);
    let backup = site
        .backups
        .all()
        .into_iter()
        .find(|it| it.digest.as_ref() == Some(&old));
    let number = backup.unwrap().number;
    // Ended at each step, and then done again.
    for at in 0.. {
        let done = killable(Some(at), || site.restore(number).unwrap());
        let here = world.pcs[1].here().digest();
        assert!(here == old || here == new);
        if done.is_some() {
            break;
        }
    }
    assert_eq!(world.pcs[1].here().digest(), old);
    assert_eq!(world.clouds[0].state.borrow().digest(), new);
    assert!(world.pcs[1].backups().contains(&new));
    let (_, asked) = world.before(1, 0, None).unwrap();
    assert_eq!(asked, []);
    assert_eq!(world.clouds[0].state.borrow().digest(), old);
}

/// What the client can say instead of an answer.
struct Refusing(&'static str, Cell<u32>);

impl Cloud for Refusing {
    fn list(&self, _: bool) -> Result<Listing, Failure> {
        self.1.set(self.1.get() + 1);
        Err(Failure::new(self.0))
    }
    fn fetch(&self, _: &Path, _: Option<&[Named]>, _: Progress) -> Result<Content, Failure> {
        unreachable!()
    }
    fn push(
        &self,
        _: &Plan,
        _: &Path,
        _: Progress,
        _: &mut dyn FnMut(Changed),
    ) -> Result<Pushed, Failure> {
        unreachable!()
    }
}

#[test]
fn a_cloud_that_does_not_answer_changes_nothing_and_a_refusal_is_not_repeated() {
    let dir = tempfile::tempdir().unwrap();
    let mut world = two_pcs(dir.path());
    world.play(1, 0, false);
    let before = world.present();
    for (code, why) in [
        ("network", "network"),
        ("throttled", "other"),
        ("unauthorized", "unauthorized"),
        ("bad-response", "other"),
        ("not-found", "other"),
        ("forbidden", "forbidden"),
    ] {
        let cloud = Refusing(code, Cell::new(0));
        let mut last = None;
        let site = world.pcs[1].site(0);
        let done = site.before(&cloud, &How::default(), true, &mut |it| last = Some(it));
        assert!(matches!(done, Before::Play(_)), "{code}");
        assert_eq!(last, Some(Event::Local { why }));
        assert_eq!(world.present(), before);
    }
    let asked = |hours: u64, by_hand: bool| {
        let cloud = Refusing("forbidden", Cell::new(0));
        let site = Site {
            now: NOW + hours * 3600,
            ..world.pcs[1].site(0)
        };
        let how = How {
            by_hand,
            ..How::default()
        };
        site.before(&cloud, &how, true, &mut |_| {});
        cloud.1.get()
    };
    assert_eq!(
        (
            asked(23, false),
            asked(23, true),
            asked(46, false),
            asked(48, false)
        ),
        (0, 1, 0, 1)
    );
    let stopped = Refusing("cancelled", Cell::new(0));
    let site = world.pcs[1].site(0);
    let how = How {
        by_hand: true,
        ..How::default()
    };
    let done = site.before(&stopped, &how, true, &mut |_| {});
    assert_eq!(done, Before::Stopped);
}

#[test]
fn a_folder_of_another_account_is_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    let mut world = World::new(dir.path(), 1, 1);
    world.play(0, 0, false);
    let old = world.pcs[0].leaf();
    let scid = Guid::parse(SCID).unwrap();
    std::fs::rename(&old, old.with_file_name(leaf_name(5, scid))).unwrap();
    let (done, events) = start(&world, 0, How::default(), true);
    assert!(matches!(done, Before::Play(_)));
    assert_eq!(events.last(), Some(&Event::Local { why: "other-owner" }));
    assert_eq!(world.clouds[0].writes.get(), 0);
}

#[test]
fn a_damaged_save_is_kept_and_never_uploaded() {
    let dir = tempfile::tempdir().unwrap();
    let world = two_pcs(dir.path());
    let there = world.clouds[0].state.borrow().digest();
    let writes = world.clouds[0].writes.get();
    let index = world.pcs[1].leaf().join(wgs::INDEX);
    std::fs::write(&index, "cut").unwrap();
    let last = world_after(&world, 1);
    assert_eq!(last, Some(Event::Local { why: "damaged" }));
    let (Before::Ask(asked), _) = start(&world, 1, How::default(), true) else {
        panic!("no question");
    };
    assert_eq!((asked.question, asked.here), (Question::Damaged, None));
    let how = How {
        answer: Some((Answer::UseCloud, asked.token)),
        ..How::default()
    };
    start(&world, 1, how, true);
    assert_eq!(world.pcs[1].here().digest(), there);
    assert_eq!(world.clouds[0].writes.get(), writes);
    let kept = world.pcs[1].site(0).backups.all();
    assert!(kept.iter().any(|it| it.digest.is_none()));
}

fn world_after(world: &World, pc: usize) -> Option<Event> {
    let mut last = None;
    let site = world.pcs[pc].site(0);
    site.after(&world.clouds[0], None, &mut |event| last = Some(event));
    last
}

/// Start without a connection, and play all the same.
fn start_offline(world: &World, pc: usize) -> Session {
    world.clouds[0].is_offline.set(true);
    let how = How {
        answer: Some((Answer::Skip, String::new())),
        ..How::default()
    };
    let how = match world.pcs[pc].here().is_empty() {
        true => how,
        false => How::default(),
    };
    let (Before::Play(session), _) = start(world, pc, how, true) else {
        panic!("not played");
    };
    session
}

fn asked(world: &World, pc: usize) -> Asked {
    match start(world, pc, How::default(), true) {
        (Before::Ask(asked), _) => asked,
        (done, events) => panic!("no question: {done:?} {events:?}"),
    }
}

fn answer(world: &World, pc: usize, answer: Answer) {
    let how = How {
        answer: Some((answer, asked(world, pc).token)),
        ..How::default()
    };
    let (done, events) = start(world, pc, how, true);
    assert!(
        matches!(events.last(), Some(Event::Synced { .. })),
        "{done:?} {events:?}"
    );
}

/// The answer to an upload was lost, and then the prefix. What the cloud has is
/// not what a new game in a new prefix goes on from.
#[test]
fn an_upload_from_a_prefix_that_is_gone_settles_nothing_for_a_new_one() {
    let dir = tempfile::tempdir().unwrap();
    for is_ended_well in [true, false] {
        let mut world = two_pcs(&dir.path().join(is_ended_well.to_string()));
        start(&world, 0, How::default(), true);
        world.put(0, "long", "a long game");
        world.clouds[0].fault.set(Fault::CutAfter(1));
        world_after(&world, 0);
        world.clouds[0].fault.set(Fault::None);
        let there = world.there();
        assert_eq!(world.pcs[0].here().digest(), there, "it was stored");

        std::fs::remove_dir_all(world.pcs[0].prefix()).unwrap();
        let session = start_offline(&world, 0);
        world.put(0, "long", "a new game");
        if is_ended_well {
            world.after(0, 0, Some(session), None);
        }
        world.clouds[0].is_offline.set(false);
        assert_eq!(asked(&world, 0).question, Question::Choose);
        assert_eq!(world.there(), there);
    }
}

/// A copy of a prefix is put back: its saves differ from what was agreed on, and
/// are no change that anybody made.
#[test]
fn an_old_copy_of_the_prefix_does_not_replace_the_newer_save() {
    let dir = tempfile::tempdir().unwrap();
    for is_played_offline in [false, true] {
        let mut world = two_pcs(&dir.path().join(is_played_offline.to_string()));
        world.copy_prefix(1);
        let old = world.pcs[1].here().digest();
        for text in ["one", "two"] {
            world.put(1, "long", text);
            let last = world_after(&world, 1);
            assert!(matches!(last, Some(Event::Synced { .. })), "{last:?}");
        }
        let new = world.there();
        world.put_copy_back(1);
        assert_eq!(world.pcs[1].here().digest(), old);
        if is_played_offline {
            let session = start_offline(&world, 1);
            world.put(1, "long", "on from the old one");
            let last = world.after(1, 0, Some(session), None);
            assert!(matches!(last, Some(Event::Waiting { .. })), "{last:?}");
            world.clouds[0].is_offline.set(false);
        }
        assert_eq!(asked(&world, 1).question, Question::Choose);
        assert_eq!(world.there(), new);
        answer(&world, 1, Answer::UseCloud);
        assert_eq!(world.pcs[1].here().digest(), new);
        // From then on it is as before.
        world.put(1, "long", "three");
        let last = world_after(&world, 1);
        assert!(matches!(last, Some(Event::Synced { .. })), "{last:?}");
        assert_eq!(world.pcs[1].here().digest(), world.there());
    }
}

/// The same, and what comes back is the save of the other Player.
#[test]
fn an_old_copy_with_another_players_save_is_not_uploaded() {
    let dir = tempfile::tempdir().unwrap();
    let mut world = World::new(dir.path(), 1, 1);
    let (session, _) = world.before(0, 1, None).unwrap();
    world.play(0, 1, false);
    world.after(0, 1, Some(session), None);
    world.copy_prefix(0);
    let theirs = world.pcs[0].here();
    // The first Player takes the prefix over, and starts from nothing.
    world.pcs[0].save(State::default(), &BTreeMap::new());
    world.before(0, 0, None).unwrap();
    for it in &theirs.containers {
        world.put(0, &it.name, "of the first");
    }
    world_after(&world, 0);
    start(&world, 0, How::default(), true);
    let there = world.there();
    assert_eq!(world.pcs[0].here().digest(), there);
    world.put_copy_back(0);
    assert_eq!(asked(&world, 0).question, Question::Choose);
    assert_eq!(world.there(), there);
}

/// The upload was cut after a new save, which another PC has deleted since.
#[test]
fn a_save_deleted_elsewhere_after_a_cut_upload_stays_deleted() {
    let dir = tempfile::tempdir().unwrap();
    let mut world = two_pcs(dir.path());
    start(&world, 0, How::default(), true);
    world.put(0, "a new one", "first");
    world.clouds[0].fault.set(Fault::CutAfter(1));
    world_after(&world, 0);
    world.clouds[0].fault.set(Fault::None);
    let (_, asked) = world.before(1, 0, None).unwrap();
    assert_eq!(asked, []);
    let mut state = world.pcs[1].here();
    state.containers.retain(|it| it.name != "a new one");
    world.pcs[1].save(state, &BTreeMap::new());
    world_after(&world, 1);
    let there = world.there();
    let (_, asked) = world.before(0, 0, None).unwrap();
    assert_eq!(asked, []);
    assert_eq!(world.there(), there);
    assert_eq!(world.pcs[0].here().digest(), there);
}

#[test]
fn an_empty_folder_of_another_account_is_not_downloaded_into() {
    let dir = tempfile::tempdir().unwrap();
    let world = two_pcs(dir.path());
    let old = world.pcs[1].leaf();
    std::fs::remove_dir_all(&old).unwrap();
    let scid = Guid::parse(SCID).unwrap();
    let other = old.with_file_name(leaf_name(5, scid));
    std::fs::create_dir(&other).unwrap();
    let (_, events) = start(&world, 1, How::default(), true);
    assert_eq!(events.last(), Some(&Event::Local { why: "other-owner" }));
    assert_eq!(std::fs::read_dir(&other).unwrap().count(), 0);
}

#[test]
fn a_backup_is_not_put_into_the_folder_of_another_account() {
    let dir = tempfile::tempdir().unwrap();
    let mut world = two_pcs(dir.path());
    world.put(1, "long", "one");
    world_after(&world, 1);
    let site = world.pcs[1].site(0);
    let number = site.backups.all()[0].number;
    let old = world.pcs[1].leaf();
    let scid = Guid::parse(SCID).unwrap();
    std::fs::rename(&old, old.with_file_name(leaf_name(5, scid))).unwrap();
    let before = world.pcs[1].here().digest();
    assert!(site.restore(number).is_err());
    assert_eq!(world.pcs[1].here().digest(), before);
}

#[test]
fn a_download_that_was_cut_goes_on_from_there() {
    let dir = tempfile::tempdir().unwrap();
    let mut world = two_pcs(dir.path());
    for name in ["one", "two", "three"] {
        world.put(0, name, name);
    }
    world_after(&world, 0);
    world.clouds[0].fault.set(Fault::CutAfter(2));
    start(&world, 1, How::default(), true);
    world.clouds[0].fault.set(Fault::None);
    let work = world.pcs[1].site(0).dir.join("work");
    assert_eq!(std::fs::read_dir(work.join("new")).unwrap().count(), 2);
    let (_, events) = start(&world, 1, How::default(), true);
    assert!(matches!(events.last(), Some(Event::Synced { .. })));
    assert!(!work.exists());
}

/// Somebody deleted them all on another device. That is a question, and not the
/// end of syncing.
#[test]
fn a_cloud_that_lost_all_its_saves_is_a_question() {
    let dir = tempfile::tempdir().unwrap();
    for choice in [Answer::UsePc, Answer::UseCloud] {
        let world = two_pcs(&dir.path().join(choice.as_str()));
        let here = world.pcs[1].here().digest();
        *world.clouds[0].state.borrow_mut() = State::default();
        let asked = asked(&world, 1);
        assert_eq!((asked.question, asked.there), (Question::Choose, None));
        assert_eq!(world.pcs[1].here().digest(), here);
        answer(&world, 1, choice);
        assert_eq!(world.pcs[1].here().digest(), world.there());
        match choice {
            Answer::UsePc => assert_eq!(world.there(), here),
            _ => assert!(world.pcs[1].backups().contains(&here)),
        }
    }
}

/// "Synced" is only said once the cloud was read.
#[test]
fn an_unchanged_save_is_synced_only_if_it_was_compared() {
    let dir = tempfile::tempdir().unwrap();
    let mut world = two_pcs(dir.path());
    let session = start_offline(&world, 1);
    let last = world.after(1, 0, Some(session), None);
    let why = "not-compared";
    assert_eq!(last, Some(Event::Local { why }));
    assert_eq!(world.pcs[1].site(0).status().why, None);

    // A connection by the end, and a newer save there.
    let session = start_offline(&world, 1);
    world.clouds[0].is_offline.set(false);
    world.put(0, "long", "one");
    world_after(&world, 0);
    let last = world.after(1, 0, Some(session), None);
    let why = "next-start";
    assert_eq!(last, Some(Event::Waiting { why }));
    assert_eq!(world.pcs[1].site(0).status().why, Some(why));
    let (_, asked) = world.before(1, 0, None).unwrap();
    assert_eq!(asked, []);
    assert_eq!(world.pcs[1].here().digest(), world.there());
    assert_eq!(world.pcs[1].site(0).status().why, None);
}
