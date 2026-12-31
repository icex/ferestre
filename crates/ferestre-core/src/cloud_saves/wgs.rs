//! The folder in which Windows, and the runtime, keep a game's Xbox saves.
//!
//! ```text
//! <XUID>_<SCID>/containers.index            the list of saves ("containers")
//! <XUID>_<SCID>/<GUID>/container.<number>   the parts of one save
//! <XUID>_<SCID>/<GUID>/<GUID>               one part ("blob")
//! ```
//!
//! Numbers are little endian. A text is its length in UTF-16 units and then
//! the units. `tools/wgs_dump.py` reads the same format and shares no code.
//!
//! The reader is strict: what it does not fully understand is not a save, and
//! nothing is concluded from it. The writer adds files, never over one that is
//! there, and replaces `containers.index` last. Until then the old saves are
//! whole, and from then on the new ones are.

use anyhow::{bail, ensure, Context, Result};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use super::state::{Blob, Container, State};
use super::step;

pub const INDEX: &str = "containers.index";
/// Where a game that uses XGameSaveFiles writes by itself. Not saves of the
/// kind that this module knows, and never touched by it.
pub const FILES: &str = "files";

const INDEX_VERSION: u32 = 14;
const MANIFEST_VERSION: u32 = 4;
/// Room for a blob's name in a manifest, in UTF-16 units, with the zero after it.
const BLOB_NAME: usize = 64;
const BLOB_ENTRY: usize = BLOB_NAME * 2 + 16 + 16;
/// The least that an entry of the index takes: three empty texts and the numbers.
const LEAST_ENTRY: usize = 3 * 4 + 1 + 4 + 16 + 3 * 8;
const DEFAULT_QUOTA: u64 = 256 << 20;
/// In agreement with the cloud, for an entry. 3 is deleted and 4 ignored: both
/// only in a folder of Windows, with a change that was not uploaded there.
const SYNCED: u32 = 1;
const DELETED: u32 = 3;
const IGNORED: u32 = 4;
/// All uploaded and all downloaded, for an index.
const ALL_SYNCED: u32 = 3;

/// A GUID, as its 16 bytes in the order in which it is written as text.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Guid([u8; 16]);

impl Guid {
    pub fn random() -> Result<Self> {
        let mut bytes = [0; 16];
        File::open("/dev/urandom")?.read_exact(&mut bytes)?;
        bytes[6] = bytes[6] & 0x0f | 0x40;
        bytes[8] = bytes[8] & 0x3f | 0x80;
        Ok(Self(bytes))
    }

    /// 32 hexadecimal digits, with or without dashes or braces.
    pub fn parse(text: &str) -> Option<Self> {
        let digits: Vec<u8> = text
            .bytes()
            .filter(|c| !matches!(c, b'-' | b'{' | b'}'))
            .map(|c| (c as char).to_digit(16).map(|digit| digit as u8))
            .collect::<Option<_>>()?;
        let bytes: Vec<u8> = digits
            .chunks(2)
            .map(|two| two[0] << 4 | two[1 % two.len()])
            .collect();
        (digits.len() == 32).then(|| Self(bytes.try_into().unwrap()))
    }

    /// The first three groups are numbers, and little endian on the disk.
    fn swapped(mut bytes: [u8; 16]) -> [u8; 16] {
        bytes[..4].reverse();
        bytes[4..6].reverse();
        bytes[6..8].reverse();
        bytes
    }

    fn from_disk(bytes: [u8; 16]) -> Self {
        Self(Self::swapped(bytes))
    }

    fn to_disk(self) -> [u8; 16] {
        Self::swapped(self.0)
    }

    pub fn is_zero(self) -> bool {
        self.0 == [0; 16]
    }

    /// As in the name of a file or folder: upper case, no dashes.
    pub fn plain(self) -> String {
        self.0.iter().map(|byte| format!("{byte:02X}")).collect()
    }
}

/// Upper case, with dashes.
impl fmt::Display for Guid {
    fn fmt(&self, to: &mut fmt::Formatter) -> fmt::Result {
        let text = self.plain();
        write!(
            to,
            "{}-{}-{}-{}-{}",
            &text[..8],
            &text[8..12],
            &text[12..16],
            &text[16..20],
            &text[20..]
        )
    }
}

impl fmt::Debug for Guid {
    fn fmt(&self, to: &mut fmt::Formatter) -> fmt::Result {
        fmt::Display::fmt(self, to)
    }
}

pub fn sha256(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

/// One save in the index.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    name: String,
    display_name: String,
    etag: String,
    number: u8,
    state: u32,
    folder: Guid,
    time: u64,
    reserved: u64,
    size: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Index {
    /// A text of unknown meaning, empty so far. Kept as it is.
    unknown: String,
    aumid: String,
    time: u64,
    flags: u32,
    /// Made once with the index. It tells one folder from another in its place.
    pub id: String,
    quota: u64,
    entries: Vec<Entry>,
}

/// Why a file was not understood.
#[derive(Debug, PartialEq, Eq)]
enum Bad {
    Damaged,
    Version,
}

struct Cursor<'a>(&'a [u8]);

impl<'a> Cursor<'a> {
    fn take(&mut self, length: usize) -> Result<&'a [u8], Bad> {
        let (taken, rest) = self.0.split_at_checked(length).ok_or(Bad::Damaged)?;
        self.0 = rest;
        Ok(taken)
    }

    fn bytes<const N: usize>(&mut self) -> Result<[u8; N], Bad> {
        self.take(N).map(|bytes| bytes.try_into().unwrap())
    }

    fn u32(&mut self) -> Result<u32, Bad> {
        self.bytes().map(u32::from_le_bytes)
    }

    fn u64(&mut self) -> Result<u64, Bad> {
        self.bytes().map(u64::from_le_bytes)
    }

    fn guid(&mut self) -> Result<Guid, Bad> {
        self.bytes().map(Guid::from_disk)
    }

    /// `take` looks at the length before anything is made of that size.
    fn text(&mut self) -> Result<String, Bad> {
        let length = (self.u32()? as usize).checked_mul(2).ok_or(Bad::Damaged)?;
        utf16(self.take(length)?)
    }

    /// As many as there is room for, if each takes at least `least` bytes.
    fn count(&mut self, least: usize) -> Result<usize, Bad> {
        let count = self.u32()? as usize;
        match count.checked_mul(least) {
            Some(room) if room <= self.0.len() => Ok(count),
            _ => Err(Bad::Damaged),
        }
    }

    fn end(&self) -> Result<(), Bad> {
        self.0.is_empty().then_some(()).ok_or(Bad::Damaged)
    }
}

fn utf16(bytes: &[u8]) -> Result<String, Bad> {
    let units: Vec<u16> = bytes
        .as_chunks()
        .0
        .iter()
        .map(|two| u16::from_le_bytes(*two))
        .collect();
    String::from_utf16(&units).map_err(|_| Bad::Damaged)
}

fn put_text(out: &mut Vec<u8>, text: &str) {
    let units: Vec<u16> = text.encode_utf16().collect();
    out.extend((units.len() as u32).to_le_bytes());
    out.extend(units.iter().flat_map(|unit| unit.to_le_bytes()));
}

impl Index {
    fn parse(bytes: &[u8]) -> Result<Self, Bad> {
        let mut from = Cursor(bytes);
        if from.u32()? != INDEX_VERSION {
            return Err(Bad::Version);
        }
        let count = from.u32()? as usize;
        let unknown = from.text()?;
        let aumid = from.text()?;
        let time = from.u64()?;
        let flags = from.u32()?;
        let id = from.text()?;
        let quota = from.u64()?;
        if count
            .checked_mul(LEAST_ENTRY)
            .is_none_or(|room| room > from.0.len())
        {
            return Err(Bad::Damaged);
        }
        let mut entries = Vec::with_capacity(count);
        for _ in 0..count {
            entries.push(Entry {
                name: from.text()?,
                display_name: from.text()?,
                etag: from.text()?,
                number: from.bytes::<1>()?[0],
                state: from.u32()?,
                folder: from.guid()?,
                time: from.u64()?,
                reserved: from.u64()?,
                size: from.u64()?,
            });
        }
        from.end()?;
        let names: BTreeSet<&str> = entries.iter().map(|entry| entry.name.as_str()).collect();
        let folders: BTreeSet<Guid> = entries.iter().map(|entry| entry.folder).collect();
        if names.len() != count || folders.len() != count || names.contains("") {
            return Err(Bad::Damaged);
        }
        Ok(Self {
            unknown,
            aumid,
            time,
            flags,
            id,
            quota,
            entries,
        })
    }

    fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend(INDEX_VERSION.to_le_bytes());
        out.extend((self.entries.len() as u32).to_le_bytes());
        put_text(&mut out, &self.unknown);
        put_text(&mut out, &self.aumid);
        out.extend(self.time.to_le_bytes());
        out.extend(self.flags.to_le_bytes());
        put_text(&mut out, &self.id);
        out.extend(self.quota.to_le_bytes());
        for entry in &self.entries {
            put_text(&mut out, &entry.name);
            put_text(&mut out, &entry.display_name);
            put_text(&mut out, &entry.etag);
            out.push(entry.number);
            out.extend(entry.state.to_le_bytes());
            out.extend(entry.folder.to_disk());
            out.extend(entry.time.to_le_bytes());
            out.extend(entry.reserved.to_le_bytes());
            out.extend(entry.size.to_le_bytes());
        }
        out
    }
}

/// A blob's name and its two GUIDs: the one last synced, and the present one.
type Part = (String, Guid, Guid);

fn parse_manifest(bytes: &[u8]) -> Result<Vec<Part>, Bad> {
    let mut from = Cursor(bytes);
    if from.u32()? != MANIFEST_VERSION {
        return Err(Bad::Version);
    }
    let count = from.count(BLOB_ENTRY)?;
    let mut parts = Vec::with_capacity(count);
    for _ in 0..count {
        let name = from.take(BLOB_NAME * 2)?;
        let end = name.as_chunks().0.iter().position(|unit| *unit == [0; 2]);
        let name = utf16(&name[..end.ok_or(Bad::Damaged)? * 2])?;
        parts.push((name, from.guid()?, from.guid()?));
    }
    from.end()?;
    let names: BTreeSet<&str> = parts.iter().map(|part| part.0.as_str()).collect();
    if names.len() != count || names.contains("") {
        return Err(Bad::Damaged);
    }
    Ok(parts)
}

fn manifest(parts: &[(&str, Guid)]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend(MANIFEST_VERSION.to_le_bytes());
    out.extend((parts.len() as u32).to_le_bytes());
    for (name, file) in parts {
        let mut units: Vec<u16> = name.encode_utf16().collect();
        units.resize(BLOB_NAME, 0);
        out.extend(units.iter().flat_map(|unit| unit.to_le_bytes()));
        out.extend(file.to_disk());
        out.extend(file.to_disk());
    }
    out
}

/// The saves of a folder, and where their parts are.
#[derive(Clone, Debug)]
pub struct Whole {
    pub index: Index,
    pub index_hash: String,
    pub state: State,
    /// The file with this content, by its SHA-256.
    pub files: BTreeMap<String, PathBuf>,
}

/// What a folder holds.
#[derive(Clone, Debug)]
pub enum Local {
    /// No saves were ever kept here.
    Absent,
    Whole(Box<Whole>),
    /// Something is missing, cut or does not fit.
    Damaged {
        index_hash: String,
    },
    /// Windows had changes here that it had not uploaded, and it is not certain
    /// which of the files are the present ones.
    Unsure {
        index_hash: String,
    },
    /// Another version of the format.
    UnknownVersion,
}

impl Local {
    pub fn whole(&self) -> Option<&Whole> {
        match self {
            Local::Whole(whole) => Some(whole),
            _ => None,
        }
    }
}

/// The entry of `dir` with this name, whatever its case: Wine does not tell
/// them apart. Links are not followed.
fn find(dir: &Path, name: &str) -> std::io::Result<Option<(PathBuf, std::fs::Metadata)>> {
    let seen = |path: PathBuf| match std::fs::symlink_metadata(&path) {
        Ok(metadata) => Ok(Some((path, metadata))),
        Err(error) if missing(&error) => Ok(None),
        Err(error) => Err(error),
    };
    if let Some(found) = seen(dir.join(name))? {
        return Ok(Some(found));
    }
    for entry in read_dir(dir)? {
        if entry.to_string_lossy().eq_ignore_ascii_case(name) {
            return seen(dir.join(entry));
        }
    }
    Ok(None)
}

/// The folder of a save, in the spelling that is there.
fn folder_of(leaf: &Path, folder: Guid) -> std::io::Result<PathBuf> {
    let name = folder.plain();
    Ok(find(leaf, &name)?.map_or_else(|| leaf.join(name), |(path, _)| path))
}

fn missing(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
    )
}

/// The names in a folder; none if it is not there.
fn read_dir(dir: &Path) -> std::io::Result<Vec<std::ffi::OsString>> {
    match std::fs::read_dir(dir) {
        Ok(entries) => entries.map(|entry| Ok(entry?.file_name())).collect(),
        Err(error) if missing(&error) => Ok(Vec::new()),
        Err(error) => Err(error),
    }
}

fn read_file(dir: &Path, name: &str) -> std::io::Result<Option<Vec<u8>>> {
    match find(dir, name)? {
        Some((path, metadata)) if metadata.is_file() => std::fs::read(path).map(Some),
        _ => Ok(None),
    }
}

/// The size and SHA-256 of a file.
pub fn hash_file(path: &Path) -> std::io::Result<(u64, String)> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let size = std::io::copy(&mut file, &mut hasher)?;
    Ok((size, format!("{:x}", hasher.finalize())))
}

/// The SHA-256 of a folder's index, or "" if there is none.
pub fn index_hash(leaf: &Path) -> Result<String> {
    let bytes = read_file(leaf, INDEX).context("reading the list of saves")?;
    Ok(bytes.map_or_else(String::new, |bytes| sha256(&bytes)))
}

/// Read a folder. An error is a disk that does not answer, and says nothing
/// about the saves.
pub fn read(leaf: &Path) -> Result<Local> {
    const TRIES: usize = 3;
    for _ in 0..TRIES {
        let Some(bytes) = read_file(leaf, INDEX).context("reading the list of saves")? else {
            let has_saves = read_dir(leaf)?
                .iter()
                .any(|name| Guid::parse(&name.to_string_lossy()).is_some());
            return Ok(match has_saves {
                true => Local::Damaged {
                    index_hash: String::new(),
                },
                false => Local::Absent,
            });
        };
        let index_hash = sha256(&bytes);
        let found = match Index::parse(&bytes) {
            Ok(index) => read_all(leaf, index, &index_hash).context("reading the saves")?,
            Err(bad) => Err(bad),
        };
        // Somebody may have written meanwhile.
        if self::index_hash(leaf)? == index_hash {
            return Ok(match found {
                Ok(local) => local,
                Err(Bad::Version) => Local::UnknownVersion,
                Err(Bad::Damaged) => Local::Damaged { index_hash },
            });
        }
    }
    bail!("the saves change while they are read")
}

fn read_all(leaf: &Path, index: Index, index_hash: &str) -> std::io::Result<Result<Local, Bad>> {
    let mut containers = Vec::with_capacity(index.entries.len());
    let mut files = BTreeMap::new();
    let mut unsure = false;
    for entry in &index.entries {
        if matches!(entry.state, DELETED | IGNORED) {
            unsure = true;
            continue;
        }
        let Some((folder, _)) = find(leaf, &entry.folder.plain())?.filter(|(_, m)| m.is_dir())
        else {
            return Ok(Err(Bad::Damaged));
        };
        let Some(bytes) = read_file(&folder, &format!("container.{}", entry.number))? else {
            return Ok(Err(Bad::Damaged));
        };
        let parts = match parse_manifest(&bytes) {
            Ok(parts) => parts,
            Err(bad) => return Ok(Err(bad)),
        };
        let mut blobs = Vec::with_capacity(parts.len());
        for (name, synced, present) in parts {
            unsure |= synced != present;
            let found = find(&folder, &synced.plain())?.filter(|(_, m)| m.is_file());
            let Some((path, _)) = found else {
                return Ok(Err(Bad::Damaged));
            };
            let (size, sha256) = hash_file(&path)?;
            files.insert(sha256.clone(), path);
            blobs.push(Blob {
                name,
                atom: None,
                size,
                sha256,
            });
        }
        let sum = blobs
            .iter()
            .try_fold(0u64, |sum, blob| sum.checked_add(blob.size));
        if sum != Some(entry.size) {
            return Ok(Err(Bad::Damaged));
        }
        containers.push(Container {
            name: entry.name.clone(),
            display_name: entry.display_name.clone(),
            etag: entry.etag.clone(),
            time: entry.time,
            size: entry.size,
            blobs,
        });
    }
    let index_hash = index_hash.to_string();
    Ok(Ok(match unsure {
        true => Local::Unsure { index_hash },
        false => Local::Whole(Box::new(Whole {
            index,
            index_hash,
            state: State::new(containers),
            files,
        })),
    }))
}

/// One save that is to be written.
struct New {
    folder: Guid,
    number: u8,
    manifest: Vec<u8>,
    /// The names of new files, and the SHA-256 of what goes in.
    files: Vec<(Guid, String)>,
}

/// Saves on their way into a folder. Made first, so that both indexes can be
/// written down before the first file changes.
pub struct Placing {
    leaf: PathBuf,
    index: Vec<u8>,
    /// The hashes of the index that is there ("" for none) and the new one.
    pub from: String,
    pub to: String,
    pub id: String,
    new: Vec<New>,
}

impl Placing {
    /// `present` is what the folder holds, if that is whole. A save that does
    /// not change keeps its entry and files. `aumid` is for a new index.
    pub fn plan(
        leaf: &Path,
        present: Option<&Whole>,
        target: &State,
        aumid: &str,
        now: u64,
    ) -> Result<Self> {
        target.check()?;
        let mut index = match present {
            Some(whole) => whole.index.clone(),
            None => Index {
                unknown: String::new(),
                aumid: aumid.to_string(),
                time: 0,
                flags: ALL_SYNCED,
                id: Guid::random()?.to_string().to_ascii_lowercase(),
                quota: DEFAULT_QUOTA,
                entries: Vec::new(),
            },
        };
        index.time = now;
        let old = std::mem::take(&mut index.entries);
        let mut new = Vec::new();
        for container in &target.containers {
            let entry = old.iter().find(|entry| entry.name == container.name);
            let had = present.and_then(|whole| whole.state.get(&container.name));
            if let Some(entry) = entry.filter(|_| had.is_some_and(|had| had.same(container))) {
                index.entries.push(entry.clone());
                continue;
            }
            let folder = entry.map_or_else(Guid::random, |entry| Ok(entry.folder))?;
            let number = entry.map_or(0, |entry| entry.number.wrapping_add(1));
            let mut taken: BTreeSet<Guid> = read_dir(&folder_of(leaf, folder)?)?
                .iter()
                .filter_map(|name| Guid::parse(&name.to_string_lossy()))
                .collect();
            let mut files = Vec::new();
            let mut parts = Vec::new();
            for blob in &container.blobs {
                let atom = blob.atom.as_deref().and_then(Guid::parse);
                let file = match atom.filter(|atom| !atom.is_zero() && !taken.contains(atom)) {
                    Some(atom) => atom,
                    None => Guid::random()?,
                };
                taken.insert(file);
                files.push((file, blob.sha256.clone()));
                parts.push((blob.name.as_str(), file));
            }
            new.push(New {
                folder,
                number,
                manifest: manifest(&parts),
                files,
            });
            index.entries.push(Entry {
                name: container.name.clone(),
                display_name: container.display_name.clone(),
                etag: container.etag.clone(),
                number,
                state: SYNCED,
                folder,
                time: container.time,
                reserved: 0,
                size: container.size,
            });
        }
        index
            .entries
            .sort_by(|a, b| a.name.encode_utf16().cmp(b.name.encode_utf16()));
        let id = index.id.clone();
        let index = index.to_bytes();
        Ok(Self {
            leaf: leaf.to_path_buf(),
            from: index_hash(leaf)?,
            to: sha256(&index),
            index,
            id,
            new,
        })
    }

    /// Write the new files beside the old ones. `content` gives the file that
    /// holds what a SHA-256 names.
    pub fn write(&self, content: &dyn Fn(&str) -> Option<PathBuf>) -> Result<()> {
        make_dir(&self.leaf)?;
        for new in &self.new {
            let folder = folder_of(&self.leaf, new.folder)?;
            make_dir(&folder)?;
            for (name, hash) in &new.files {
                step("blob");
                let from = content(hash).context("a part of a save is missing")?;
                let to = folder.join(name.plain());
                copy_new(&from, &to)?;
                ensure!(
                    hash_file(&to)?.1 == *hash,
                    "a part of a save was not written right"
                );
            }
            step("manifest");
            let name = format!("container.{}", new.number);
            // Of a write that was cut short: the index does not name it.
            if let Some((stray, _)) = find(&folder, &name)? {
                std::fs::remove_file(stray)?;
            }
            write_new(&folder.join(name), &new.manifest)?;
            crate::cache::sync_directory(&folder);
        }
        crate::cache::sync_directory(&self.leaf);
        Ok(())
    }

    /// Replace the index: before this the folder has the old saves, after it
    /// the new ones.
    pub fn commit(&self) -> Result<()> {
        step("before the index");
        ensure!(
            index_hash(&self.leaf)? == self.from,
            "the saves on this PC have changed meanwhile"
        );
        replace_index(&self.leaf, &self.index)?;
        step("after the index");
        Ok(())
    }
}

/// Put an index in place, or take it away.
pub fn replace_index(leaf: &Path, bytes: &[u8]) -> Result<()> {
    // The spelling that is there: two that differ in case would be two files.
    let path = find(leaf, INDEX)?.map_or_else(|| leaf.join(INDEX), |(path, _)| path);
    match bytes.is_empty() {
        true => std::fs::remove_file(path)?,
        false => crate::cache::write(&path, bytes)?,
    }
    crate::cache::sync_directory(leaf);
    Ok(())
}

/// The bytes of the index; empty if there is none.
pub fn index_bytes(leaf: &Path) -> Result<Vec<u8>> {
    Ok(read_file(leaf, INDEX)?.unwrap_or_default())
}

/// Delete what the index does not name: what was replaced, or was written and
/// did not come to count. Only in a folder that reads as whole, or that has no
/// index and is not to have one (`none`). Other files are not looked at.
pub fn sweep(leaf: &Path, none: bool) -> Result<()> {
    let mut named: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    match read(leaf)? {
        Local::Whole(whole) => {
            for entry in &whole.index.entries {
                let folder = folder_of(leaf, entry.folder)?;
                let bytes = read_file(&folder, &format!("container.{}", entry.number))?;
                let parts = parse_manifest(&bytes.unwrap_or_default());
                let Ok(parts) = parts else {
                    bail!("the saves change while they are read");
                };
                let files = named.entry(entry.folder.plain()).or_default();
                files.insert(format!("CONTAINER.{}", entry.number));
                files.extend(parts.into_iter().map(|(_, file, _)| file.plain()));
            }
        }
        Local::Absent => {}
        Local::Damaged { ref index_hash } if none && index_hash.is_empty() => {}
        _ => return Ok(()),
    }
    for folder in read_dir(leaf)? {
        let Some(guid) = Guid::parse(&folder.to_string_lossy()) else {
            continue;
        };
        let path = leaf.join(&folder);
        if !std::fs::symlink_metadata(&path)?.is_dir() {
            continue;
        }
        step("sweep");
        let Some(files) = named.get(&guid.plain()) else {
            std::fs::remove_dir_all(path)?;
            continue;
        };
        for file in read_dir(&path)? {
            let name = file.to_string_lossy().to_ascii_uppercase();
            let is_ours = Guid::parse(&name).is_some() || name.starts_with("CONTAINER.");
            if is_ours && !files.contains(&name) {
                std::fs::remove_file(path.join(file))?;
            }
        }
    }
    Ok(())
}

/// Make a folder for the user only, and what is missing above it. An error does
/// not name it: the names of the folders with saves have the XUID in them.
pub fn make_dir(dir: &Path) -> Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .context("making a folder for the saves")
}

fn new_file(path: &Path) -> std::io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    File::options()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
}

pub fn write_new(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = new_file(path)?;
    file.write_all(bytes)?;
    Ok(crate::cache::flush(&file)?)
}

/// Copy a file to a new one and flush it. Where the file system can, both
/// share their blocks.
pub fn copy_new(from: &Path, to: &Path) -> Result<()> {
    let mut file = new_file(to).context("writing a part of a save")?;
    std::io::copy(&mut File::open(from)?, &mut file)?;
    Ok(crate::cache::flush(&file)?)
}
