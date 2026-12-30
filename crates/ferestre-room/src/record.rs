//! What a kept game depends on outside its room, and whether that is still so.
//!
//! What counts is what is in the files, not a version number: an update that does
//! not touch what the game has does not touch the game. A file that has the same
//! size, number and times as before is taken for the same, as nothing can set the
//! time of the last change; any other is read. If there is any doubt the game is
//! not resumed: it would go on with memory that does not fit, or write over newer
//! progress.

use crate::kept::Kept;
use crate::survey::Survey;
use anyhow::{ensure, Context, Result};
use ring::digest;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::Read;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Of all that a save consists of: the record, the file, and what CRIU writes. A
/// save of another one is not used.
pub const FORMAT: u32 = 1;
/// The game's files up to this size are read to know them again. Of larger ones
/// only those that it has open are.
const READ_UP_TO: u64 = 16 << 20;
/// The same for the prefix, where saved progress is.
const READ_SAVES_UP_TO: u64 = 256 << 20;
const READERS: usize = 4;
/// Below the prefix: where a player's own files are, and with them what games save.
const PLAYERS: &str = "pfx/drive_c/users";
/// So much is looked after where links there lead to. More is somebody's whole disk.
const LINKED_FILES: usize = 20_000;
const LINKED_BYTES: u64 = 4 << 30;
/// File systems whose files can get other numbers each time that they are mounted, and which
/// may not know when a file was changed: exFAT, FAT, FUSE, and what other computers and the
/// host of a virtual machine share.
const NUMBERS_ANEW: [i64; 6] = [
    0x2011_bab0,
    libc::MSDOS_SUPER_MAGIC,
    0x6573_5546,
    0xff53_4d42,
    0xfe53_4d42,
    0x0102_1997,
];

/// A SHA-256.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub struct Hash([u8; 32]);

impl Hash {
    pub fn of(from: &mut impl Read) -> std::io::Result<Hash> {
        let mut context = digest::Context::new(&digest::SHA256);
        let mut piece = vec![0; 256 << 10];
        loop {
            match from.read(&mut piece)? {
                0 => break,
                size => context.update(&piece[..size]),
            }
        }
        Ok(Hash(
            context.finish().as_ref().try_into().expect("32 bytes"),
        ))
    }

    pub fn parse(text: &str) -> Option<Hash> {
        let mut bytes = [0; 32];
        if text.len() != 64 || !text.is_ascii() {
            return None;
        }
        for (i, byte) in bytes.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&text[2 * i..2 * i + 2], 16).ok()?;
        }
        Some(Hash(bytes))
    }
}

impl std::fmt::Display for Hash {
    fn fmt(&self, out: &mut std::fmt::Formatter) -> std::fmt::Result {
        self.0.iter().try_for_each(|byte| write!(out, "{byte:02x}"))
    }
}

impl Serialize for Hash {
    fn serialize<S: serde::Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        to.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Hash {
    fn deserialize<D: serde::Deserializer<'de>>(from: D) -> Result<Hash, D::Error> {
        let text = String::deserialize(from)?;
        Hash::parse(&text).ok_or_else(|| serde::de::Error::custom("no hash"))
    }
}

/// Whose a file is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Part {
    Game,
    /// The Wine prefix, with the progress that the game has saved.
    Saves,
    Runtime,
    System,
    /// One that the game writes to in the user's cache folder, as other programs do: the
    /// shaders of Mesa. The game goes on with a copy of its own.
    Cache,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    part: Part,
    /// The game has it open.
    #[serde(default)]
    pub open: bool,
    /// It is where a link of the prefix leads to.
    #[serde(default)]
    linked: bool,
    pub size: u64,
    mode: u32,
    number: u64,
    modified: (i64, i64),
    changed: (i64, i64),
    pub hash: Option<Hash>,
    /// Where it leads, if it is a link.
    pub link: Option<PathBuf>,
}

impl Entry {
    /// Whether the game may write to a copy of it.
    pub fn is_cache(&self) -> bool {
        self.part == Part::Cache
    }

    /// The file as it is now, read if it is not larger than `read_up_to`.
    pub fn of(path: &Path, read_up_to: u64) -> Result<Entry> {
        let now = path.symlink_metadata()?;
        let mut entry = Entry {
            part: Part::System,
            open: false,
            linked: false,
            size: now.len(),
            mode: now.mode(),
            number: now.ino(),
            modified: (now.mtime(), now.mtime_nsec()),
            changed: (now.ctime(), now.ctime_nsec()),
            hash: None,
            link: None,
        };
        if now.is_symlink() {
            entry.link = Some(std::fs::read_link(path)?);
        } else if now.is_file() && now.len() <= read_up_to {
            entry.hash = Some(Hash::of(&mut File::open(path)?)?);
        }
        Ok(entry)
    }

    /// Whether it is a program.
    pub fn runs(&self) -> bool {
        self.mode & 0o111 != 0
    }

    pub(crate) fn permissions(&self) -> u32 {
        self.mode & 0o777
    }

    /// Whether nothing has written to `path`, or put another file there.
    pub(crate) fn is_untouched(&self, path: &Path) -> bool {
        let as_it_is = Entry::of(path, 0);
        as_it_is.is_ok_and(|now| self.id() == now.id() && self.link == now.link)
    }

    fn id(&self) -> impl PartialEq {
        (
            self.number,
            self.size,
            self.mode,
            self.modified,
            self.changed,
        )
    }

    /// Whether `path` is still what it was. In doubt it is not.
    fn is_still(&self, path: &Path) -> bool {
        let Ok(now) = Entry::of(path, 0) else {
            return false;
        };
        if self.link.is_some() || now.link.is_some() {
            return self.link == now.link;
        }
        if self.size != now.size || self.runs() != now.runs() {
            return false;
        }
        // CRIU opens an open file again only with the permissions that it had.
        if self.open && self.mode != now.mode {
            return false;
        }
        if self.id() == now.id() {
            return true;
        }
        match self.hash {
            Some(hash) => File::open(path)
                .and_then(|mut file| Hash::of(&mut file))
                .is_ok_and(|now| now == hash),
            None => self.modified == now.modified && gives_new_numbers(path),
        }
    }
}

fn gives_new_numbers(path: &Path) -> bool {
    let Ok(path) = crate::sys::c(path) else {
        return false;
    };
    // Safety: the call only writes to `info`.
    unsafe {
        let mut info: libc::statfs = std::mem::zeroed();
        libc::statfs(path.as_ptr(), &mut info) == 0 && NUMBERS_ANEW.contains(&info.f_type)
    }
}

/// Which game it is.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct About {
    /// The launch's, which also names the save.
    pub id: String,
    pub product_id: String,
    pub name: String,
    #[serde(default)]
    pub player: Option<String>,
    pub prefix: PathBuf,
    pub game: PathBuf,
    pub runtime: PathBuf,
    /// In Unix seconds.
    pub suspended_at: u64,
}

/// The computer that a game was kept on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Computer {
    user: u32,
    processor: String,
    /// What it can do: a program asks for that once, when it starts.
    features: BTreeSet<String>,
    /// By the names of their devices.
    cards: BTreeMap<String, String>,
}

impl Computer {
    pub fn this() -> Computer {
        let info = std::fs::read_to_string("/proc/cpuinfo").unwrap_or_default();
        // Safety: it only returns a number.
        let user = unsafe { libc::getuid() };
        Computer {
            user,
            cards: cards(Path::new("/sys/class/drm")),
            ..Computer::from_cpuinfo(&info)
        }
    }

    fn from_cpuinfo(info: &str) -> Computer {
        let value = |name: &str| {
            let line = info.lines().find(|line| line.starts_with(name));
            line.and_then(|line| Some(line.split_once(':')?.1.trim()))
                .unwrap_or_default()
        };
        let names = [
            "vendor_id",
            "cpu family",
            "model\t",
            "model name",
            "stepping",
        ];
        Computer {
            user: 0,
            processor: names.map(value).join(" "),
            features: value("flags").split(' ').map(String::from).collect(),
            cards: BTreeMap::new(),
        }
    }

    /// Whether the card of this device is the same one `now`.
    fn has_same_card(&self, now: &Computer, device: &Path) -> bool {
        let name = device.file_name().unwrap_or_default().to_string_lossy();
        match self.cards.get(name.as_ref()) {
            Some(card) => now.cards.get(name.as_ref()) == Some(card),
            // Nobody knows which one that is.
            None => self.cards.values().eq(now.cards.values()),
        }
    }
}

fn cards(drm: &Path) -> BTreeMap<String, String> {
    let mut all = BTreeMap::new();
    for entry in std::fs::read_dir(drm).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        // Not its connectors, such as card1-DP-1.
        if name.contains('-') || !["renderD", "card"].iter().any(|it| name.starts_with(it)) {
            continue;
        }
        let read = |what: &str| {
            let text = std::fs::read_to_string(entry.path().join("device").join(what));
            text.unwrap_or_default().trim().to_string()
        };
        let ids = ["vendor", "device", "subsystem_vendor", "subsystem_device"];
        all.insert(name, ids.map(read).join(" "));
    }
    all
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Record {
    pub format: u32,
    #[serde(flatten)]
    pub about: About,
    pub computer: Computer,
    /// What the state on the graphics card depends on, if there is any.
    pub card: Option<String>,
    /// The devices of the cards that the game has open.
    #[serde(default)]
    pub open_cards: BTreeSet<PathBuf>,
    /// How many bytes of the save go to the card's own memory, and not to the computer's.
    #[serde(default)]
    pub on_card: u64,
    pub controllers: BTreeSet<String>,
}

pub type Files = BTreeMap<PathBuf, Entry>;

/// Why a kept game cannot go on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Why {
    Game(PathBuf),
    Saves(PathBuf),
    /// Of the system or the runtime, and there is no copy.
    System(PathBuf),
    /// Another version of Ferestre kept it.
    Format,
    User,
    Processor,
    OtherCard,
    /// The kernel or the firmware, for a game whose state on the card was kept.
    CardVersions,
    Damaged(String),
    /// Its programs were back, but the graphics card did not take what they had there. It may
    /// after a restart of the computer: the save stays until it has failed again then.
    Card(String),
    /// Everything was right, but its programs did not come back. Whoever brought them may just
    /// have been killed: the save stays once.
    Failed(String),
    /// Nothing is wrong with the save, only with something else just then: what that is, and
    /// what to do.
    NotNow(String),
}

impl Why {
    /// Whether it has nothing to do with the save, and passes. Of what only failed the number
    /// of tries decides: see `Save::is_worth_keeping`.
    pub fn may_pass(&self) -> bool {
        matches!(self, Why::CardVersions | Why::NotNow(_))
    }

    /// For the player, after "It cannot be used, as".
    pub fn how(&self) -> &'static str {
        match self {
            Why::Game(_) => "the game has been changed or updated since",
            Why::Saves(_) => "your saved progress is newer",
            Why::System(_) => {
                "a system update replaced files that it needs, and there is no copy of them"
            }
            Why::Format => "another version of Ferestre suspended the game",
            Why::User => "another user of this computer suspended the game",
            Why::Processor => "the computer had another processor then",
            Why::OtherCard => "the computer had another graphics card then",
            Why::CardVersions => "this Linux version cannot bring the game's graphics back",
            Why::Damaged(_) => "it is damaged",
            Why::Card(_) => "the graphics card did not take back what the game had there",
            Why::Failed(_) => "this system could not put the game's programs back",
            Why::NotNow(_) => "it could not be brought back just then",
        }
    }

    /// For the player.
    pub fn text(&self) -> String {
        match self {
            Why::Game(_) => "The game has been changed or updated since it was suspended.".into(),
            Why::Saves(_) => "Your saved progress is newer than this suspended game.".into(),
            Why::System(_) => {
                "A system update replaced files that this suspended game needs, and there is no \
                 copy of them."
                    .into()
            }
            Why::Format => "Another version of Ferestre suspended this game.".into(),
            Why::User => "Another user of this computer suspended this game.".into(),
            Why::Processor => "This game was suspended with another processor.".into(),
            Why::OtherCard => "This game was suspended with another graphics card.".into(),
            Why::CardVersions => {
                "This Linux version cannot bring the game's graphics back. Start the previous \
                 version once."
                    .into()
            }
            Why::Damaged(_) => "What was kept of this suspended game is damaged.".into(),
            Why::Card(_) => "The graphics card did not take back what the game had there.".into(),
            Why::Failed(_) => "This suspended game could not be brought back.".into(),
            Why::NotNow(what) => what.clone(),
        }
    }

    /// What it was, for the log.
    pub fn detail(&self) -> Option<String> {
        match self {
            Why::Game(path) | Why::Saves(path) | Why::System(path) => {
                Some(path.display().to_string())
            }
            Why::Damaged(what) | Why::Card(what) | Why::Failed(what) => Some(what.clone()),
            _ => None,
        }
    }
}

/// What to say of a save that stays although a try to bring it back has failed.
pub const ONCE_MORE: &str = "It is all still on the disk. Try once more. If it fails again, the \
                             game starts from its last save.";
pub const AFTER_A_RESTART: &str =
    "It is all still on the disk. Restart the computer, then try once more. If it fails again, \
     the game starts from its last save.";

/// What to say of a controller that was there and is not now.
pub const CONTROLLER: &str = "Connect the controller you used before you resume.";

/// Whether `path` is gone with all that was beside it, as on a drive that is not mounted.
fn is_away(path: &Path) -> bool {
    let beside = path.parent().and_then(|it| std::fs::read_dir(it).ok());
    !path.exists() && beside.is_none_or(|mut it| it.next().is_none())
}

/// Whether a file comes and goes beside a game without meaning anything.
fn is_nothing(path: &Path) -> bool {
    path.extension().is_some_and(|it| it == "lock")
}

fn cache_folder() -> Option<PathBuf> {
    let folder = |name: &str| std::env::var_os(name).filter(|it| !it.is_empty());
    let own = folder("XDG_CACHE_HOME").map(PathBuf::from);
    own.or_else(|| Some(PathBuf::from(folder("HOME")?).join(".cache")))
}

/// Every file and link below `dir`.
fn walk(dir: &Path, to: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() {
            walk(&entry.path(), to)?;
        } else if (kind.is_file() || kind.is_symlink()) && !is_nothing(&entry.path()) {
            to.push(entry.path());
        }
    }
    Ok(())
}

/// The same for the prefix, with what links in the player's folders lead to: many keep their
/// saved games elsewhere and have only a link there. Those files have their real names, and
/// are returned too.
fn walk_prefix(prefix: &Path, to: &mut Vec<PathBuf>) -> Result<BTreeSet<PathBuf>> {
    walk(prefix, to)?;
    let players = Path::new(PLAYERS);
    // Links in a folder, and where they are in the prefix.
    let links = |from: &[PathBuf], folder: &Path, inside: &Path| -> Vec<(PathBuf, PathBuf)> {
        let links = from.iter().filter(|path| path.is_symlink());
        let named = links.filter_map(|link| {
            let inside = inside.join(link.strip_prefix(folder).ok()?);
            Some((link.clone(), inside))
        });
        named
            .filter(|(_, inside)| inside.starts_with(players) || players.starts_with(inside))
            .collect()
    };
    let mut open = links(to, prefix, Path::new(""));
    let own = prefix.canonicalize()?;
    let mut walked = vec![own.clone()];
    let mut linked = BTreeSet::new();
    let mut bytes = 0;
    while let Some((link, inside)) = open.pop() {
        let Ok(real) = link.canonicalize() else {
            continue;
        };
        if walked.iter().any(|folder| real.starts_with(folder)) {
            continue;
        }
        let mut found = Vec::new();
        if real.is_dir() {
            ensure!(!own.starts_with(&real), too_much(&real));
            walk(&real, &mut found)?;
            open.extend(links(&found, &real, &inside));
            walked.push(real.clone());
        } else if real.is_file() {
            found.push(real.clone());
        }
        let sizes = found.iter().filter_map(|it| it.symlink_metadata().ok());
        bytes += sizes.map(|it| it.len()).sum::<u64>();
        linked.extend(found);
        let is_little = linked.len() <= LINKED_FILES && bytes <= LINKED_BYTES;
        ensure!(is_little, too_much(&real));
    }
    to.extend(linked.iter().cloned());
    Ok(linked)
}

pub(crate) const TOO_MUCH: &str =
    "which has too much in it to be sure after a restart that no saved progress there is newer.";

fn too_much(folder: &Path) -> String {
    format!(
        "Its Windows folders have a link to {}, {TOO_MUCH}",
        folder.display()
    )
}

/// Do `work` for all of these on some threads.
fn each<T: Sync, R: Send>(all: &[T], work: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let next = Mutex::new(all.iter().enumerate());
    let mut done: Vec<(usize, R)> = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..READERS)
            .map(|_| {
                scope.spawn(|| {
                    let mut done = Vec::new();
                    loop {
                        let it = next.lock().expect("nobody panics with it").next();
                        let Some((i, it)) = it else { return done };
                        done.push((i, work(it)));
                    }
                })
            })
            .collect();
        let all = threads
            .into_iter()
            .flat_map(|it| it.join().unwrap_or_default());
        all.collect()
    });
    done.sort_by_key(|(i, _)| *i);
    done.into_iter().map(|(_, it)| it).collect()
}

/// All files that the game depends on, as they are now. The room's own files are
/// not among them. `root` is the room's root folder. What is still as it was in
/// `before` is not read again.
pub fn files(about: &About, survey: &Survey, root: &Path, before: &Files) -> Result<Files> {
    let mut parts: BTreeMap<PathBuf, Part> = BTreeMap::new();
    let mut linked = BTreeSet::new();
    for (dir, part) in [
        (&about.runtime, Part::Runtime),
        (&about.prefix, Part::Saves),
        (&about.game, Part::Game),
    ] {
        let mut all = Vec::new();
        match part {
            Part::Saves => walk_prefix(dir, &mut all).map(|it| linked = it),
            _ => walk(dir, &mut all).map_err(Into::into),
        }
        .with_context(|| format!("reading {}", dir.display()))?;
        parts.extend(all.into_iter().map(|path| (path, part)));
    }
    let cache = cache_folder();
    for (path, writes) in &survey.files {
        // One that it writes to elsewhere must be the same, as its progress.
        let part = match writes {
            true if cache.as_ref().is_some_and(|it| path.starts_with(it)) => Part::Cache,
            true => Part::Saves,
            false => Part::System,
        };
        parts.entry(path.clone()).or_insert(part);
    }
    for path in &survey.later {
        parts.entry(path.clone()).or_insert(Part::System);
    }
    let parts: Vec<(PathBuf, Part)> = parts.into_iter().collect();
    let read = each(&parts, |(path, part)| {
        let open = survey.files.contains_key(path);
        let up_to = match part {
            _ if open => u64::MAX,
            Part::Game => READ_UP_TO,
            Part::Saves => READ_SAVES_UP_TO,
            Part::Runtime | Part::System | Part::Cache => u64::MAX,
        };
        // As the room sees it: that may be an older one.
        let seen = root.join(path.strip_prefix("/").unwrap_or(path));
        let known = before.get(path).filter(|it| it.is_untouched(&seen));
        let known = known.filter(|it| it.open || !open).cloned();
        match known.map_or_else(|| Entry::of(&seen, up_to), Ok) {
            Ok(entry) => Ok(Some((
                path.clone(),
                Entry {
                    part: *part,
                    open,
                    linked: linked.contains(path),
                    ..entry
                },
            ))),
            // Nothing that is there: a library may name one that is not.
            Err(_) if *part == Part::System && !open => Ok(None),
            Err(error) => Err(error.context(format!("reading {}", path.display()))),
        }
    });
    let read: Result<Vec<_>> = read.into_iter().collect();
    Ok(read?.into_iter().flatten().collect())
}

/// Have a copy of everything that may be replaced under the game.
pub fn keep(files: &mut Files, kept: &Kept, root: &Path) -> Result<()> {
    let seen = |path: &Path| root.join(path.strip_prefix("/").unwrap_or(path));
    // Other programs write to these all the time, so what counts is the copy.
    for (path, entry) in files.iter_mut().filter(|(_, entry)| entry.is_cache()) {
        (entry.size, entry.hash) = kept.keep_as_it_is(&seen(path), entry)?;
    }
    let files = &*files;
    // Each content once.
    let all: BTreeMap<_, _> = replaceable(files)
        .map(|(path, entry)| ((entry.hash, entry.permissions()), (path, entry)))
        .collect();
    let all: Vec<_> = all.into_values().collect();
    let kept = each(&all, |(path, entry)| kept.keep(&seen(path), entry));
    kept.into_iter().collect()
}

/// How many bytes [`keep`] would still have to copy.
pub fn to_keep(files: &Files, kept: &Kept) -> u64 {
    let new = replaceable(files).filter(|(_, entry)| !kept.has(entry));
    new.map(|(_, entry)| entry.size).sum()
}

fn replaceable(files: &Files) -> impl Iterator<Item = (&PathBuf, &Entry)> {
    files.iter().filter(|(_, entry)| {
        !matches!(entry.part, Part::Game | Part::Saves) && entry.link.is_none()
    })
}

/// Read every copy that these need from the disk, while it `goes_on`.
pub(crate) fn check_kept(
    files: &Files,
    kept: &Kept,
    goes_on: impl Fn() -> bool + Sync,
) -> Result<()> {
    let all: BTreeMap<_, _> = replaceable(files)
        .map(|(_, entry)| ((entry.hash, entry.permissions()), entry))
        .collect();
    let all: Vec<_> = all.into_values().collect();
    let checked = each(&all, |entry| {
        ensure!(goes_on(), "it was not read to the end");
        kept.check_on_disk(entry)
    });
    checked.into_iter().collect()
}

/// The hashes of all files that a save needs a copy of.
pub fn wanted(files: &Files) -> impl Iterator<Item = Hash> + '_ {
    replaceable(files).filter_map(|(_, entry)| entry.hash)
}

/// What to do so that the game finds everything as it was.
#[derive(Debug, Default)]
pub struct Ready {
    /// Files to show it in place of those that are there.
    pub old: Files,
    /// Folders that are elsewhere now: where they were, and where they are.
    pub moved: Vec<(PathBuf, PathBuf)>,
}

impl Record {
    pub fn new(about: About, survey: &Survey, card: Option<String>) -> Record {
        Record {
            format: FORMAT,
            about,
            computer: Computer::this(),
            card,
            open_cards: survey.card.clone(),
            on_card: 0,
            controllers: survey.controllers.clone(),
        }
    }

    /// What can be told without looking at the files.
    pub fn check(&self, now: &Computer, card: &str) -> Result<(), Why> {
        let was = &self.computer;
        if self.format != FORMAT {
            return Err(Why::Format);
        }
        if was.user != now.user {
            return Err(Why::User);
        }
        if was.processor != now.processor || !was.features.is_subset(&now.features) {
            return Err(Why::Processor);
        }
        if !(self.open_cards.iter()).all(|device| was.has_same_card(now, device)) {
            return Err(Why::OtherCard);
        }
        if self.card.as_deref().is_some_and(|was| was != card) {
            return Err(Why::CardVersions);
        }
        Ok(())
    }

    /// Whether everything is there as it was, or can be shown to the game so.
    /// `about` says where its folders are now.
    pub fn check_files(&self, files: &Files, about: &About, kept: &Kept) -> Result<Ready, Why> {
        let mut ready = Ready::default();
        for (was, is) in [
            (&self.about.prefix, &about.prefix),
            (&self.about.game, &about.game),
        ] {
            if was != is {
                ready.moved.push((was.clone(), is.clone()));
            }
        }
        // The innermost folder counts, as the game may be in the prefix.
        ready.moved.sort_by_key(|(was, _)| was.components().count());
        let now_at = |path: &Path| {
            let mut moved = ready.moved.iter().rev();
            moved
                .find_map(|(was, is)| Some(is.join(path.strip_prefix(was).ok()?)))
                .unwrap_or_else(|| path.to_path_buf())
        };
        let all: Vec<_> = files.iter().collect();
        let same = each(&all, |(path, entry)| {
            is_nothing(path) || entry.is_still(&now_at(path))
        });
        let mut old = Files::new();
        let mut wrong: Vec<Why> = Vec::new();
        for ((path, entry), same) in all.iter().zip(same) {
            if same {
                continue;
            }
            let path = (*path).clone();
            match entry.part {
                Part::Game => wrong.push(Why::Game(path)),
                Part::Saves if entry.linked && is_away(&path) => {
                    let folder = path.parent().unwrap_or(&path).display();
                    wrong.push(Why::NotNow(format!(
                        "The folder with its saved progress, {folder}, is not there. Is its \
                         drive connected?"
                    )));
                }
                Part::Saves => wrong.push(Why::Saves(path)),
                _ if entry.link.is_some() || kept.has(entry) => {
                    old.insert(path, (*entry).clone());
                }
                _ => wrong.push(Why::System(path)),
            }
        }
        for (was, part) in [
            (&self.about.game, Part::Game),
            (&self.about.prefix, Part::Saves),
        ] {
            let is = now_at(was);
            let mut there = Vec::new();
            // One that cannot be read is not as it was.
            match part {
                Part::Game => drop(walk(&is, &mut there)),
                _ if walk_prefix(&is, &mut there).is_err() => wrong.push(Why::Saves(is.clone())),
                _ => {}
            }
            for path in there {
                let was = was.join(path.strip_prefix(&is).unwrap_or(&path));
                if !files.contains_key(&was) {
                    wrong.push(match part {
                        Part::Game => Why::Game(path),
                        _ => Why::Saves(path),
                    });
                }
            }
        }
        // An update of the game explains the rest, and newer progress the system.
        wrong.sort_by_key(|why| match why {
            Why::Game(_) => 0,
            Why::Saves(_) => 1,
            // Only if nothing else speaks against it.
            Why::NotNow(_) => 3,
            _ => 2,
        });
        ready.old = old;
        wrong.into_iter().next().map_or(Ok(ready), Err)
    }

    /// The controllers that were used and are not there.
    pub fn missing_controllers(&self, now: &BTreeSet<String>) -> Vec<String> {
        self.controllers.difference(now).cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, SystemTime};

    struct Lab {
        dir: tempfile::TempDir,
        record: Record,
        files: Files,
    }

    /// A game with its prefix, a runtime and a system, all kept.
    fn lab() -> Lab {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        for (name, content) in [
            ("game/game.exe", "game 1"),
            ("game/data/big.pak", "data"),
            ("prefix/pfx/user.reg", "registry"),
            ("prefix/pfx/drive_c/save.dat", "level 3"),
            ("runtime/lib/ntdll.so", "wine 11"),
            ("system/libc.so.6", "glibc 2.44"),
            ("system/libgallium-26.2.so", "mesa 26.2"),
            ("system/cache", "cache"),
        ] {
            std::fs::create_dir_all(at(name).parent().unwrap()).unwrap();
            std::fs::write(at(name), content).unwrap();
        }
        std::os::unix::fs::symlink("libgallium-26.2.so", at("system/libgallium.so")).unwrap();
        let about = About {
            id: "0123456789abcdef".into(),
            product_id: "LOCAL-1".into(),
            name: "A game".into(),
            player: None,
            prefix: at("prefix"),
            game: at("game"),
            runtime: at("runtime"),
            suspended_at: 1,
        };
        let mut survey = Survey::default();
        survey.files.insert(at("system/libc.so.6"), false);
        survey.files.insert(at("system/libgallium-26.2.so"), false);
        survey.later.insert(at("system/libgallium.so"));
        survey.later.insert(at("system/cache"));
        survey.later.insert(at("system/not-there"));
        survey.controllers.insert("A pad".into());
        let mut files = files(&about, &survey, Path::new("/"), &Files::new()).unwrap();
        assert_eq!(files.len(), 9);
        let kept = Kept::of(dir.path());
        assert!(to_keep(&files, &kept) > 0);
        keep(&mut files, &kept, Path::new("/")).unwrap();
        assert_eq!(to_keep(&files, &kept), 0);
        let record = Record::new(about, &survey, None);
        Lab { dir, record, files }
    }

    impl Lab {
        fn look_again(&mut self) {
            let about = &self.record.about;
            self.files = files(about, &Survey::default(), Path::new("/"), &Files::new()).unwrap();
        }

        fn at(&self, name: &str) -> PathBuf {
            self.dir.path().join(name)
        }

        /// Another content of the same size where there was one, with the old time
        /// set again: as sly as a change can be.
        fn change(&self, name: &str) {
            let path = self.at(name);
            let was = path.metadata().unwrap().modified().unwrap();
            let mut content = std::fs::read(&path).unwrap();
            *content.last_mut().unwrap() ^= 1;
            std::fs::write(&path, content).unwrap();
            File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(was)
                .unwrap();
        }

        fn check(&self) -> Result<Ready, Why> {
            let kept = Kept::of(self.dir.path());
            self.record
                .check_files(&self.files, &self.record.about, &kept)
        }
    }

    #[test]
    fn nothing_has_changed() {
        let lab = lab();
        let ready = lab.check().unwrap();
        assert!(ready.old.is_empty() && ready.moved.is_empty());
        assert_eq!(lab.record.check(&Computer::this(), ""), Ok(()));
    }

    #[test]
    fn a_file_that_was_only_written_again_is_the_same() {
        let lab = lab();
        for name in ["game/game.exe", "prefix/pfx/user.reg", "system/libc.so.6"] {
            let content = std::fs::read(lab.at(name)).unwrap();
            std::fs::remove_file(lab.at(name)).unwrap();
            std::fs::write(lab.at(name), content).unwrap();
        }
        std::fs::write(lab.at("prefix/ferestre.lock"), "").unwrap();
        assert!(lab.check().unwrap().old.is_empty());
    }

    #[test]
    fn row_1_a_game_that_was_updated_repaired_or_modded_is_not_resumed() {
        let updated = lab();
        updated.change("game/data/big.pak");
        assert!(matches!(updated.check(), Err(Why::Game(_))));
        let modded = lab();
        std::fs::write(modded.at("game/mod.dll"), "mod").unwrap();
        assert!(matches!(modded.check(), Err(Why::Game(_))));
        let gone = lab();
        std::fs::remove_file(gone.at("game/data/big.pak")).unwrap();
        assert!(matches!(gone.check(), Err(Why::Game(_))));
    }

    #[test]
    fn row_2_newer_progress_is_never_written_over() {
        let newer = lab();
        newer.change("prefix/pfx/drive_c/save.dat");
        let why = newer.check().unwrap_err();
        assert!(matches!(why, Why::Saves(_)));
        assert!(why.text().contains("newer than this suspended game"));
        let another = lab();
        std::fs::write(another.at("prefix/pfx/drive_c/save2.dat"), "level 4").unwrap();
        assert!(matches!(another.check(), Err(Why::Saves(_))));
    }

    /// Files outside of the prefix, to which only a link in it leads.
    fn linked(name: &str) -> Lab {
        let mut lab = lab();
        let users = lab.at("prefix").join(PLAYERS).join("steamuser");
        std::fs::create_dir_all(&users).unwrap();
        std::fs::create_dir_all(lab.at("sync/deep")).unwrap();
        for file in ["a.sav", "deep/b.sav"] {
            std::fs::write(lab.at("sync").join(file), "level 3").unwrap();
        }
        let link = |to: PathBuf, at: PathBuf| std::os::unix::fs::symlink(to, at).unwrap();
        // It leads to itself, and to the prefix, which is no end.
        link(lab.at("sync"), lab.at("sync/again"));
        link(users.clone(), lab.at("sync/back"));
        link(lab.at(name), users.join("Saved Games"));
        // What Wine has for the whole disk is not the player's.
        std::fs::create_dir_all(lab.at("prefix/pfx/dosdevices")).unwrap();
        link("/".into(), lab.at("prefix/pfx/dosdevices/z:"));
        lab.look_again();
        lab
    }

    #[test]
    fn newer_progress_where_a_link_leads_is_seen_too() {
        assert!(linked("sync").check().is_ok());
        let newer = linked("sync");
        newer.change("sync/deep/b.sav");
        assert!(matches!(newer.check(), Err(Why::Saves(_))));
        let another = linked("sync");
        std::fs::write(another.at("sync/c.sav"), "level 4").unwrap();
        assert!(matches!(another.check(), Err(Why::Saves(_))));
        let one = linked("sync/a.sav");
        std::fs::write(one.at("sync/c.sav"), "another game's").unwrap();
        assert!(one.check().is_ok());
        one.change("sync/a.sav");
        assert!(matches!(one.check(), Err(Why::Saves(_))));
    }

    #[test]
    fn a_prefix_that_is_only_a_link_is_looked_after() {
        let mut lab = lab();
        std::fs::rename(lab.at("prefix/pfx"), lab.at("real")).unwrap();
        std::os::unix::fs::symlink(lab.at("real"), lab.at("prefix/pfx")).unwrap();
        lab.look_again();
        assert!(lab.check().is_ok());
        lab.change("real/drive_c/save.dat");
        assert!(matches!(lab.check(), Err(Why::Saves(_))));
    }

    #[test]
    fn progress_on_a_drive_that_is_not_there_waits_for_it() {
        let lab = linked("sync");
        std::fs::rename(lab.at("sync"), lab.at("drive")).unwrap();
        std::fs::create_dir(lab.at("sync")).unwrap();
        let why = lab.check().unwrap_err();
        assert!(why.may_pass(), "{why:?}");
        assert!(why.text().contains("Is its drive connected?"));
        // Newer progress elsewhere does not pass.
        lab.change("prefix/pfx/user.reg");
        assert!(matches!(lab.check(), Err(Why::Saves(_))));
    }

    #[test]
    fn a_link_to_everything_is_refused_in_words() {
        let lab = lab();
        let users = lab.at("prefix").join(PLAYERS);
        std::fs::create_dir_all(&users).unwrap();
        std::os::unix::fs::symlink(lab.dir.path(), users.join("all")).unwrap();
        let about = &lab.record.about;
        let error = files(about, &Survey::default(), Path::new("/"), &Files::new()).unwrap_err();
        assert!(error.root_cause().to_string().contains("too much"));
    }

    /// `FERESTRE_TEST_EXFAT` is a folder on such a drive, which a test cannot make itself.
    #[test]
    fn a_large_file_that_only_has_another_number_is_the_same_on_exfat() {
        for (folder, is_same) in [
            (Some(std::env::temp_dir()), false),
            (
                std::env::var_os("FERESTRE_TEST_EXFAT").map(PathBuf::from),
                true,
            ),
        ] {
            let Some(folder) = folder else {
                println!("not tried: no exFAT drive");
                continue;
            };
            let folder = tempfile::tempdir_in(folder).unwrap();
            let path = folder.path().join("big.pak");
            std::fs::write(&path, "data").unwrap();
            let mut entry = Entry::of(&path, 0).unwrap();
            assert!(entry.is_still(&path));
            entry.number += 1;
            assert_eq!(entry.is_still(&path), is_same, "{}", path.display());
            entry.modified.0 += 2;
            assert!(!entry.is_still(&path));
        }
    }

    #[test]
    fn a_cache_that_others_have_written_to_is_shown_as_it_was() {
        let mut lab = lab();
        let path = lab.at("system/cache");
        lab.files.get_mut(&path).unwrap().part = Part::Cache;
        // While it is kept, and after that.
        lab.change("system/cache");
        keep(&mut lab.files, &Kept::of(lab.dir.path()), Path::new("/")).unwrap();
        lab.change("system/cache");
        let ready = lab.check().unwrap();
        assert!(ready.old[&path].is_cache());
        std::fs::remove_file(&path).unwrap();
        assert_eq!(lab.check().unwrap().old.len(), 1);
    }

    #[test]
    fn row_3_an_updated_system_library_is_shown_as_it_was() {
        let lab = lab();
        std::fs::write(lab.at("system/libc.so.6"), "glibc 2.45").unwrap();
        let ready = lab.check().unwrap();
        assert_eq!(
            ready.old.keys().collect::<Vec<_>>(),
            [&lab.at("system/libc.so.6")]
        );
        // Without the copy it is too late.
        std::fs::remove_dir_all(lab.at("kept")).unwrap();
        assert!(matches!(lab.check(), Err(Why::System(_))));
    }

    #[test]
    fn row_4_an_updated_mesa_is_shown_as_it_was_under_its_old_names() {
        let lab = lab();
        std::fs::remove_file(lab.at("system/libgallium-26.2.so")).unwrap();
        std::fs::write(lab.at("system/libgallium-26.3.so"), "mesa 26.3").unwrap();
        std::fs::remove_file(lab.at("system/libgallium.so")).unwrap();
        let link = lab.at("system/libgallium.so");
        std::os::unix::fs::symlink("libgallium-26.3.so", &link).unwrap();
        let ready = lab.check().unwrap();
        assert_eq!(ready.old.len(), 2);
        assert_eq!(ready.old[&link].link, Some("libgallium-26.2.so".into()));
    }

    #[test]
    fn rows_5_and_6_a_new_kernel_or_firmware_matters_only_for_what_is_on_the_card() {
        let mut record = lab().record;
        let now = Computer::this();
        assert_eq!(record.check(&now, "Linux 7.4"), Ok(()));
        record.card = Some("Linux 7.3".into());
        assert_eq!(record.check(&now, "Linux 7.4"), Err(Why::CardVersions));
        assert_eq!(record.check(&now, "Linux 7.3"), Ok(()));
    }

    #[test]
    fn row_7_a_runtime_that_was_updated_or_deleted_is_shown_as_it_was() {
        let lab = lab();
        lab.change("runtime/lib/ntdll.so");
        assert_eq!(lab.check().unwrap().old.len(), 1);
        std::fs::remove_dir_all(lab.at("runtime")).unwrap();
        assert_eq!(lab.check().unwrap().old.len(), 1);
    }

    #[test]
    fn row_8_a_save_of_another_format_is_not_used() {
        let mut record = lab().record;
        record.format += 1;
        assert_eq!(record.check(&Computer::this(), ""), Err(Why::Format));
    }

    #[test]
    fn row_9_another_processor_or_card_ends_it() {
        let record = lab().record;
        let mut other = Computer::this();
        other.features.insert("a-new-one".into());
        assert_eq!(record.check(&other, ""), Ok(()));
        let mut less = Computer::this();
        less.features.pop_last();
        assert_eq!(record.check(&less, ""), Err(Why::Processor));
        let mut other = Computer::this();
        other.processor.push('X');
        assert_eq!(record.check(&other, ""), Err(Why::Processor));

        let info =
            "processor\t: 0\nvendor_id\t: A\nmodel\t\t: 4\nmodel name\t: B\nflags\t\t: x y\n";
        let read = Computer::from_cpuinfo(info);
        assert_eq!(read.processor, "A  4 B ");
        assert_eq!(read.features.len(), 2);
    }

    #[test]
    fn only_another_card_in_place_of_one_that_the_game_has_open_ends_it() {
        let with = |cards: &[(&str, &str)]| {
            let cards = cards.iter().map(|(a, b)| (a.to_string(), b.to_string()));
            let mut computer = Computer::this();
            computer.cards = cards.collect();
            computer
        };
        let mut record = lab().record;
        record.computer = with(&[("renderD128", "AMD")]);
        let second = with(&[("renderD128", "AMD"), ("renderD129", "Intel")]);
        let (none, another) = (with(&[]), with(&[("renderD128", "Intel")]));
        for now in [&second, &none, &another] {
            assert_eq!(record.check(now, ""), Ok(()), "it has none open");
        }
        record.open_cards.insert("/dev/dri/renderD128".into());
        assert_eq!(record.check(&second, ""), Ok(()));
        for now in [&none, &another] {
            assert_eq!(record.check(now, ""), Err(Why::OtherCard));
        }
        record.open_cards = ["/dev/kfd".into()].into();
        assert_eq!(record.check(&second, ""), Err(Why::OtherCard));
    }

    #[test]
    fn row_10_a_moved_folder_is_shown_where_it_was_and_another_user_is_refused() {
        let lab = lab();
        std::fs::rename(lab.at("prefix"), lab.at("elsewhere")).unwrap();
        assert!(matches!(lab.check(), Err(Why::Saves(_))));
        let mut about = lab.record.about.clone();
        about.prefix = lab.at("elsewhere");
        let kept = Kept::of(lab.dir.path());
        let ready = lab.record.check_files(&lab.files, &about, &kept).unwrap();
        assert_eq!(ready.moved, [(lab.at("prefix"), lab.at("elsewhere"))]);
        let mut other = Computer::this();
        other.user += 1;
        assert_eq!(lab.record.check(&other, ""), Err(Why::User));
    }

    /// Row 11, another screen or desktop, needs no rule: nothing is written down.
    #[test]
    fn row_12_a_missing_controller_is_said_and_does_not_end_it() {
        let lab = lab();
        assert!(lab.check().is_ok());
        assert_eq!(lab.record.missing_controllers(&BTreeSet::new()).len(), 1);
        assert!(lab
            .record
            .missing_controllers(&["A pad".to_string()].into())
            .is_empty());
    }

    #[test]
    fn a_file_too_large_to_be_read_counts_as_changed_when_it_was_touched() {
        let lab = lab();
        let mut files = lab.files.clone();
        files.get_mut(&lab.at("game/game.exe")).unwrap().hash = None;
        let kept = Kept::of(lab.dir.path());
        let check = |files| lab.record.check_files(files, &lab.record.about, &kept);
        assert!(check(&files).is_ok());
        let file = File::options()
            .write(true)
            .open(lab.at("game/game.exe"))
            .unwrap();
        file.set_modified(SystemTime::now() + Duration::from_secs(5))
            .unwrap();
        assert!(matches!(check(&files), Err(Why::Game(_))));
    }
}
