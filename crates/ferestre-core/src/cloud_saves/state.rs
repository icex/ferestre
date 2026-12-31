//! What is remembered of the saves: their contents, the state that this PC and
//! the cloud last had in common, and the player's choice.
//!
//! All of it is outside of the Wine prefix. A prefix can be deleted, replaced
//! or put back by somebody, and a suspended game must find it unchanged.

use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// What the service and the client take. See the client's `docs/saves.md`.
const MOST_CONTAINERS: usize = 4096;
const MOST_BLOBS: usize = 4096;
const LARGEST_BLOB: u64 = 64 << 20;
const LARGEST_STATE: u64 = 1 << 30;

/// One part of a save.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Blob {
    pub name: String,
    /// What the cloud calls it, if it is known.
    #[serde(default)]
    pub atom: Option<String>,
    pub size: u64,
    pub sha256: String,
}

/// One save, as the game made it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Container {
    pub name: String,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub etag: String,
    /// When it was saved: 100 ns since 1601. Only ever shown, never compared.
    #[serde(with = "decimal")]
    pub time: u64,
    pub size: u64,
    pub blobs: Vec<Blob>,
}

/// A number that is too large for JSON, as text.
mod decimal {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(time: &u64, to: S) -> Result<S::Ok, S::Error> {
        to.collect_str(time)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<u64, D::Error> {
        let text = std::borrow::Cow::<str>::deserialize(from)?;
        text.parse().map_err(serde::de::Error::custom)
    }
}

impl Container {
    /// Whether both have the same content. What only the cloud knows about
    /// them, and the time, does not count.
    pub fn same(&self, other: &Container) -> bool {
        self.digest() == other.digest()
    }

    fn digest(&self) -> [u8; 32] {
        let mut hasher = Sha256::new();
        self.add_to(&mut hasher);
        hasher.finalize().into()
    }

    fn add_to(&self, hasher: &mut Sha256) {
        let mut text = |text: &str| {
            hasher.update((text.len() as u32).to_le_bytes());
            hasher.update(text);
        };
        text(&self.name);
        text(&self.display_name);
        hasher.update((self.blobs.len() as u64).to_le_bytes());
        for blob in &self.blobs {
            hasher.update((blob.name.len() as u32).to_le_bytes());
            hasher.update(&blob.name);
            hasher.update(blob.size.to_le_bytes());
            // In the text only so that JSON can hold it.
            for two in blob.sha256.as_bytes().chunks(2) {
                let byte = std::str::from_utf8(two).ok();
                hasher.update([byte
                    .and_then(|b| u8::from_str_radix(b, 16).ok())
                    .unwrap_or(0)]);
            }
        }
    }
}

/// All saves of a game, on one side.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    pub containers: Vec<Container>,
}

impl State {
    /// In the order of their names, so that two states are equal if their
    /// saves are.
    pub fn new(mut containers: Vec<Container>) -> Self {
        containers.sort_by(|a, b| a.name.cmp(&b.name));
        for container in &mut containers {
            container.blobs.sort_by(|a, b| a.name.cmp(&b.name));
        }
        Self { containers }
    }

    pub fn is_empty(&self) -> bool {
        self.containers.is_empty()
    }

    pub fn get(&self, name: &str) -> Option<&Container> {
        self.containers.iter().find(|it| it.name == name)
    }

    pub fn size(&self) -> u64 {
        let sizes = self.containers.iter().map(|it| it.size);
        sizes.fold(0, u64::saturating_add)
    }

    /// When the latest of them was saved.
    pub fn time(&self) -> u64 {
        self.containers.iter().map(|it| it.time).max().unwrap_or(0)
    }

    /// The same for the same saves, wherever they are.
    pub fn digest(&self) -> String {
        let mut hasher = Sha256::new();
        hasher.update(b"ferestre-saves-1\0");
        for container in &self.containers {
            container.add_to(&mut hasher);
        }
        format!("{:x}", hasher.finalize())
    }

    /// Whether a folder and the cloud can both hold this. Names that differ
    /// only in case are two saves for the cloud and one for a game.
    pub fn check(&self) -> Result<()> {
        ensure!(self.containers.len() <= MOST_CONTAINERS, "too many saves");
        ensure!(self.size() <= LARGEST_STATE, "the saves are too large");
        let mut names = BTreeSet::new();
        for container in &self.containers {
            let name = &container.name;
            let is_fine = (1..=256).contains(&name.encode_utf16().count())
                && !name.contains(|c: char| c == '\\' || c.is_control())
                && !name.split('/').any(|part| matches!(part, "" | "." | ".."));
            ensure!(is_fine, "a save has a name that cannot be used");
            ensure!(
                names.insert(name.to_lowercase()),
                "two saves have the same name"
            );
            ensure!(
                container.blobs.len() <= MOST_BLOBS,
                "a save has too many parts"
            );
            let mut parts = BTreeSet::new();
            for blob in &container.blobs {
                let is_fine = (1..=63).contains(&blob.name.encode_utf16().count())
                    && !blob.name.contains('\0')
                    && blob.size <= LARGEST_BLOB
                    && is_hash(&blob.sha256);
                ensure!(is_fine, "a part of a save cannot be used");
                ensure!(
                    parts.insert(blob.name.to_lowercase()),
                    "two parts of a save have the same name"
                );
            }
            let sum = container.blobs.iter().map(|blob| blob.size);
            ensure!(
                sum.fold(0, u64::saturating_add) == container.size,
                "a save does not have its size"
            );
        }
        Ok(())
    }
}

/// A SHA-256 as text, which also makes it safe as the name of a file.
pub fn is_hash(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

/// The folder that a base was made with.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Folder {
    pub prefix: PathBuf,
    /// See [`turn`].
    pub turn: String,
    /// The name of the folder, and the ID in its index. None if there was no
    /// folder, or no index in it.
    pub leaf: Option<String>,
    pub index_id: Option<String>,
}

/// The player of a turn when it is not known who that is.
pub const NOBODY: &str = "";

/// Changes each time that another Player than the last one starts a game in this
/// prefix. Two can share one, and what one of them has saved in it is not to be
/// uploaded for the other. Only what plays or changes saves `takes` it. It is
/// [`NOBODY`]'s if it is not known who plays.
pub fn turn(state_dir: &Path, prefix: &Path, player: &str, takes: bool) -> Result<String> {
    use std::os::unix::ffi::OsStrExt;
    #[derive(Serialize, Deserialize)]
    struct Turn {
        player: String,
        turn: String,
    }
    let name = super::wgs::sha256(prefix.as_os_str().as_bytes());
    let file = state_dir.join("cloud-saves/turns").join(name);
    let last = std::fs::read(&file).ok();
    let last = last.and_then(|bytes| serde_json::from_slice::<Turn>(&bytes).ok());
    if let Some(last) = last.filter(|last| last.player == player) {
        return Ok(last.turn);
    }
    let new = Turn {
        player: player.into(),
        turn: super::wgs::Guid::random()?.plain(),
    };
    if takes {
        let write = || -> Result<()> {
            super::wgs::make_dir(&state_dir.join("cloud-saves/turns"))?;
            crate::cache::write(&file, &serde_json::to_vec(&new)?)
        };
        if let Err(error) = write() {
            // Better nobody's than still the last one's.
            let _ = std::fs::remove_file(&file);
            return Err(error);
        }
    }
    Ok(new.turn)
}

/// Something that a crash can leave half done.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Work {
    /// The cloud's state is put in the folder `leaf`.
    Download {
        leaf: String,
        from_index: String,
        to_index: String,
        index_id: String,
        target: State,
    },
    /// A backup is put there: afterwards it is a change that is made here.
    Restore {
        leaf: String,
        from_index: String,
        to_index: String,
    },
    /// This state is on its way to the cloud.
    Upload { target: State },
}

/// Why the last sync did not do everything.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pending {
    pub since: u64,
    pub why: String,
}

/// What this PC and the cloud last had in common.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Base {
    pub schema: u32,
    /// The save namespace of the Player, and the XUID that the cloud's saves
    /// belong to, once the client has said it.
    pub player: String,
    #[serde(default)]
    pub owner: Option<String>,
    pub product: String,
    pub scid: String,
    pub family: String,
    #[serde(default)]
    pub folder: Option<Folder>,
    /// None until the first sync.
    #[serde(default)]
    pub agreed: Option<State>,
    /// The folder was made by a game that this Player played here, so nobody
    /// has to be asked whose saves these are.
    #[serde(default)]
    pub made_here: bool,
    #[serde(default)]
    pub synced_at: Option<u64>,
    #[serde(default)]
    pub pending: Option<Pending>,
    /// When the service last said that it does not let us in.
    #[serde(default)]
    pub refused_at: Option<u64>,
    #[serde(default)]
    pub work: Option<Work>,
    /// What this PC was seen to have, as digests, the latest last. A copy of the
    /// prefix that somebody put back is known by it.
    #[serde(default)]
    pub seen: Vec<String>,
    /// That has happened: what is here is older than what was agreed on, and to
    /// upload it is for the player to decide.
    #[serde(default)]
    pub put_back: bool,
}

/// How many states are remembered.
const MOST_SEEN: usize = 500;

const SCHEMA: u32 = 1;

/// What the file with the base says.
#[derive(Debug)]
pub enum Known {
    /// Nothing, or something that cannot be read. Nothing follows from it.
    Nothing,
    Base(Box<Base>),
    /// A newer Ferestre wrote it: hands off.
    Newer,
}

pub fn load(dir: &Path) -> Result<Known> {
    let bytes = match std::fs::read(dir.join("base.json")) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Known::Nothing),
        Err(error) => return Err(error).context("reading what was synced last"),
    };
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return Ok(Known::Nothing);
    };
    if value["schema"]
        .as_u64()
        .is_some_and(|it| it > u64::from(SCHEMA))
    {
        return Ok(Known::Newer);
    }
    Ok(match serde_json::from_value::<Base>(value) {
        Ok(base) if base.schema == SCHEMA => Known::Base(Box::new(base)),
        _ => Known::Nothing,
    })
}

impl Base {
    pub fn new(player: &str, product: &str, scid: &str, family: &str) -> Self {
        Self {
            schema: SCHEMA,
            player: player.into(),
            owner: None,
            product: product.into(),
            scid: scid.into(),
            family: family.into(),
            folder: None,
            agreed: None,
            made_here: false,
            synced_at: None,
            pending: None,
            refused_at: None,
            work: None,
            seen: Vec::new(),
            put_back: false,
        }
    }

    /// This PC has this now.
    pub fn saw(&mut self, digest: String) {
        self.seen.retain(|it| *it != digest);
        self.seen.push(digest);
        let old = self.seen.len().saturating_sub(MOST_SEEN);
        self.seen.drain(..old);
    }

    pub fn save(&self, dir: &Path) -> Result<()> {
        super::step("base");
        super::wgs::make_dir(dir)?;
        crate::cache::write(&dir.join("base.json"), &serde_json::to_vec(self)?)
            .context("writing down what was synced")
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    #[default]
    Off,
    /// Never uploads: for the first tries with a real account.
    Download,
    Sync,
}

impl Mode {
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "off" => Some(Self::Off),
            "download" => Some(Self::Download),
            "sync" => Some(Self::Sync),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Download => "download",
            Self::Sync => "sync",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Choice {
    #[serde(default)]
    mode: Mode,
    /// Product IDs that are not synced all the same.
    #[serde(default)]
    games_off: BTreeSet<String>,
}

/// The choices of all Players.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settings {
    schema: u32,
    #[serde(default)]
    players: BTreeMap<String, Choice>,
}

#[derive(Debug)]
struct Newer;

impl std::fmt::Display for Newer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("A newer Ferestre has written these settings. Update to change them.")
    }
}

impl std::error::Error for Newer {}

fn settings_path(config_dir: &Path) -> PathBuf {
    config_dir.join("cloud-saves.json")
}

impl Settings {
    /// Off for everybody if there is no file, or none that can be read: a
    /// mistake in this direction uploads and replaces nothing.
    pub fn load(config_dir: &Path) -> Self {
        Self::read(config_dir).ok().flatten().unwrap_or_default()
    }

    /// Whether anybody ever chose something.
    pub fn are_there(config_dir: &Path) -> bool {
        settings_path(config_dir).exists()
    }

    fn read(config_dir: &Path) -> Result<Option<Self>> {
        let bytes = match std::fs::read(settings_path(config_dir)) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let settings: Self = serde_json::from_slice(&bytes)?;
        if settings.schema != SCHEMA {
            return Err(Newer.into());
        }
        Ok(Some(settings))
    }

    pub fn mode(&self, player: &str) -> Mode {
        self.players.get(player).map_or(Mode::Off, |it| it.mode)
    }

    pub fn is_game_off(&self, player: &str, product: &str) -> bool {
        self.players
            .get(player)
            .is_some_and(|it| it.games_off.contains(&product.to_ascii_uppercase()))
    }

    /// The mode for one game.
    pub fn mode_for(&self, player: &str, product: &str) -> Mode {
        match self.is_game_off(player, product) {
            true => Mode::Off,
            false => self.mode(player),
        }
    }

    /// Change one Player's choice. A file that cannot be read is replaced,
    /// since this is the player deciding, but not one of a newer Ferestre.
    fn change(config_dir: &Path, player: &str, change: impl FnOnce(&mut Choice)) -> Result<()> {
        if !crate::accounts::valid_profile_id(player) {
            bail!("Invalid Player account");
        }
        let mut settings = match Self::read(config_dir) {
            Ok(settings) => settings.unwrap_or_default(),
            Err(error) if error.is::<Newer>() => return Err(error),
            Err(_) => Self::default(),
        };
        settings.schema = SCHEMA;
        change(settings.players.entry(player.into()).or_default());
        crate::cache::write(&settings_path(config_dir), &serde_json::to_vec(&settings)?)
    }

    pub fn set_mode(config_dir: &Path, player: &str, mode: Mode) -> Result<()> {
        Self::change(config_dir, player, |choice| choice.mode = mode)
    }

    pub fn set_game(config_dir: &Path, player: &str, product: &str, on: bool) -> Result<()> {
        let product = product.to_ascii_uppercase();
        Self::change(config_dir, player, |choice| {
            match on {
                true => choice.games_off.remove(&product),
                false => choice.games_off.insert(product),
            };
        })
    }
}
