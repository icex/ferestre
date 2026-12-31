//! Which saves are a game's: the name of its package, its service
//! configuration, the folder that it will use, and whether they can be synced.

use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use super::wgs::{self, Guid};
use crate::install;
use crate::recipe::Recipe;

/// Where the packages of a prefix keep their data.
const PACKAGES: &str = "pfx/drive_c/users/steamuser/AppData/Local/Packages";

/// The name of a package family: the package's name, and 13 digits that stand
/// for its publisher.
pub fn family(name: &str, publisher: &str) -> String {
    const DIGITS: &[u8; 32] = b"0123456789abcdefghjkmnpqrstvwxyz";
    let units: Vec<u8> = publisher
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    let hash = Sha256::digest(units);
    let first = u64::from_be_bytes(hash[..8].try_into().unwrap());
    // 64 bits in groups of five, the last filled up with a zero.
    let bits = u128::from(first) << 1;
    let digits = (0..13).map(|at| DIGITS[(bits >> (60 - 5 * at) & 31) as usize] as char);
    format!("{name}_{}", digits.collect::<String>())
}

/// What Windows allows as the name of a package. It becomes the name of a folder,
/// so nothing else will do.
fn is_package_name(name: &str) -> bool {
    (3..=50).contains(&name.len())
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'.'))
        && name.bytes().any(|c| c != b'.')
}

/// What a game's `MicrosoftGame.config` says about its saves.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    pub family: String,
    /// The one that is written there.
    scid: Option<Guid>,
    /// The one that a game has by itself, from its title ID.
    default_scid: Option<Guid>,
    /// Names the program in a new list of saves, as Windows does.
    pub aumid: String,
    /// Windows moves this game's files by itself, without XGameSave.
    no_code: bool,
}

/// The value of an attribute, with the five entities of XML.
fn attribute(element: &str, name: &str) -> Option<String> {
    let mut rest = element;
    let value = loop {
        let at = rest.find(name)?;
        let is_start = rest[..at].ends_with(|c: char| c.is_whitespace());
        rest = &rest[at + name.len()..];
        let Some(value) = rest.trim_start().strip_prefix('=').filter(|_| is_start) else {
            continue;
        };
        break value.trim_start();
    };
    let quote = value.chars().next().filter(|c| matches!(c, '"' | '\''))?;
    let value = value[1..].split_once(quote)?.0;
    let entities = [
        ("&lt;", "<"),
        ("&gt;", ">"),
        ("&quot;", "\""),
        ("&apos;", "'"),
        ("&amp;", "&"),
    ];
    let mut value = value.to_string();
    for (entity, text) in entities {
        value = value.replace(entity, text);
    }
    Some(value).filter(|value| !value.is_empty())
}

/// The first start tag of an element, without its brackets.
fn tag<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    text.match_indices('<').find_map(|(at, _)| {
        let rest = text[at + 1..].strip_prefix(name)?;
        let is_whole = rest.starts_with(|c: char| c.is_whitespace() || c == '>' || c == '/');
        is_whole.then(|| rest.split_once('>').map(|(inner, _)| inner))?
    })
}

fn element<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    let (_, rest) = text.split_once(&format!("<{name}>"))?;
    Some(rest.split_once('<')?.0.trim())
}

/// What is commented out does not count.
fn without_comments(text: &str) -> String {
    let mut parts = text.split("<!--");
    let mut kept = parts.next().unwrap_or_default().to_string();
    for part in parts {
        kept.push_str(part.split_once("-->").map_or("", |(_, rest)| rest));
    }
    kept
}

impl Config {
    pub fn read(game_dir: &Path) -> Option<Self> {
        let text = std::fs::read(install::game_config(game_dir)?).ok()?;
        let text = String::from_utf8_lossy(&text);
        let title = install::title_identity(game_dir)?.title_id.parse().ok();
        Self::parse(&without_comments(&text), title)
    }

    pub(super) fn parse(text: &str, title: Option<u32>) -> Option<Self> {
        let identity = tag(text, "Identity")?;
        let family = family(
            &attribute(identity, "Name").filter(|name| is_package_name(name))?,
            &attribute(identity, "Publisher")?,
        );
        let program = tag(text, "Executable").and_then(|it| attribute(it, "Id"));
        Some(Self {
            aumid: format!("{family}!{}", program.as_deref().unwrap_or("Game")),
            family,
            scid: element(text, "SCID")
                .and_then(Guid::parse)
                .filter(|scid| !scid.is_zero()),
            default_scid: title.and_then(|title| Guid::parse(&format!("{:024}{title:08X}", 0))),
            no_code: text.contains("<NoCodePCRoot"),
        })
    }
}

/// Why a game's saves are not synced.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LeftOut {
    /// The game does it itself.
    PlayFab,
    /// Another kind of save.
    OtherKind,
    /// The package does not say who it is, or the folders do not fit it.
    Unknown,
}

impl LeftOut {
    pub fn code(self) -> &'static str {
        match self {
            Self::PlayFab => "playfab",
            Self::OtherKind => "other-kind",
            Self::Unknown => "not-supported",
        }
    }
}

/// The saves of one game in one prefix.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Saves {
    /// `SystemAppData/wgs` of the package.
    pub root: PathBuf,
    pub scid: Guid,
    /// The game also has saves of a kind that is not synced.
    pub others_stay: bool,
}

/// A folder's name taken apart: the XUID and the service configuration.
fn parse_leaf(name: &str) -> Option<(u64, Guid)> {
    let (xuid, scid) = name.split_once('_')?;
    let is_hex =
        |text: &str, digits| text.len() == digits && text.bytes().all(|c| c.is_ascii_hexdigit());
    if !is_hex(xuid, 16) || !is_hex(scid, 32) {
        return None;
    }
    Some((u64::from_str_radix(xuid, 16).ok()?, Guid::parse(scid)?))
}

/// The folders of saves below `root`.
fn leaves(root: &Path) -> Vec<(String, u64, Guid)> {
    std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.path().is_dir())
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let (xuid, scid) = parse_leaf(&name)?;
            Some((name, xuid, scid))
        })
        .collect()
}

pub fn leaf_xuid(leaf: &str) -> Option<u64> {
    parse_leaf(leaf).map(|(xuid, _)| xuid)
}

pub fn leaf_name(xuid: u64, scid: Guid) -> String {
    format!("{xuid:016X}_{}", scid.plain())
}

/// The value of `XGR_XUID`, as the runtime reads it: the hexadecimal digits at
/// its start.
pub fn parse_xuid(text: &str) -> u64 {
    let digits = text.chars().map_while(|c| c.to_digit(16));
    digits.fold(0, |xuid, digit| xuid << 4 | u64::from(digit))
}

impl Saves {
    pub fn find(
        config: &Config,
        recipe: &Recipe,
        game_dir: &Path,
        prefix: &Path,
    ) -> Result<Self, LeftOut> {
        let data = prefix
            .join(PACKAGES)
            .join(&config.family)
            .join("SystemAppData");
        // On every launch: an update can bring it.
        if data.join("PFXGameSave").exists() || has_playfab(game_dir) {
            return Err(LeftOut::PlayFab);
        }
        if config.no_code || recipe.saves.iter().any(|saves| saves.kind == "files") {
            return Err(LeftOut::OtherKind);
        }
        let root = data.join("wgs");
        let leaves = leaves(&root);
        let mut scids: Vec<Guid> = leaves.iter().map(|(_, _, scid)| *scid).collect();
        scids.sort_unstable();
        scids.dedup();
        let own = [config.scid, config.default_scid];
        let own = own.into_iter().flatten();
        let scid = match scids.as_slice() {
            [] => own.into_iter().next(),
            // A game can name another one than its config when it runs.
            [scid] => Some(*scid),
            several => own.into_iter().find(|scid| several.contains(scid)),
        };
        let saves = Self {
            root,
            scid: scid.ok_or(LeftOut::Unknown)?,
            others_stay: false,
        };
        let of_game: Vec<PathBuf> = leaves
            .iter()
            .filter(|(_, _, scid)| *scid == saves.scid)
            .map(|(name, ..)| saves.root.join(name))
            .collect();
        let has_files = of_game
            .iter()
            .any(|leaf| has_any_file(&leaf.join(wgs::FILES)));
        let has_containers = of_game.iter().any(|leaf| leaf.join(wgs::INDEX).exists());
        if has_files && !has_containers {
            return Err(LeftOut::OtherKind);
        }
        Ok(Self {
            others_stay: has_files,
            ..saves
        })
    }

    /// The folder that the game will use, by the runtime's own rules: the one
    /// of `xuid` if it is there, else the one whose list of saves was written
    /// last, and of two the first by name.
    pub fn leaf(&self, xuid: Option<u64>) -> Option<String> {
        let mut found = leaves(&self.root);
        found.retain(|(_, _, scid)| *scid == self.scid);
        found.sort();
        if let Some(own) = found.iter().find(|(_, its, _)| Some(*its) == xuid) {
            return Some(own.0.clone());
        }
        let written = |name: &str| {
            let index = self.root.join(name).join(wgs::INDEX);
            std::fs::metadata(index)
                .and_then(|it| it.modified())
                .ok()
                .map(ticks)
        };
        let mut best: Option<(Option<u128>, String)> = None;
        for (name, ..) in found {
            let at = written(&name);
            if best.as_ref().is_none_or(|(latest, _)| at > *latest) {
                best = Some((at, name));
            }
        }
        best.map(|(_, name)| name)
    }
}

/// In steps of 100 ns, which is all that Wine sees of a time.
fn ticks(time: SystemTime) -> u128 {
    let since = time.duration_since(SystemTime::UNIX_EPOCH);
    since.map_or(0, |it| it.as_nanos() / 100)
}

fn has_any_file(dir: &Path) -> bool {
    std::fs::read_dir(dir).is_ok_and(|mut entries| entries.next().is_some())
}

/// Whether the library for PlayFab's saves is anywhere among the game's files.
fn has_playfab(game_dir: &Path) -> bool {
    let mut dirs = vec![game_dir.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => dirs.push(entry.path()),
                Ok(_) => {
                    let name = entry.file_name();
                    if name
                        .to_string_lossy()
                        .eq_ignore_ascii_case("PlayFabGameSave.dll")
                    {
                        return true;
                    }
                }
                Err(_) => {}
            }
        }
    }
    false
}
