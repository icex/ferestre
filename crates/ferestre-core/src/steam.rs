//! Non-Steam shortcuts: reading and writing `shortcuts.vdf`.
//!
//! People add these titles to Steam for the overlay, controller configuration
//! and Remote Play, and doing it by hand means typing a launch command into a
//! dialog and getting it subtly wrong. The launcher already knows the command,
//! so it can write the entry.
//!
//! `shortcuts.vdf` is binary KeyValues, which is a simple format but an
//! unforgiving one: it is Steam's own file, it holds every shortcut a person
//! has made, and a launcher that writes it carelessly destroys work that has
//! nothing to do with it. So this parses the whole file, keeps every field it
//! did not put there -- including ones it has never heard of -- and writes it
//! back whole.
//!
//! One thing no amount of care fixes: **Steam rewrites this file from memory
//! when it exits**. Editing it while Steam is running loses the edit. Callers
//! have to say so; [`is_running`] is here to let them.

use anyhow::{anyhow, bail, Result};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Binary KeyValues node types.
const TYPE_MAP: u8 = 0x00;
const TYPE_STRING: u8 = 0x01;
const TYPE_INT32: u8 = 0x02;
const END_MAP: u8 = 0x08;

/// A value in a binary KeyValues document.
///
/// Only the three types `shortcuts.vdf` uses. An unknown type is an error
/// rather than something to skip, because a file we do not fully understand is
/// one we must not rewrite.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    /// Ordered, because Steam's entries are keyed "0", "1", "2" and the order
    /// they are written in is the order they appear in the library.
    Map(Vec<(String, Value)>),
    Str(String),
    Int(i32),
    /// A string value that is not UTF-8 -- a path from an older tool on a
    /// Latin-1 filesystem, say. Kept byte for byte, because decoding it for
    /// display and writing the decoded text back changed someone else's
    /// shortcut to point at a path that does not exist.
    Bytes(Vec<u8>),
}

impl Value {
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::Str(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_map(&self) -> Option<&[(String, Value)]> {
        match self {
            Value::Map(entries) => Some(entries),
            _ => None,
        }
    }

    /// Case-insensitive lookup: Steam has spelled these keys differently across
    /// versions ("appid" and "AppId" both occur in the wild).
    pub fn get(&self, key: &str) -> Option<&Value> {
        self.as_map()?
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v)
    }
}

/// How deep maps may be in one another. Steam's own files stay under ten; a
/// file that goes on and on would use up the stack.
pub(crate) const MAX_DEPTH: usize = 64;

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn byte(&mut self) -> Result<u8> {
        let b = *self
            .bytes
            .get(self.at)
            .ok_or_else(|| anyhow!("truncated at byte {}", self.at))?;
        self.at += 1;
        Ok(b)
    }

    fn raw_cstring(&mut self) -> Result<&'a [u8]> {
        let start = self.at;
        let end = self.bytes[start..]
            .iter()
            .position(|b| *b == 0)
            .ok_or_else(|| anyhow!("unterminated string at byte {start}"))?
            + start;
        self.at = end + 1;
        Ok(&self.bytes[start..end])
    }

    /// A key. Steam's own field names and entry numbers are ASCII, so one
    /// that is not even UTF-8 is a file we do not understand well enough to
    /// rewrite.
    fn key(&mut self) -> Result<String> {
        let start = self.at;
        let raw = self.raw_cstring()?;
        String::from_utf8(raw.to_vec()).map_err(|_| {
            anyhow!("a key that is not UTF-8 at byte {start}: not a file we can rewrite")
        })
    }

    /// A string value. Steam writes UTF-8, but a shortcut's path or name can
    /// come from a filesystem that is not; those are kept as bytes so they
    /// are written back unchanged.
    fn string_value(&mut self) -> Result<Value> {
        let raw = self.raw_cstring()?;
        Ok(match std::str::from_utf8(raw) {
            Ok(text) => Value::Str(text.to_owned()),
            Err(_) => Value::Bytes(raw.to_vec()),
        })
    }

    fn int32(&mut self) -> Result<i32> {
        let end = self.at + 4;
        let slice = self
            .bytes
            .get(self.at..end)
            .ok_or_else(|| anyhow!("truncated int at byte {}", self.at))?;
        self.at = end;
        Ok(i32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
    }

    /// `depth` is how many maps this one is in.
    fn map(&mut self, depth: usize) -> Result<Value> {
        if depth > MAX_DEPTH {
            bail!(
                "more than {MAX_DEPTH} maps in one another at byte {}",
                self.at
            );
        }
        let mut entries = Vec::new();
        loop {
            let kind = self.byte()?;
            if kind == END_MAP {
                return Ok(Value::Map(entries));
            }
            let key = self.key()?;
            let value = match kind {
                TYPE_MAP => self.map(depth + 1)?,
                TYPE_STRING => self.string_value()?,
                TYPE_INT32 => Value::Int(self.int32()?),
                other => bail!("unknown value type {other:#04x} for key {key:?}"),
            };
            entries.push((key, value));
        }
    }
}

/// Parse a binary KeyValues document.
///
/// The document is itself a map. `shortcuts` is its one entry, so the file ends
/// with two terminators: one closing the `shortcuts` map and one closing the
/// document around it. Reading only the inner map leaves that last byte behind,
/// and writing the file back without it produces something Steam cannot parse
/// -- which Steam responds to by dropping every shortcut in the file. Adding
/// one shortcut then destroys the rest, which is exactly what happened.
///
/// So read the document as the map it is, and refuse a file with anything left
/// over: this is Steam's file and one we do not fully understand is one we must
/// not rewrite.
pub fn parse(bytes: &[u8]) -> Result<Value> {
    match bytes.first() {
        Some(&TYPE_MAP) => {}
        Some(kind) => bail!("not a binary KeyValues document (first byte {kind:#04x})"),
        None => bail!("not a binary KeyValues document (empty)"),
    }
    let mut reader = Reader { bytes, at: 0 };
    let document = reader.map(0)?;
    if reader.at != bytes.len() {
        bail!(
            "{} bytes left over after the document: this is not a shape we know how to write back",
            bytes.len() - reader.at
        );
    }
    Ok(document)
}

fn write_value(out: &mut Vec<u8>, key: &str, value: &Value) {
    match value {
        Value::Map(entries) => {
            out.push(TYPE_MAP);
            out.extend_from_slice(key.as_bytes());
            out.push(0);
            for (k, v) in entries {
                write_value(out, k, v);
            }
            out.push(END_MAP);
        }
        Value::Str(s) => {
            out.push(TYPE_STRING);
            out.extend_from_slice(key.as_bytes());
            out.push(0);
            out.extend_from_slice(s.as_bytes());
            out.push(0);
        }
        Value::Bytes(bytes) => {
            out.push(TYPE_STRING);
            out.extend_from_slice(key.as_bytes());
            out.push(0);
            out.extend_from_slice(bytes);
            out.push(0);
        }
        Value::Int(i) => {
            out.push(TYPE_INT32);
            out.extend_from_slice(key.as_bytes());
            out.push(0);
            out.extend_from_slice(&i.to_le_bytes());
        }
    }
}

/// Serialise a document parsed by [`parse`].
pub fn serialise(document: &Value) -> Result<Vec<u8>> {
    let entries = document
        .as_map()
        .ok_or_else(|| anyhow!("a document is a map"))?;
    let mut out = Vec::new();
    for (key, value) in entries {
        write_value(&mut out, key, value);
    }
    // The document's own terminator, matching the one parse() consumes. Without
    // it the file is a byte short and Steam discards every shortcut in it.
    out.push(END_MAP);
    Ok(out)
}

/// CRC-32, the ordinary one, computed without a table or a dependency.
fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for byte in bytes {
        crc ^= *byte as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}

/// The id Steam gives a non-Steam shortcut.
///
/// Not a choice: Steam derives it from the executable and the name, so anything
/// that wants to name the shortcut afterwards -- artwork files, a `steam://`
/// URL -- has to derive the same number the same way.
pub fn shortcut_app_id(exe: &str, app_name: &str) -> u32 {
    let mut key = Vec::new();
    key.extend_from_slice(exe.as_bytes());
    key.extend_from_slice(app_name.as_bytes());
    crc32(&key) | 0x8000_0000
}

/// A shortcut, in the terms the launcher cares about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shortcut {
    pub app_name: String,
    /// Quoted, as Steam stores it. [`Shortcut::new`] does the quoting.
    pub exe: String,
    pub start_dir: String,
    pub launch_options: String,
    pub icon: String,
}

/// A saved shortcut must survive unmounting an AppImage. The CLI inside the
/// mount is suitable for immediate child processes, but not a Steam target.
///
/// `APPIMAGE` alone does not mean this is that AppImage: the type-2 runtime
/// exports it, and `APPDIR`, to every descendant, so a native install started
/// from a launcher or a terminal that is itself an AppImage inherits someone
/// else's. Writing that as the shortcut would start the other program. So the
/// AppImage is the target only when the CLI being registered lives inside its
/// mount and the image is still there to start; otherwise it is the CLI.
pub fn shortcut_program(
    appimage: Option<&std::ffi::OsStr>,
    appdir: Option<&std::ffi::OsStr>,
    cli: &Path,
) -> PathBuf {
    let inside_mount = appdir
        .filter(|dir| !dir.is_empty())
        .is_some_and(|dir| cli.starts_with(dir));
    appimage
        .filter(|path| inside_mount && !path.is_empty())
        .map(PathBuf::from)
        .filter(|path| path.is_file())
        .unwrap_or_else(|| cli.to_path_buf())
}

#[cfg(test)]
mod shortcut_program_tests {
    use super::*;
    use std::ffi::OsStr;

    #[test]
    fn persisted_target_uses_appimage_and_native_installs_use_the_cli() {
        let home = tempfile::tempdir().unwrap();
        let games = home.path().join("My Games");
        std::fs::create_dir(&games).unwrap();
        let image = games.join("Ferestre.AppImage");
        std::fs::write(&image, b"").unwrap();
        let appdir = OsStr::new("/tmp/.mount_ferestre");
        let cli = Path::new("/tmp/.mount_ferestre/usr/bin/ferestre");

        let program = shortcut_program(Some(image.as_os_str()), Some(appdir), cli);
        let shortcut = Shortcut::new(
            "Game",
            &program,
            program.parent().unwrap(),
            "run 9P5786PJB9RP",
        );
        assert_eq!(shortcut.exe, format!("\"{}\"", image.display()));
        assert_eq!(shortcut.start_dir, format!("\"{}\"", games.display()));
        assert_eq!(shortcut_program(None, Some(appdir), cli), cli);
        assert_eq!(
            shortcut_program(Some(OsStr::new("")), Some(appdir), cli),
            cli
        );
    }

    #[test]
    fn an_inherited_appimage_is_not_ours() {
        // A native install started from another AppImage: both variables are
        // set, and both describe the other program.
        let home = tempfile::tempdir().unwrap();
        let other = home.path().join("Other.AppImage");
        std::fs::write(&other, b"").unwrap();
        let cli = Path::new("/usr/bin/ferestre");
        let their_mount = OsStr::new("/tmp/.mount_OtherXY");
        assert_eq!(
            shortcut_program(Some(other.as_os_str()), Some(their_mount), cli),
            cli
        );
        assert_eq!(shortcut_program(Some(other.as_os_str()), None, cli), cli);
        assert_eq!(
            shortcut_program(Some(other.as_os_str()), Some(OsStr::new("")), cli),
            cli
        );
        // A sibling whose name merely starts the same is not inside the mount.
        let sibling = Path::new("/tmp/.mount_OtherXYZ/usr/bin/ferestre");
        assert_eq!(
            shortcut_program(Some(other.as_os_str()), Some(their_mount), sibling),
            sibling
        );
    }

    #[test]
    fn an_image_that_is_gone_is_not_a_target() {
        let cli = Path::new("/tmp/.mount_ferestre/usr/bin/ferestre");
        let gone = OsStr::new("/nonexistent/Ferestre.AppImage");
        assert_eq!(
            shortcut_program(Some(gone), Some(OsStr::new("/tmp/.mount_ferestre")), cli),
            cli
        );
    }
}

impl Shortcut {
    /// Steam stores `Exe` and `StartDir` quoted, and a path with a space in it
    /// silently fails to launch when they are not.
    pub fn new(
        app_name: impl Into<String>,
        exe: &Path,
        start_dir: &Path,
        launch_options: impl Into<String>,
    ) -> Self {
        Shortcut {
            app_name: app_name.into(),
            exe: format!("\"{}\"", exe.display()),
            start_dir: format!("\"{}\"", start_dir.display()),
            launch_options: launch_options.into(),
            icon: String::new(),
        }
    }

    pub fn app_id(&self) -> u32 {
        shortcut_app_id(&self.exe, &self.app_name)
    }

    fn to_value(&self) -> Value {
        Value::Map(vec![
            ("appid".into(), Value::Int(self.app_id() as i32)),
            ("AppName".into(), Value::Str(self.app_name.clone())),
            ("Exe".into(), Value::Str(self.exe.clone())),
            ("StartDir".into(), Value::Str(self.start_dir.clone())),
            ("icon".into(), Value::Str(self.icon.clone())),
            ("ShortcutPath".into(), Value::Str(String::new())),
            (
                "LaunchOptions".into(),
                Value::Str(self.launch_options.clone()),
            ),
            ("IsHidden".into(), Value::Int(0)),
            ("AllowDesktopConfig".into(), Value::Int(1)),
            ("AllowOverlay".into(), Value::Int(1)),
            ("OpenVR".into(), Value::Int(0)),
            ("Devkit".into(), Value::Int(0)),
            ("DevkitGameID".into(), Value::Str(String::new())),
            ("DevkitOverrideAppID".into(), Value::Int(0)),
            ("LastPlayTime".into(), Value::Int(0)),
            ("FlatpakAppID".into(), Value::Str(String::new())),
            ("tags".into(), Value::Map(vec![])),
        ])
    }
}

/// Match the launch identity first, so renamed titles and old mount-local
/// targets are updated too. Fall back to the display name for older entries,
/// but only for an entry Ferestre wrote: someone's own shortcut of the same
/// name, made by hand or by Lutris or Heroic, is theirs and is left alone.
pub fn existing_shortcut<'a>(document: &'a Value, shortcut: &Shortcut) -> Option<&'a Value> {
    let entries = document.get("shortcuts")?.as_map()?;
    matching_entry(entries, shortcut).map(|at| &entries[at].1)
}

/// The position of the entry `shortcut` should replace, if any. The one rule
/// for [`existing_shortcut`], [`effective_app_id`] and [`upsert`], so the id
/// whose artwork is written is always the entry that gets updated.
fn matching_entry(entries: &[(String, Value)], shortcut: &Shortcut) -> Option<usize> {
    entries
        .iter()
        .position(|(_, entry)| same_launch(entry, shortcut))
        .or_else(|| {
            // Never an entry that runs another product: two titles can share
            // a name, and each keeps its own shortcut.
            let product = launched_product(&shortcut.launch_options);
            entries.iter().position(|(_, entry)| {
                is_ferestre_shortcut(entry)
                    && entry.get("AppName").and_then(Value::as_str)
                        == Some(shortcut.app_name.as_str())
                    && entry
                        .get("LaunchOptions")
                        .and_then(Value::as_str)
                        .and_then(launched_product)
                        .is_none_or(|id| product.is_none_or(|own| id.eq_ignore_ascii_case(own)))
            })
        })
}

/// `shortcut`, renamed if it is new and its id is already another entry's.
///
/// Steam derives a shortcut's id from its executable and name, so two titles
/// sharing a name, for example two editions, would share an id and overwrite
/// each other's artwork. The one added later is named after its product id
/// too, "Name (9NXXXXXXXXXX)".
pub fn distinct(document: &Value, shortcut: &Shortcut) -> Shortcut {
    let mut shortcut = shortcut.clone();
    let Some(entries) = document.get("shortcuts").and_then(Value::as_map) else {
        return shortcut;
    };
    let Some(product) = launched_product(&shortcut.launch_options).map(str::to_string) else {
        return shortcut;
    };
    let renamed = format!("{} ({product})", shortcut.app_name);
    if let Some(at) = matching_entry(entries, &shortcut) {
        // Told apart before: it stays told apart.
        if entries[at].1.get("AppName").and_then(Value::as_str) == Some(&renamed) {
            shortcut.app_name = renamed;
        }
        return shortcut;
    }
    let taken = |shortcut: &Shortcut| {
        let id = shortcut.app_id() as i32;
        entries.iter().any(|(_, entry)| {
            entry.get("appid") == Some(&Value::Int(id))
                || entry.get("AppName").and_then(Value::as_str) == Some(&shortcut.app_name)
                    && entry.get("Exe").and_then(Value::as_str) == Some(&shortcut.exe)
        })
    };
    if taken(&shortcut) {
        shortcut.app_name = renamed;
    }
    shortcut
}

/// The product id in launch options of the form `run <id> ...`.
fn launched_product(options: &str) -> Option<&str> {
    let mut words = options.split_whitespace();
    (words.next() == Some("run"))
        .then(|| words.next())
        .flatten()
}

/// Whether an entry was written by Ferestre: it starts the launcher (`Exe` is
/// `ferestre` or a Ferestre AppImage), or it runs a product the way the
/// launcher's shortcuts do (`run <product id>`, or `run <local id>` for a
/// game Ferestre did not install). Steam import uses it to skip the
/// launcher's own shortcuts.
pub fn is_ferestre_shortcut(entry: &Value) -> bool {
    let exe = entry.get("Exe").and_then(Value::as_str).unwrap_or_default();
    let program = Path::new(exe.trim().trim_matches('"'))
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let launcher =
        program == "ferestre" || (program.ends_with(".appimage") && program.contains("ferestre"));
    let runs_a_product = entry
        .get("LaunchOptions")
        .and_then(Value::as_str)
        .is_some_and(|options| {
            let words: Vec<&str> = options.split_whitespace().collect();
            matches!(words.as_slice(), ["run", id]
                if crate::recipe::is_store_product_id(id) || crate::local::is_local_id(id))
        });
    launcher || runs_a_product
}

fn same_launch(entry: &Value, shortcut: &Shortcut) -> bool {
    !shortcut.launch_options.is_empty()
        && entry
            .get("LaunchOptions")
            .and_then(Value::as_str)
            .is_some_and(|options| {
                options
                    .split_whitespace()
                    .map(str::to_ascii_lowercase)
                    .eq(shortcut
                        .launch_options
                        .split_whitespace()
                        .map(str::to_ascii_lowercase))
            })
}

/// Existing Steam ids carry controller configurations, play history and art.
/// Editing the executable must not replace that identity with a newly derived id.
pub fn effective_app_id(document: &Value, shortcut: &Shortcut) -> u32 {
    match existing_shortcut(document, shortcut).and_then(|entry| entry.get("appid")) {
        Some(Value::Int(id)) if *id != 0 => *id as u32,
        _ => shortcut.app_id(),
    }
}

/// Add or replace a shortcut in a parsed `shortcuts.vdf`, keeping everything
/// else exactly as it was.
///
/// Matching uses the launch options, or the title of an entry Ferestre wrote,
/// preserving the existing app id and personal settings. Returns whether an
/// existing entry was updated.
pub fn upsert(document: &mut Value, shortcut: &Shortcut) -> Result<bool> {
    let shortcuts = document
        .as_map()
        .and_then(|entries| {
            entries
                .iter()
                .position(|(k, _)| k.eq_ignore_ascii_case("shortcuts"))
        })
        .ok_or_else(|| anyhow!("no \"shortcuts\" key: not a shortcuts.vdf"))?;
    let Value::Map(root) = document else {
        unreachable!("checked above");
    };
    let Value::Map(entries) = &mut root[shortcuts].1 else {
        bail!("\"shortcuts\" is not a map");
    };

    let existing = matching_entry(entries, shortcut);

    match existing {
        Some(at) => {
            // Replace only the fields we own. A person may have set tags, or
            // turned the overlay off; that is theirs, not ours to reset.
            let key = entries[at].0.clone();
            let mut merged = entries[at].1.clone();
            if let Value::Map(fields) = &mut merged {
                let ours = shortcut.to_value();
                for (name, value) in ours.as_map().unwrap_or(&[]) {
                    if !matches!(
                        name.as_str(),
                        "AppName" | "Exe" | "StartDir" | "LaunchOptions" | "icon"
                    ) {
                        // Missing appid is the sole exception; repair old entries.
                        if name == "appid"
                            && !fields
                                .iter()
                                .any(|(key, _)| key.eq_ignore_ascii_case("appid"))
                        {
                            fields.push((name.clone(), value.clone()));
                        }
                        continue;
                    }
                    if name == "icon" && shortcut.icon.is_empty() {
                        continue;
                    }
                    match fields
                        .iter_mut()
                        .find(|(k, _)| k.eq_ignore_ascii_case(name))
                    {
                        Some(slot) => slot.1 = value.clone(),
                        None => fields.push((name.clone(), value.clone())),
                    }
                }
            }
            entries[at] = (key, merged);
            Ok(true)
        }
        None => {
            // Steam keys entries by their position, as a decimal string.
            let index = entries.len();
            entries.push((index.to_string(), shortcut.to_value()));
            Ok(false)
        }
    }
}

/// Fully downloaded PNG assets. Steam stores library art next to shortcuts,
/// named by the *stored* unsigned app id (SGDBoop uses the same conventions).
#[derive(Debug, Default, Clone)]
pub struct ArtworkFiles {
    pub icon: Option<PathBuf>,
    pub portrait: Option<PathBuf>,
    pub landscape: Option<PathBuf>,
    pub hero: Option<PathBuf>,
    pub logo: Option<PathBuf>,
}

impl ArtworkFiles {
    /// The picture that stands for the game in a list: the portrait, else the
    /// icon.
    pub fn cover(&self) -> Option<&PathBuf> {
        self.portrait.as_ref().or(self.icon.as_ref())
    }
}

/// Fetch Store images off the UI thread, with persistent URL-keyed caching.
/// Missing or failed artwork never makes a runnable shortcut fail.
pub fn prepare_artwork(
    cache: &crate::catalog::Cache,
    product: &crate::catalog::Product,
    fallback_icon: Option<&Path>,
) -> (ArtworkFiles, Vec<String>) {
    use std::hash::{Hash, Hasher};
    let slots = [
        ("icon", product.image.as_deref(), 256, 256),
        ("portrait", product.artwork.portrait.as_deref(), 600, 900),
        ("landscape", product.artwork.landscape.as_deref(), 920, 430),
        ("hero", product.artwork.hero.as_deref(), 1920, 620),
        ("logo", product.artwork.logo.as_deref(), 640, 360),
    ];
    let fetched = std::thread::scope(|scope| {
        let workers: Vec<_> = slots
            .into_iter()
            .filter_map(|(kind, url, w, h)| {
                let url = url?;
                Some(scope.spawn(move || {
                    // Steam crops wide assets itself. Fetch their full width
                    // rather than shrinking a 16:9 source into a shallow box.
                    let mut params = vec![("format", "png".into()), ("w", w.to_string())];
                    if kind != "hero" && kind != "landscape" {
                        params.push(("h", h.to_string()));
                    }
                    let url = crate::http::with_params(url, &params);
                    let mut hash = std::collections::hash_map::DefaultHasher::new();
                    url.hash(&mut hash);
                    let dir = cache.dir().join("steam-artwork");
                    let path = dir.join(format!("{kind}-{:016x}.png", hash.finish()));
                    let result = crate::http::download(&url, &path).and_then(|()| {
                        let bytes = std::fs::read(&path)?;
                        if !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
                            let _ = std::fs::remove_file(&path);
                            bail!("{kind}: the image server did not return a PNG");
                        }
                        Ok(path)
                    });
                    (kind, result)
                }))
            })
            .collect();
        workers
            .into_iter()
            .map(|worker| worker.join())
            .collect::<Vec<_>>()
    });
    let mut files = ArtworkFiles::default();
    let mut failures = Vec::new();
    for result in fetched {
        match result {
            Ok((kind, Ok(path))) => match kind {
                "icon" => files.icon = Some(path),
                "portrait" => files.portrait = Some(path),
                "landscape" => files.landscape = Some(path),
                "hero" => files.hero = Some(path),
                "logo" => files.logo = Some(path),
                _ => unreachable!(),
            },
            Ok((_, Err(error))) => failures.push(error.to_string()),
            Err(_) => failures.push("an artwork download failed".into()),
        }
    }
    if files.icon.is_none() {
        files.icon = fallback_icon
            .filter(|path| path.is_file())
            .map(Path::to_path_buf);
    }
    (files, failures)
}

/// Fill missing artwork for this Steam account. Keep personal artwork and copy
/// the icon into Steam's own persistent directory so cache cleanup cannot break it.
pub fn install_artwork(
    shortcut_file: &Path,
    app_id: u32,
    files: &ArtworkFiles,
) -> (Option<PathBuf>, Vec<String>) {
    let grid = shortcut_file
        .parent()
        .unwrap_or(Path::new("."))
        .join("grid");
    let mut icon = None;
    let mut failures = Vec::new();
    for (suffix, source) in [
        ("_icon", &files.icon),
        ("p", &files.portrait),
        ("", &files.landscape),
        ("_hero", &files.hero),
        ("_logo", &files.logo),
    ] {
        let stem = format!("{app_id}{suffix}");
        let existing = ["png", "jpg", "jpeg", "webp", "ico"]
            .into_iter()
            .map(|ext| grid.join(format!("{stem}.{ext}")))
            .find(|path| path.is_file());
        if let Some(path) = existing {
            if suffix == "_icon" {
                icon = Some(path);
            }
            continue;
        }
        let Some(source) = source else { continue };
        let destination = grid.join(format!("{stem}.png"));
        match std::fs::read(source)
            .map_err(anyhow::Error::from)
            .and_then(|bytes| crate::cache::write(&destination, &bytes))
        {
            Ok(()) if suffix == "_icon" => icon = Some(destination),
            Ok(()) => {}
            Err(error) => failures.push(format!("{suffix}: {error}")),
        }
    }
    (icon, failures)
}

/// An empty `shortcuts.vdf`, for the case where there is not one yet.
pub fn empty_document() -> Value {
    Value::Map(vec![("shortcuts".into(), Value::Map(vec![]))])
}

/// Every Steam account on this machine that could hold shortcuts.
///
/// More than one is normal -- a second account, or a leftover from a reinstall
/// -- and guessing wrong writes a shortcut into a library nobody opens, which
/// looks exactly like the feature not working.
pub fn shortcut_files(steam_dir: &Path) -> Vec<PathBuf> {
    let userdata = steam_dir.join("userdata");
    let Ok(entries) = std::fs::read_dir(&userdata) else {
        return Vec::new();
    };
    let mut found: BTreeMap<String, PathBuf> = BTreeMap::new();
    for entry in entries.flatten() {
        let id = entry.file_name().to_string_lossy().to_string();
        // "0" and "anonymous" are Steam's own, not a person's.
        if !id.chars().all(|c| c.is_ascii_digit()) || id == "0" {
            continue;
        }
        let config = entry.path().join("config");
        if config.is_dir() {
            found.insert(id, config.join("shortcuts.vdf"));
        }
    }
    found.into_values().collect()
}

/// Every Steam library of the install at `root`: `root` itself first, then
/// each library named in `steamapps/libraryfolders.vdf` (the current
/// `"N" { "path" "…" }` shape and the older `"N" "…"` one). Only directories
/// that exist, each once by its real path. Read only.
pub fn libraries(root: &Path) -> Vec<PathBuf> {
    let mut found = vec![root.to_path_buf()];
    let file = root.join("steamapps").join("libraryfolders.vdf");
    if let Some(folders) = std::fs::read_to_string(&file)
        .ok()
        .and_then(|text| crate::vdf::parse(&text).ok())
        .and_then(|doc| doc.get("libraryfolders").cloned())
    {
        for (key, value) in folders.as_map().unwrap_or_default() {
            if key.is_empty() || !key.bytes().all(|b| b.is_ascii_digit()) {
                continue;
            }
            let path = match value {
                Value::Str(path) => Some(path.as_str()),
                Value::Map(_) => value.get("path").and_then(Value::as_str),
                _ => None,
            };
            if let Some(path) = path.filter(|p| !p.is_empty()) {
                found.push(PathBuf::from(path));
            }
        }
    }
    let mut seen = std::collections::BTreeSet::new();
    found
        .into_iter()
        .filter(|dir| dir.is_dir())
        .filter(|dir| seen.insert(dir.canonicalize().unwrap_or_else(|_| dir.clone())))
        .collect()
}

/// Read a shortcuts file, or hand back an empty document when there is none.
pub fn load(path: &Path) -> Result<Value> {
    match std::fs::read(path) {
        Ok(bytes) if bytes.is_empty() => Ok(empty_document()),
        Ok(bytes) => parse(&bytes),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(empty_document()),
        Err(e) => Err(anyhow!("{}: {e}", path.display())),
    }
}

/// Write a shortcuts file, keeping copies of what was there.
///
/// The backup is the point. This is Steam's file and it holds shortcuts the
/// launcher knows nothing about; if the write is wrong, "restore the .bak" has
/// to be an answer that exists. So `.vdf.bak` is the file as it was before
/// Ferestre first wrote it and is never replaced -- refreshing it on every save
/// meant a second save threw away the only copy of a mistake's victim -- and
/// `.vdf.prev` is the file as it was before this save.
pub fn save(path: &Path, document: &Value) -> Result<()> {
    let bytes = serialise(document)?;

    // Read back what we are about to write, before anything on disk moves.
    // Steam does not report a file it cannot parse -- it silently shows no
    // shortcuts at all -- so a serialiser bug is invisible until someone
    // notices their library is empty, by which time the backup may have been
    // replaced too. One missing terminator byte did exactly that. This makes
    // that class of bug a failed save instead of a lost library.
    match parse(&bytes) {
        Ok(read_back) if read_back == *document => {}
        Ok(_) => bail!("refusing to write: the file would not read back as what it holds"),
        Err(e) => bail!("refusing to write a file we cannot parse ourselves: {e}"),
    }

    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(path).map_or(0o666, |m| m.permissions().mode() & 0o777);
    // Only back up a file that still parses. A backup is worth having because
    // it can be restored; replacing a good one with something unreadable would
    // take away the answer it exists to provide.
    if let Some(old) = std::fs::read(path).ok().filter(|old| parse(old).is_ok()) {
        let first = path.with_extension("vdf.bak");
        if !first.exists() {
            crate::cache::write_mode(&first, &old, mode)?;
        }
        crate::cache::write_mode(&path.with_extension("vdf.prev"), &old, mode)?;
    }
    // Written beside the file, flushed, then renamed over it: a crash leaves
    // either the old file or the new one, never half of one.
    crate::cache::write_mode(path, &bytes, mode)
}

/// Whether Steam is running, because it rewrites `shortcuts.vdf` from memory
/// when it exits and would discard anything written underneath it.
pub fn is_running() -> bool {
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return false;
    };
    entries.flatten().any(|entry| {
        let name = entry.file_name();
        let Some(pid) = name.to_str() else {
            return false;
        };
        if !pid.chars().all(|c| c.is_ascii_digit()) {
            return false;
        }
        // `comm` is the executable name only, so this cannot be fooled by a
        // command line that merely mentions Steam -- which is exactly what the
        // launcher's own process looks like.
        std::fs::read_to_string(entry.path().join("comm"))
            .map(|comm| comm.trim() == "steam")
            .unwrap_or(false)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A shortcuts.vdf with one entry, built the way Steam builds one.
    fn sample() -> Vec<u8> {
        let mut out = Vec::new();
        out.push(TYPE_MAP);
        out.extend_from_slice(b"shortcuts\0");
        out.push(TYPE_MAP);
        out.extend_from_slice(b"0\0");
        out.push(TYPE_STRING);
        out.extend_from_slice(b"AppName\0Someone Elses Game\0");
        out.push(TYPE_STRING);
        out.extend_from_slice(b"Exe\0\"/usr/bin/thing\"\0");
        out.push(TYPE_INT32);
        out.extend_from_slice(b"IsHidden\0");
        out.extend_from_slice(&0i32.to_le_bytes());
        out.push(TYPE_MAP);
        out.extend_from_slice(b"tags\0");
        out.push(TYPE_STRING);
        out.extend_from_slice(b"0\0favourite\0");
        out.push(END_MAP); // tags
        out.push(END_MAP); // the "0" entry
        out.push(END_MAP); // the shortcuts map
        out.push(END_MAP); // the document around it -- Steam writes this, and
                           // a sample without it let a serialiser that dropped
                           // it pass a byte-for-byte round-trip test
        out
    }

    #[test]
    fn maps_without_end_are_an_error_and_not_a_crash() {
        let nested = |depth: usize| {
            let mut bytes = [TYPE_MAP, b'a', 0].repeat(depth);
            bytes.extend(vec![END_MAP; depth + 1]);
            bytes
        };
        let deep = nested(MAX_DEPTH);
        assert_eq!(serialise(&parse(&deep).unwrap()).unwrap(), deep);
        assert!(parse(&nested(MAX_DEPTH + 1)).is_err());
        assert!(parse(&nested(200_000)).is_err());
    }

    #[test]
    fn a_document_survives_a_round_trip_byte_for_byte() {
        let bytes = sample();
        let document = parse(&bytes).expect("parses");
        assert_eq!(serialise(&document).expect("serialises"), bytes);
    }

    #[test]
    fn nested_values_come_back_as_written() {
        let document = parse(&sample()).expect("parses");
        let entry = document.get("shortcuts").unwrap().get("0").unwrap();
        assert_eq!(
            entry.get("AppName").unwrap().as_str(),
            Some("Someone Elses Game")
        );
        assert_eq!(entry.get("IsHidden"), Some(&Value::Int(0)));
        assert_eq!(
            entry.get("tags").unwrap().get("0").unwrap().as_str(),
            Some("favourite")
        );
        assert_eq!(
            entry.get("appname").unwrap().as_str(),
            Some("Someone Elses Game"),
            "Steam has spelled these keys both ways"
        );
    }

    /// The file belongs to Steam and holds shortcuts we know nothing about.
    #[test]
    fn adding_a_shortcut_leaves_every_other_entry_untouched() {
        let mut document = parse(&sample()).expect("parses");
        let shortcut = Shortcut::new(
            "Test Title",
            Path::new("/opt/ferestre/bin/ferestre"),
            Path::new("/opt/ferestre/bin"),
            "run 9ZZTESTGAME1",
        );
        assert!(
            !upsert(&mut document, &shortcut).expect("adds"),
            "a new entry"
        );

        let shortcuts = document.get("shortcuts").unwrap();
        assert_eq!(shortcuts.as_map().unwrap().len(), 2);
        let theirs = shortcuts.get("0").unwrap();
        assert_eq!(
            theirs.get("AppName").unwrap().as_str(),
            Some("Someone Elses Game")
        );
        assert_eq!(
            theirs.get("tags").unwrap().get("0").unwrap().as_str(),
            Some("favourite")
        );

        let ours = shortcuts.get("1").unwrap();
        assert_eq!(ours.get("AppName").unwrap().as_str(), Some("Test Title"));
        assert_eq!(
            ours.get("Exe").unwrap().as_str(),
            Some("\"/opt/ferestre/bin/ferestre\"")
        );
        assert_eq!(
            ours.get("LaunchOptions").unwrap().as_str(),
            Some("run 9ZZTESTGAME1")
        );
    }

    /// Adding the same title twice must update the entry, not duplicate it --
    /// and must not stamp on settings the person changed themselves.
    #[test]
    fn adding_the_same_title_twice_updates_and_keeps_their_settings() {
        let mut document = empty_document();
        let first = Shortcut::new(
            "Test Title",
            Path::new("/old/ferestre"),
            Path::new("/old"),
            "run 9ZZTESTGAME1",
        );
        assert!(!upsert(&mut document, &first).expect("adds"));

        // Stand in for a person turning the overlay off and tagging it.
        let Value::Map(root) = &mut document else {
            unreachable!()
        };
        let Value::Map(entries) = &mut root[0].1 else {
            unreachable!()
        };
        let Value::Map(fields) = &mut entries[0].1 else {
            unreachable!()
        };
        for (key, value) in fields.iter_mut() {
            match key.as_str() {
                "AllowOverlay" => *value = Value::Int(0),
                "LastPlayTime" => *value = Value::Int(123456),
                "tags" => *value = Value::Map(vec![("0".into(), Value::Str("ferestre".into()))]),
                _ => {}
            }
        }

        let moved = Shortcut::new(
            "Renamed Test Title",
            Path::new("/new/ferestre"),
            Path::new("/new"),
            "run 9ZZTESTGAME1",
        );
        assert!(
            upsert(&mut document, &moved).expect("updates"),
            "replaced, not added"
        );

        let shortcuts = document.get("shortcuts").unwrap();
        assert_eq!(shortcuts.as_map().unwrap().len(), 1, "not duplicated");
        let entry = shortcuts.get("0").unwrap();
        assert_eq!(
            entry.get("Exe").unwrap().as_str(),
            Some("\"/new/ferestre\"")
        );
        assert_eq!(
            entry.get("AppName").unwrap().as_str(),
            Some("Renamed Test Title")
        );
        assert_eq!(
            entry.get("appid"),
            Some(&Value::Int(first.app_id() as i32)),
            "Steam identity and controller settings survive an executable change"
        );
        assert_eq!(effective_app_id(&document, &moved), first.app_id());
        assert_eq!(entry.get("LastPlayTime"), Some(&Value::Int(123456)));
        assert_eq!(
            entry.get("AllowOverlay"),
            Some(&Value::Int(0)),
            "their setting stands"
        );
        assert_eq!(
            entry.get("tags").unwrap().get("0").unwrap().as_str(),
            Some("ferestre")
        );
    }

    /// A path with a space in it is the normal case, and an unquoted one fails
    /// to launch with no error anyone can see.
    #[test]
    fn artwork_is_cached_and_installed_for_the_stored_shortcut_id() {
        use std::io::{Read, Write};
        const PNG: &[u8] = include_bytes!("../tests/fixtures/steam-art.png");
        let dir = std::env::temp_dir().join(format!("ferestre-steam-art-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/art", server.local_addr().unwrap());
        let worker = std::thread::spawn(move || {
            for _ in 0..5 {
                let (mut stream, _) = server.accept().unwrap();
                let mut request = [0; 4096];
                assert!(stream.read(&mut request).unwrap() > 0);
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    PNG.len()
                )
                .unwrap();
                stream.write_all(PNG).unwrap();
            }
        });
        let cache = crate::catalog::Cache::new(dir.join("cache"));
        let product = serde_json::from_value(serde_json::json!({
            "product_id":"9ZZTESTART1", "name":"Art Game", "image":url,
            "artwork":{"portrait":url,"landscape":url,"hero":url,"logo":url}
        }))
        .unwrap();
        let (files, failures) = prepare_artwork(&cache, &product, None);
        assert!(failures.is_empty(), "{failures:?}");
        worker.join().unwrap(); // The server closes: a warm lookup cannot refetch.
        let (warm, failures) = prepare_artwork(&cache, &product, None);
        assert!(
            failures.is_empty(),
            "cached assets must work offline: {failures:?}"
        );
        assert_eq!(warm.icon, files.icon);
        let shortcut_file = dir.join("userdata/1/config/shortcuts.vdf");
        let app_id = 3212345678;
        let (icon, failures) = install_artwork(&shortcut_file, app_id, &files);
        assert!(failures.is_empty());
        let grid = shortcut_file.parent().unwrap().join("grid");
        assert_eq!(icon, Some(grid.join(format!("{app_id}_icon.png"))));
        for suffix in ["_icon", "p", "", "_hero", "_logo"] {
            assert_eq!(
                std::fs::read(grid.join(format!("{app_id}{suffix}.png"))).unwrap(),
                PNG
            );
        }
        // Re-adding fills gaps while leaving personal art intact.
        let custom = grid.join(format!("{app_id}p.png"));
        std::fs::write(&custom, b"personal cover").unwrap();
        install_artwork(&shortcut_file, app_id, &files);
        assert_eq!(std::fs::read(custom).unwrap(), b"personal cover");
        let unavailable = dir.join("missing.png");
        let (icon, failures) = install_artwork(
            &dir.join("userdata/2/config/shortcuts.vdf"),
            app_id,
            &ArtworkFiles {
                icon: files.icon.clone(),
                hero: Some(unavailable),
                ..Default::default()
            },
        );
        assert!(
            icon.unwrap().is_file(),
            "one missing asset must not discard the icon"
        );
        assert_eq!(failures.len(), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn paths_are_quoted() {
        let shortcut = Shortcut::new(
            "Test Title",
            Path::new("/home/someone/My Games/ferestre"),
            Path::new("/home/someone/My Games"),
            "",
        );
        assert_eq!(shortcut.exe, "\"/home/someone/My Games/ferestre\"");
        assert_eq!(shortcut.start_dir, "\"/home/someone/My Games\"");
    }

    /// Steam derives the id this way, so artwork and `steam://` URLs only line
    /// up if we derive the same number.
    #[test]
    fn the_app_id_is_derived_the_way_steam_derives_it() {
        let id = shortcut_app_id("\"/opt/ferestre/bin/ferestre\"", "Test Title");
        assert_eq!(id & 0x8000_0000, 0x8000_0000, "the high bit is always set");
        assert_eq!(
            id,
            shortcut_app_id("\"/opt/ferestre/bin/ferestre\"", "Test Title"),
            "stable"
        );
        assert_ne!(
            id,
            shortcut_app_id("\"/opt/ferestre/bin/ferestre\"", "Other Title")
        );
    }

    #[test]
    fn crc32_matches_the_known_vector() {
        assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
    }

    /// A file we do not fully understand is one we must not rewrite.
    #[test]
    fn an_unknown_value_type_is_refused_rather_than_skipped() {
        let mut bytes = Vec::new();
        bytes.push(TYPE_MAP);
        bytes.extend_from_slice(b"shortcuts\0");
        bytes.push(0x07);
        bytes.extend_from_slice(b"mystery\0");
        assert!(parse(&bytes).is_err());

        assert!(parse(b"").is_err());
        assert!(parse(b"\x01not-a-map\0").is_err());
    }

    /// The bug that emptied a real library: Steam's file ends with the
    /// `shortcuts` map's terminator *and* the document's own. Reading only the
    /// inner map left the last byte behind and writing it back produced a file
    /// one byte short, which Steam answers by showing no shortcuts at all --
    /// so adding one destroyed the other thirteen.
    #[test]
    fn the_documents_own_terminator_is_read_and_written_back() {
        let bytes = sample();
        assert_eq!(
            bytes.iter().rev().take_while(|b| **b == END_MAP).count(),
            4,
            "a Steam file closes tags, the entry, the shortcuts map and the document"
        );

        let document = parse(&bytes).expect("parses");
        let written = serialise(&document).expect("serialises");
        assert_eq!(written.len(), bytes.len(), "a byte short is a lost library");
        assert_eq!(written, bytes);
    }

    /// A file we cannot account for every byte of is one we must not rewrite:
    /// writing back what we understood would silently drop the rest.
    #[test]
    fn a_document_with_bytes_left_over_is_refused() {
        let mut trailing = sample();
        trailing.push(END_MAP);
        assert!(parse(&trailing).is_err());

        let mut truncated = sample();
        truncated.pop();
        assert!(
            parse(&truncated).is_err(),
            "a file missing the document terminator is truncated, not a shape to guess at"
        );
    }

    /// save() reads back what it is about to write. Steam does not report a
    /// file it cannot parse -- it just shows nothing -- so the check has to
    /// happen here, before anything on disk moves.
    #[test]
    fn saving_refuses_a_document_that_would_not_read_back() {
        let directory = std::env::temp_dir().join(format!(
            "ferestre-steam-test-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&directory).expect("temp dir");
        let path = directory.join("shortcuts.vdf");

        let good = parse(&sample()).expect("parses");
        save(&path, &good).expect("a well-formed document saves");
        assert_eq!(std::fs::read(&path).expect("written"), sample());

        // A key holding an interior NUL serialises to something that reads back
        // as a different document, so the write must be refused outright.
        let bad = Value::Map(vec![(
            "shortcuts".into(),
            Value::Map(vec![("0\u{0}injected".into(), Value::Str("x".into()))]),
        )]);
        assert!(save(&path, &bad).is_err(), "a lossy write must not happen");
        assert_eq!(
            std::fs::read(&path).expect("still there"),
            sample(),
            "a refused write leaves the previous file alone"
        );

        let _ = std::fs::remove_dir_all(&directory);
    }

    /// A person's own shortcut that happens to share the title's name --
    /// made by hand, or by Lutris or Heroic -- is not Ferestre's to replace,
    /// and its art slots are not Ferestre's to fill.
    #[test]
    fn someone_elses_shortcut_with_the_same_name_is_left_alone() {
        let mut document = parse(&sample()).expect("parses");
        let before = document.clone();
        let shortcut = Shortcut::new(
            "Someone Elses Game",
            Path::new("/usr/bin/ferestre"),
            Path::new("/usr/bin"),
            "run 9ZZTESTGAME1",
        );
        assert!(existing_shortcut(&document, &shortcut).is_none());
        assert_eq!(effective_app_id(&document, &shortcut), shortcut.app_id());
        assert!(
            !upsert(&mut document, &shortcut).expect("adds"),
            "added, not replaced"
        );
        let shortcuts = document.get("shortcuts").unwrap();
        assert_eq!(shortcuts.as_map().unwrap().len(), 2);
        assert_eq!(
            shortcuts.get("0"),
            before.get("shortcuts").unwrap().get("0"),
            "their entry is exactly as it was"
        );
    }

    /// The name fallback exists for Ferestre's own older entries, whose launch
    /// options no longer match, and it still finds them.
    #[test]
    fn an_older_ferestre_entry_is_still_found_by_name() {
        for (exe, options) in [
            ("\"/home/a/Apps/Ferestre-0.1.2-x86_64.AppImage\"", ""),
            ("\"/usr/bin/ferestre\"", "--verbose run 9ZZTESTGAME1"),
        ] {
            let mut document = empty_document();
            let Value::Map(root) = &mut document else {
                unreachable!()
            };
            root[0].1 = Value::Map(vec![(
                "0".into(),
                Value::Map(vec![
                    ("appid".into(), Value::Int(-123)),
                    ("AppName".into(), Value::Str("Test Title".into())),
                    ("Exe".into(), Value::Str(exe.into())),
                    ("LaunchOptions".into(), Value::Str(options.into())),
                ]),
            )]);
            let shortcut = Shortcut::new(
                "Test Title",
                Path::new("/usr/bin/ferestre"),
                Path::new("/usr/bin"),
                "run 9ZZTESTGAME1",
            );
            assert_eq!(
                effective_app_id(&document, &shortcut),
                -123i32 as u32,
                "{exe}"
            );
            assert!(upsert(&mut document, &shortcut).expect("updates"), "{exe}");
            assert_eq!(
                document.get("shortcuts").unwrap().as_map().unwrap().len(),
                1
            );
        }
    }

    /// Two products can share a display name, for example two editions.
    /// Each keeps its own shortcut, whichever is added first.
    #[test]
    fn titles_sharing_a_name_keep_their_own_shortcuts() {
        let mut document = empty_document();
        let shortcut = |id: &str| {
            Shortcut::new(
                "Same Name",
                Path::new("/usr/bin/ferestre"),
                Path::new("/usr/bin"),
                format!("run {id}"),
            )
        };
        let (first, second) = (shortcut("9ZZTESTGAME1"), shortcut("9ZZTESTGAME2"));
        assert_eq!(
            distinct(&document, &first),
            first,
            "nothing to tell apart yet"
        );
        assert!(!upsert(&mut document, &first).expect("adds"));
        assert!(existing_shortcut(&document, &second).is_none());
        let second = distinct(&document, &second);
        assert_eq!(second.app_name, "Same Name (9ZZTESTGAME2)");
        assert_ne!(
            second.app_id(),
            first.app_id(),
            "its own id, so its own art"
        );
        assert!(
            !upsert(&mut document, &second).expect("adds"),
            "the second is added, not written over the first"
        );
        assert_eq!(
            distinct(&document, &first),
            first,
            "an update keeps its name"
        );
        assert_eq!(distinct(&document, &second), second);
        assert_eq!(
            distinct(&document, &shortcut("9ZZTESTGAME2")),
            second,
            "added again under its plain name, it keeps the one it was given"
        );
        assert!(upsert(&mut document, &first).expect("updates"));
        assert!(upsert(&mut document, &second).expect("updates"));
        let entries = document.get("shortcuts").unwrap().as_map().unwrap();
        let launched: Vec<_> = entries
            .iter()
            .filter_map(|(_, entry)| entry.get("LaunchOptions").and_then(Value::as_str))
            .collect();
        assert_eq!(launched, ["run 9ZZTESTGAME1", "run 9ZZTESTGAME2"]);
    }

    /// A shortcut whose path is not UTF-8 used to be written back with
    /// replacement characters, pointing it at a path that does not exist.
    #[test]
    fn a_path_that_is_not_utf8_is_written_back_unchanged() {
        let mut bytes = Vec::new();
        bytes.push(TYPE_MAP);
        bytes.extend_from_slice(b"shortcuts\0");
        bytes.push(TYPE_MAP);
        bytes.extend_from_slice(b"0\0");
        bytes.push(TYPE_STRING);
        bytes.extend_from_slice(b"AppName\0Caf\xe9 Game\0");
        bytes.push(TYPE_STRING);
        bytes.extend_from_slice(b"Exe\0\"/games/caf\xe9/run\"\0");
        bytes.push(END_MAP);
        bytes.push(END_MAP);
        bytes.push(END_MAP);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("shortcuts.vdf");
        std::fs::write(&path, &bytes).unwrap();

        let mut document = load(&path).expect("parses");
        assert_eq!(
            serialise(&document).unwrap(),
            bytes,
            "a byte-for-byte round trip"
        );
        let theirs = document.get("shortcuts").unwrap().get("0").unwrap();
        assert_eq!(
            theirs.get("Exe"),
            Some(&Value::Bytes(b"\"/games/caf\xe9/run\"".to_vec()))
        );
        assert_eq!(theirs.get("Exe").unwrap().as_str(), None);

        let shortcut = Shortcut::new(
            "Test Title",
            Path::new("/usr/bin/ferestre"),
            Path::new("/usr/bin"),
            "run 9ZZTESTGAME1",
        );
        upsert(&mut document, &shortcut).unwrap();
        save(&path, &document).unwrap();
        let written = std::fs::read(&path).unwrap();
        let original: &[u8] = b"\"/games/caf\xe9/run\"";
        assert!(
            written.windows(original.len()).any(|w| w == original),
            "the other shortcut's path keeps its original bytes"
        );
        assert!(!written.windows(3).any(|w| w == "\u{fffd}".as_bytes()));

        // A key that is not UTF-8 is refused rather than guessed at.
        let mut bad_key = bytes.clone();
        let at = bad_key.windows(7).position(|w| w == b"AppName").unwrap();
        bad_key[at] = 0xff;
        assert!(parse(&bad_key).is_err());
    }

    /// `.vdf.bak` is the file before Ferestre ever wrote it and stays that
    /// way; `.vdf.prev` is the file before the latest save.
    #[test]
    fn the_first_backup_survives_later_saves() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("shortcuts.vdf");
        std::fs::write(&path, sample()).unwrap();
        let mut document = load(&path).unwrap();
        let mut states = vec![sample()];
        for (n, id) in ["9ZZTESTGAME1", "9ZZTESTGAME2", "9ZZTESTGAME3"]
            .into_iter()
            .enumerate()
        {
            let shortcut = Shortcut::new(
                format!("Title {n}"),
                Path::new("/usr/bin/ferestre"),
                Path::new("/usr/bin"),
                format!("run {id}"),
            );
            upsert(&mut document, &shortcut).unwrap();
            save(&path, &document).unwrap();
            states.push(std::fs::read(&path).unwrap());
        }
        assert_eq!(
            std::fs::read(path.with_extension("vdf.bak")).unwrap(),
            sample()
        );
        assert_eq!(
            std::fs::read(path.with_extension("vdf.prev")).unwrap(),
            states[states.len() - 2]
        );
        let mut names: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect();
        names.sort();
        assert_eq!(
            names,
            ["shortcuts.vdf", "shortcuts.vdf.bak", "shortcuts.vdf.prev"]
        );
    }

    #[test]
    fn a_missing_file_reads_as_an_empty_document() {
        let document = load(Path::new("/nonexistent/shortcuts.vdf")).expect("no file is fine");
        assert_eq!(document, empty_document());
        assert!(document
            .get("shortcuts")
            .unwrap()
            .as_map()
            .unwrap()
            .is_empty());
    }

    #[test]
    fn a_shortcut_that_runs_a_local_game_is_ferestres() {
        let entry = |options: &str| {
            Value::Map(vec![
                ("Exe".into(), Value::Str("\"/usr/bin/env\"".into())),
                ("LaunchOptions".into(), Value::Str(options.into())),
            ])
        };
        assert!(is_ferestre_shortcut(&entry("run LOCAL-STEAM-12")));
        assert!(is_ferestre_shortcut(&entry("run 9NBLGGH2JHXJ")));
        assert!(!is_ferestre_shortcut(&entry("%command% -dx12")));
    }

    #[test]
    fn libraries_come_from_both_libraryfolders_formats() {
        let root = tempfile::tempdir().unwrap();
        let new_lib = tempfile::tempdir().unwrap();
        let old_lib = tempfile::tempdir().unwrap();
        let steamapps = root.path().join("steamapps");
        std::fs::create_dir_all(&steamapps).unwrap();
        std::fs::write(
            steamapps.join("libraryfolders.vdf"),
            format!(
                "\"libraryfolders\"\n{{\n\t\"0\"\n\t{{\n\t\t\"path\"\t\t\"{root}\"\n\t}}\n\
                 \t\"1\"\n\t{{\n\t\t\"path\"\t\t\"{new}\"\n\t\t\"apps\" {{ \"10\" \"1\" }}\n\t}}\n\
                 \t\"2\" {{ \"path\" \"/nonexistent/ferestre/library\" }}\n\
                 \t\"contentstatsid\" \"-123\"\n}}\n",
                root = root.path().display(),
                new = new_lib.path().display()
            ),
        )
        .unwrap();
        let found = libraries(root.path());
        assert_eq!(
            found,
            [root.path().to_path_buf(), new_lib.path().to_path_buf()]
        );

        std::fs::write(
            steamapps.join("libraryfolders.vdf"),
            format!(
                "\"LibraryFolders\"\n{{\n\t\"TimeNextStatsReport\"\t\"1\"\n\
                 \t\"ContentStatsID\"\t\"-1\"\n\t\"1\"\t\"{old}\"\n\
                 \t\"2\"\t\"/nonexistent/ferestre/old\"\n}}\n",
                old = old_lib.path().display()
            ),
        )
        .unwrap();
        assert_eq!(
            libraries(root.path()),
            [root.path().to_path_buf(), old_lib.path().to_path_buf()]
        );
        // No file: the root alone.
        let bare = tempfile::tempdir().unwrap();
        assert_eq!(libraries(bare.path()), [bare.path().to_path_buf()]);
    }
}
