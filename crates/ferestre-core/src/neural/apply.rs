//! Turning neural rendering on and off for one game, and keeping it right
//! before every launch.
//!
//! The mod goes into the executable's own folder. Before upstream's
//! `install.sh` writes there, whatever it would overwrite that is not
//! Ferestre's own (another mod's `dxgi.dll`, a `ReShade.ini`, a
//! `reshade-shaders/` folder) is copied into [`BACKUP_DIR`] and listed in its
//! `manifest.json`, so turning it off puts back byte-identical files. A
//! restore validates that manifest whole before it deletes anything.
//!
//! An install over Ferestre's own earlier one (a newer package, or files a
//! game update took away) keeps the person's settings and what they added to
//! the mod's folders, although `install.sh` writes fresh ones. So does a launch
//! that takes the mod out: these files wait in [`KEPT_DIR`]. A run may be cut
//! off or the disk full at any step, so they are moved, never deleted.
//!
//! The anti-cheat gate runs on enable and before every launch: a kernel-level
//! anti-cheat Proton cannot run refuses outright, any other needs an
//! acknowledgement remembered per game and anti-cheat.

use super::detect::{self, Detected};
use super::package::{self, RouteFile};
use super::state::{self, Entry};
use super::{hardware, models, Arch, Context, Expect, ModelFile, Network, Route};
use crate::anticheat::{self, Detection};
use anyhow::{anyhow, bail, Context as _, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};

/// Where the person's files are kept while the mod is in, inside the
/// executable's folder.
pub const BACKUP_DIR: &str = ".ferestre-dlssnr-backup";
/// The list of what upstream's `install.sh` wrote, in the executable's folder.
pub const INSTALL_MANIFEST: &str = "dlssnr-amd-install.txt";
const BACKUP_MANIFEST: &str = "manifest.json";
const BACKUP_SCHEMA: u32 = 1;
/// Beside [`BACKUP_DIR`], what the person changed in the mod or added to it. It
/// waits there from before `install.sh` runs until the next install gives it
/// back. Only turning the mod off by hand deletes it.
pub const KEPT_DIR: &str = ".ferestre-dlssnr-kept";
const INI: &str = "dlssnr-amd.ini";
const OPTISCALER_INI: &str = "OptiScaler.ini";
/// The settings of the mod, and of OptiScaler and ReShade, which load it. An
/// install writes them afresh.
const INIS: [&str; 4] = [INI, OPTISCALER_INI, "ReShade.ini", "ReShadePreset.ini"];
/// The one value in `OptiScaler.ini` the mod does not work without, as
/// [`ini_key`] has it: OptiScaler loads the mod as a plugin.
const NEEDED: (&str, &str) = ("plugins", "loadasiplugins");
/// Where, inside [`KEPT_DIR`], the person's files from the mod's folders wait.
const ADDED: &str = "added";
/// Where the ones that could not go back stay.
const ADDED_OLD: &str = "added.old";
const INT4_MODEL: &str = "dlssnr-amd/CC_SILVER_AARDWOLD_OPTIMIZED_INT4.bin";
const INT4_LAYER_DIR: &str = "dlssnr-amd/int4/layer";
const INT4_LAYER: &str = "VK_LAYER_DLSSNR_int4";
const LOG_TAIL: usize = 20;

/// The folder the executable is in: where the mod goes. A relative
/// executable (Windows or POSIX separators) is under `game_dir`; an absolute
/// one is taken as it is.
pub fn exe_dir(game_dir: &Path, executable: &str) -> PathBuf {
    let exe = PathBuf::from(executable.replace('\\', "/"));
    let full = if exe.is_absolute() {
        exe
    } else {
        game_dir.join(exe)
    };
    full.parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| game_dir.to_path_buf())
}

/// What the anti-cheat found in a game allows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Gate {
    Allowed,
    /// Anti-cheats the person has not acknowledged for this game. A
    /// kernel-level one Proton cannot run (Ricochet, Vanguard) is among them
    /// too: the build may be an offline one, and the risk is the person's to
    /// take, with the strongest warning ([`kernel_risk`]).
    NeedsAcknowledgement(Vec<&'static str>),
}

/// The kernel-level anti-cheats Proton cannot run among `found`: the ones an
/// online build of the game would most likely ban for.
pub fn kernel_risk(found: &[Detection]) -> Vec<&'static str> {
    let mut names: Vec<&'static str> = Vec::new();
    for d in found.iter().filter(|d| d.kernel && !d.proton_runtime) {
        if !names.contains(&d.name) {
            names.push(d.name);
        }
    }
    names
}

pub fn gate(found: &[Detection], acknowledged: &BTreeSet<String>) -> Gate {
    let mut unacknowledged: Vec<&'static str> = Vec::new();
    for detection in found {
        if !acknowledged.contains(detection.name) && !unacknowledged.contains(&detection.name) {
            unacknowledged.push(detection.name);
        }
    }
    if !unacknowledged.is_empty() {
        Gate::NeedsAcknowledgement(unacknowledged)
    } else {
        Gate::Allowed
    }
}

/// Why a launch does not get neural rendering, or `None` when it may.
fn gate_reason(gate: &Gate) -> Option<String> {
    match gate {
        Gate::Allowed => None,
        Gate::NeedsAcknowledgement(names) => Some(format!(
            "{} was found and is not acknowledged for this game; to use neural rendering anyway, \
             turn it on again with --accept-anticheat-risk",
            names.join(", ")
        )),
    }
}

fn game_name(game_dir: &Path, key: &str) -> String {
    game_dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| key.to_string())
}

fn log_file(ctx: &Context, key: &str) -> PathBuf {
    ctx.root.join("logs").join(format!("{}.log", safe_key(key)))
}

/// A key as a file name: product ids are already plain, but a state file
/// someone edited must not name a path.
fn safe_key(key: &str) -> String {
    key.to_ascii_uppercase()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || "-_.".contains(c) {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// An exclusive lock per game, held until the file is dropped, so a launch
/// and an enable or disable never install into one folder at once.
fn lock(ctx: &Context, key: &str) -> Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    use std::os::unix::io::AsRawFd;
    let dir = ctx.root.join("locks");
    std::fs::create_dir_all(&dir).with_context(|| format!("{}", dir.display()))?;
    let path = dir.join(format!("{}.lock", safe_key(key)));
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&path)
        .with_context(|| format!("{}", path.display()))?;
    loop {
        // SAFETY: the descriptor belongs to `file`, which outlives the lock.
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) } == 0 {
            return Ok(file);
        }
        let error = std::io::Error::last_os_error();
        if error.kind() != std::io::ErrorKind::Interrupted {
            return Err(error).with_context(|| format!("cannot lock {}", path.display()));
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Saved {
    path: String,
    dir: bool,
}

/// `<exe dir>/.ferestre-dlssnr-backup/manifest.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct BackupManifest {
    schema: u32,
    package: String,
    route: Route,
    /// What was there before and is kept in [`BACKUP_DIR`].
    saved: Vec<Saved>,
    /// What was not there before.
    absent: Vec<String>,
    /// The sha256 of each file the last install copied from the package, so
    /// a reinstall from another package still knows Ferestre's own older
    /// copy from the game's. Never used to decide what to delete.
    #[serde(default)]
    installed: BTreeMap<String, String>,
}

fn read_backup(exe_dir: &Path) -> Result<Option<BackupManifest>> {
    let path = exe_dir.join(BACKUP_DIR).join(BACKUP_MANIFEST);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => bail!("{}: {e}", path.display()),
    };
    let mut manifest: BackupManifest =
        serde_json::from_str(&text).map_err(|e| anyhow!("{}: {e}", path.display()))?;
    if manifest.schema != BACKUP_SCHEMA {
        bail!(
            "{}: schema {} is not one this Ferestre knows",
            path.display(),
            manifest.schema
        );
    }
    // [`put_back`] runs without the install manifest. What it moved back before
    // it was cut off is the game's again.
    if !there(&exe_dir.join(INSTALL_MANIFEST)) {
        manifest
            .saved
            .retain(|s| there(&path.with_file_name(&s.path)));
    }
    Ok(Some(manifest))
}

/// Whether [`BACKUP_DIR`] is there with anything in it. The manifest is first
/// in and last out, so an empty folder, or one with a half-written manifest, is
/// what a run that was cut off left.
fn has_backup(exe_dir: &Path) -> bool {
    let dir = exe_dir.join(BACKUP_DIR);
    match std::fs::read_dir(&dir) {
        Ok(mut entries) => {
            entries.any(|e| e.map_or(true, |e| !half_written(&e.file_name().to_string_lossy())))
        }
        Err(_) => there(&dir),
    }
}

/// Whether a name in [`BACKUP_DIR`] is a temporary file of [`write_backup`].
fn half_written(name: &str) -> bool {
    name.starts_with(".manifest.json.")
}

fn write_backup(exe_dir: &Path, manifest: &BackupManifest) -> Result<()> {
    crate::cache::write(
        &exe_dir.join(BACKUP_DIR).join(BACKUP_MANIFEST),
        &serde_json::to_vec_pretty(manifest)?,
    )
}

/// The top-level names upstream's install manifest lists.
fn installed_names(exe_dir: &Path) -> BTreeSet<String> {
    let Ok(text) = std::fs::read_to_string(exe_dir.join(INSTALL_MANIFEST)) else {
        return BTreeSet::new();
    };
    text.lines()
        .filter_map(|line| {
            let line = line.trim().replace('\\', "/");
            match Path::new(&line).components().next() {
                Some(Component::Normal(first)) => Some(first.to_string_lossy().into_owned()),
                _ => None,
            }
        })
        .collect()
}

fn names(files: &[RouteFile]) -> BTreeSet<String> {
    files.iter().map(|f| f.name.clone()).collect()
}

/// Whether something is there, a link that leads nowhere included.
fn there(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok()
}

fn is_link(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink())
}

/// Whether two regular files have the same bytes.
fn same_bytes(a: &Path, b: &Path) -> bool {
    let size = |path: &Path| std::fs::metadata(path).map(|m| m.len()).ok();
    size(a) == size(b) && copy_of(a, b)
}

/// Whether `a` is a copy of the file `b`, or the first part of one, as an
/// `install.sh` that was cut off leaves it.
fn copy_of(a: &Path, b: &Path) -> bool {
    let (Ok(ma), Ok(mb)) = (std::fs::metadata(a), std::fs::metadata(b)) else {
        return false;
    };
    if !ma.is_file() || !mb.is_file() || ma.len() > mb.len() {
        return false;
    }
    let (Ok(fa), Ok(fb)) = (std::fs::File::open(a), std::fs::File::open(b)) else {
        return false;
    };
    let (mut fa, mut fb) = (std::io::BufReader::new(fa), std::io::BufReader::new(fb));
    let (mut ba, mut bb) = (vec![0u8; 64 * 1024], vec![0u8; 64 * 1024]);
    loop {
        let Ok(n) = fa.read(&mut ba) else {
            return false;
        };
        if n == 0 {
            return true;
        }
        if fb.read_exact(&mut bb[..n]).is_err() || ba[..n] != bb[..n] {
            return false;
        }
    }
}

/// Remove a file, a folder or a link (never followed). Nothing there is fine.
fn remove_any(path: &Path) -> std::io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
        Ok(meta) if meta.is_dir() => std::fs::remove_dir_all(path),
        Ok(_) => std::fs::remove_file(path),
    }
}

/// Copy a file or a folder; links inside a folder are copied as links.
fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    let meta = std::fs::symlink_metadata(from)?;
    if meta.file_type().is_symlink() {
        std::os::unix::fs::symlink(std::fs::read_link(from)?, to)
    } else if meta.is_dir() {
        std::fs::create_dir(to)?;
        for entry in std::fs::read_dir(from)? {
            let entry = entry?;
            copy_tree(&entry.path(), &to.join(entry.file_name()))?;
        }
        Ok(())
    } else {
        std::fs::copy(from, to)?;
        // The person's file comes back as it was, its time included: some
        // tools (a store's file check, a mod manager) compare it.
        keep_modified(to, &meta)
    }
}

/// Give `path` the modification time in `meta`, through its path: a copy of
/// a read-only file cannot be opened for writing.
fn keep_modified(path: &Path, meta: &std::fs::Metadata) -> std::io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt;
    let c_path = std::ffi::CString::new(path.as_os_str().as_bytes())
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))?;
    let times = [
        libc::timespec {
            tv_sec: 0,
            tv_nsec: libc::UTIME_OMIT,
        },
        libc::timespec {
            tv_sec: meta.mtime() as libc::time_t,
            tv_nsec: meta.mtime_nsec() as _,
        },
    ];
    // SAFETY: `c_path` is a valid NUL-terminated string and `times` holds two
    // timespecs, as utimensat requires.
    if unsafe { libc::utimensat(libc::AT_FDCWD, c_path.as_ptr(), times.as_ptr(), 0) } == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

/// Copy whatever the route would overwrite that is not Ferestre's own into
/// [`BACKUP_DIR`], merging with an earlier backup: a name already saved is
/// never saved again (so a reinstall never backs up the mod's own files over
/// the person's), and a name that was absent before stays absent unless a
/// file the install copies is there now, differs from the package's and is
/// no longer in the install manifest (the game put its own there).
pub fn backup(exe_dir: &Path, files: &[RouteFile], package: &str, route: Route) -> Result<()> {
    let dir = exe_dir.join(BACKUP_DIR);
    let previous = read_backup(exe_dir)?;
    if let Some(previous) = &previous {
        if previous.route != route {
            bail!(
                "neural rendering is installed in {} with the {} route; turn it off before choosing another",
                exe_dir.display(),
                previous.route
            );
        }
    }
    let fresh = !there(&dir);
    let mut manifest = previous.unwrap_or(BackupManifest {
        schema: BACKUP_SCHEMA,
        package: String::new(),
        route,
        saved: Vec::new(),
        absent: Vec::new(),
        installed: BTreeMap::new(),
    });
    manifest.package = package.to_string();
    let listed = installed_names(exe_dir);
    let result = (|| -> Result<()> {
        // Before any copy, so that a run cut off here is no damaged backup, and
        // what is back in the game's folder is not in it any more.
        write_backup(exe_dir, &manifest)?;
        let BackupManifest {
            saved,
            absent,
            installed,
            ..
        } = &mut manifest;
        for file in files {
            if file.name == BACKUP_DIR || saved.iter().any(|s| s.path == file.name) {
                continue;
            }
            let here = exe_dir.join(&file.name);
            let was_absent = absent.contains(&file.name);
            let Ok(meta) = std::fs::symlink_metadata(&here) else {
                if !was_absent {
                    absent.push(file.name.clone());
                }
                continue;
            };
            let copies_this_file = !file.dir && file.source.is_some();
            // The package's copy, or the one an earlier install wrote (the
            // package may have changed since).
            let ours = copies_this_file
                && (file.source.as_deref().is_some_and(|source| {
                    same_bytes(&here, source) || (was_absent && copy_of(&here, source))
                }) || installed.get(&file.name).is_some_and(|hash| {
                    meta.is_file() && crate::updater::sha256_file(&here).is_ok_and(|h| &h == hash)
                }));
            let foreign = if was_absent {
                // The person changes these: [`set_aside`] keeps them.
                let settings = !installed.is_empty() && INIS.contains(&file.name.as_str());
                copies_this_file && !listed.contains(&file.name) && !ours && !settings
            } else if file.only_if_absent {
                // `install.sh` leaves the game's own copy alone.
                continue;
            } else {
                !listed.contains(&file.name) && !ours
            };
            if !foreign {
                if !was_absent {
                    absent.push(file.name.clone());
                }
                continue;
            }
            if meta.file_type().is_symlink() {
                bail!(
                    "{} is a symbolic link; neural rendering does not install over it",
                    here.display()
                );
            }
            let copy = dir.join(&file.name);
            remove_any(&copy).with_context(|| format!("{}", copy.display()))?;
            copy_tree(&here, &copy)
                .with_context(|| format!("cannot back up {}", here.display()))?;
            saved.push(Saved {
                path: file.name.clone(),
                dir: meta.is_dir(),
            });
            absent.retain(|a| a != &file.name);
        }
        write_backup(exe_dir, &manifest)
    })();
    if result.is_err() && fresh {
        let _ = std::fs::remove_dir_all(&dir);
    }
    result
}

/// Remember the sha256 of each file the install just wrote, in the backup
/// manifest. `install.sh` changes some of the package's as it copies them.
fn record_installed(exe_dir: &Path, files: &[RouteFile]) -> Result<()> {
    let Some(mut manifest) = read_backup(exe_dir)? else {
        return Ok(());
    };
    manifest.installed.clear();
    let listed = installed_names(exe_dir);
    for file in files {
        if file.source.is_some() && !file.dir && listed.contains(&file.name) {
            let hash = crate::updater::sha256_file(&exe_dir.join(&file.name))?;
            manifest.installed.insert(file.name.clone(), hash);
        }
    }
    write_backup(exe_dir, &manifest)
}

/// Why a name in the backup manifest is not one restore may touch.
fn check_name(name: &str, allowed: &BTreeSet<String>) -> Result<(), String> {
    let mut parts = Path::new(name).components();
    let single = matches!(
        (parts.next(), parts.next()),
        (Some(Component::Normal(_)), None)
    );
    if !single || name.contains('/') || name.contains('\\') || name == BACKUP_DIR {
        return Err(format!("{name:?} is not a plain file name"));
    }
    if !allowed.contains(name) {
        return Err(format!("{name:?} is not a file neural rendering writes"));
    }
    Ok(())
}

/// The backup manifest, checked whole: `None` when there is no backup.
fn validated(exe_dir: &Path, allowed: &BTreeSet<String>) -> Result<Option<BackupManifest>> {
    let dir = exe_dir.join(BACKUP_DIR);
    let manifest_path = dir.join(BACKUP_MANIFEST);
    let refuse = |why: String| {
        anyhow!(
            "{}: {why}; nothing was changed, restore your files by hand from {}",
            manifest_path.display(),
            dir.display()
        )
    };
    match std::fs::symlink_metadata(&dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Ok(_) if !has_backup(exe_dir) => return Ok(None),
        Err(e) => return Err(refuse(e.to_string())),
        Ok(meta) if !meta.is_dir() => return Err(refuse(format!("{BACKUP_DIR} is not a folder"))),
        Ok(_) => {}
    }
    let manifest = read_backup(exe_dir)
        .map_err(|e| refuse(format!("{e:#}")))?
        .ok_or_else(|| refuse("the backup has no manifest".to_string()))?;
    let mut seen = BTreeSet::new();
    for name in manifest
        .saved
        .iter()
        .map(|s| &s.path)
        .chain(manifest.absent.iter())
    {
        check_name(name, allowed).map_err(refuse)?;
        if !seen.insert(name) {
            return Err(refuse(format!("{name:?} is listed more than once")));
        }
    }
    for saved in &manifest.saved {
        match std::fs::symlink_metadata(dir.join(&saved.path)) {
            Ok(meta) if !meta.file_type().is_symlink() => {}
            Ok(_) => return Err(refuse(format!("the saved {:?} is a link", saved.path))),
            Err(_) => return Err(refuse(format!("the saved {:?} is missing", saved.path))),
        }
    }
    Ok(Some(manifest))
}

/// Put back what [`backup`] saved, remove what was not there before, and
/// remove [`BACKUP_DIR`]. Cut off at any point, it goes on where it stopped.
/// With `keep`, what an earlier Ferestre kept for the person in the backup
/// moves to [`KEPT_DIR`].
fn put_back(exe_dir: &Path, manifest: &BackupManifest, keep: bool) -> Result<()> {
    let dir = exe_dir.join(BACKUP_DIR);
    let result = (|| -> Result<()> {
        for saved in &manifest.saved {
            let here = exe_dir.join(&saved.path);
            remove_any(&here).with_context(|| format!("cannot remove {}", here.display()))?;
            std::fs::rename(dir.join(&saved.path), &here)
                .with_context(|| format!("cannot put back {}", here.display()))?;
        }
        for name in &manifest.absent {
            let here = exe_dir.join(name);
            remove_any(&here).with_context(|| format!("cannot remove {}", here.display()))?;
        }
        let entries = std::fs::read_dir(&dir).and_then(|e| e.collect::<Result<Vec<_>, _>>());
        for entry in entries.with_context(|| format!("{}", dir.display()))? {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name == BACKUP_MANIFEST {
                continue;
            }
            if keep && !half_written(&name) {
                let kept = exe_dir.join(KEPT_DIR);
                std::fs::create_dir_all(&kept)
                    .and_then(|()| std::fs::rename(entry.path(), free_name(&kept.join(name))))
            } else {
                remove_any(&entry.path())
            }
            .with_context(|| format!("cannot move {}", entry.path().display()))?;
        }
        // Last: without it the folder is no backup any more.
        std::fs::remove_file(dir.join(BACKUP_MANIFEST))
            .and_then(|()| std::fs::remove_dir(&dir))
            .with_context(|| format!("cannot remove {}", dir.display()))
    })();
    result.with_context(|| {
        format!(
            "{}: restore your files by hand from {}",
            dir.join(BACKUP_MANIFEST).display(),
            dir.display()
        )
    })
}

/// The last lines of the install log, for an error.
fn tail(log: &Path, lines: usize) -> String {
    let text = std::fs::read(log)
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_default();
    let all: Vec<&str> = text.lines().collect();
    all[all.len().saturating_sub(lines)..].join("\n")
}

/// `install.sh` deletes a folder as `name/`, which empties the folder behind a
/// link in its place. So links go first, and what they lead to stays.
fn unlink_folders(exe_dir: &Path) -> Result<()> {
    for name in installed_names(exe_dir) {
        let path = exe_dir.join(name);
        if is_link(&path) {
            std::fs::remove_file(&path)
                .with_context(|| format!("cannot remove {}", path.display()))?;
        }
    }
    Ok(())
}

fn run_script(
    package_dir: &Path,
    exe_dir: &Path,
    log: &Path,
    args: &[&std::ffi::OsStr],
) -> Result<ExitStatus> {
    use std::os::unix::process::CommandExt;
    if let Some(parent) = log.parent() {
        std::fs::create_dir_all(parent).with_context(|| format!("{}", parent.display()))?;
    }
    let out = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log)
        .with_context(|| format!("{}", log.display()))?;
    let err = out.try_clone()?;
    let script = package_dir.join("install.sh");
    unlink_folders(exe_dir)?;
    let mut command = Command::new("bash");
    // SAFETY: prctl is async-signal-safe, and nothing is allocated.
    unsafe {
        command.pre_exec(|| {
            // Alone it would go on in a folder that the next run works in.
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL);
            Ok(())
        });
    }
    command
        .arg(&script)
        .arg(exe_dir)
        .args(args)
        .stdin(Stdio::null())
        .stdout(out)
        .stderr(err)
        .status()
        .with_context(|| format!("cannot run {}", script.display()))
}

/// Upstream's `install.sh <exe dir> <route> --model <M> --renodx
/// --no-lumenite`, non-interactive, its output appended to `log`. On failure
/// its partial files are removed again and the error ends with the log tail.
pub fn run_install(
    package_dir: &Path,
    exe_dir: &Path,
    route: Route,
    model: Network,
    log: &Path,
) -> Result<()> {
    let args = [
        route.as_str().as_ref(),
        "--model".as_ref(),
        model.as_str().as_ref(),
        "--renodx".as_ref(),
        "--no-lumenite".as_ref(),
    ];
    let failure = match run_script(package_dir, exe_dir, log, &args) {
        Ok(status) if status.success() => return Ok(()),
        Ok(status) => format!("DLSSNR-AMD's install.sh failed ({status})"),
        Err(e) => format!("{e:#}"),
    };
    let removed = run_remove(package_dir, exe_dir, log);
    let mut message = failure;
    if let Err(e) = removed {
        message.push_str(&format!("; removing its files failed too: {e:#}"));
    }
    bail!(
        "{message}; the log ({}) ends with:\n{}",
        log.display(),
        tail(log, LOG_TAIL)
    )
}

/// Upstream's `install.sh <exe dir> remove`.
pub fn run_remove(package_dir: &Path, exe_dir: &Path, log: &Path) -> Result<()> {
    let status = run_script(package_dir, exe_dir, log, &["remove".as_ref()])?;
    if !status.success() {
        bail!(
            "DLSSNR-AMD's install.sh remove failed ({status}); the log ({}) ends with:\n{}",
            log.display(),
            tail(log, LOG_TAIL)
        );
    }
    Ok(())
}

/// Whether the install in `exe_dir` is whole: the install manifest is there,
/// everything it lists exists (logs aside), and the files the route loads
/// through are the package's.
pub fn verify(package_dir: &Path, exe_dir: &Path, route: Route) -> Result<(), String> {
    verify_as(package_dir, exe_dir, route, None)
}

/// [`verify`] for OptiScaler installed under another DLL name.
pub fn verify_as(
    package_dir: &Path,
    exe_dir: &Path,
    route: Route,
    proxy: Option<&str>,
) -> Result<(), String> {
    let manifest = exe_dir.join(INSTALL_MANIFEST);
    let text =
        std::fs::read_to_string(&manifest).map_err(|e| format!("{}: {e}", manifest.display()))?;
    let mut listed = BTreeSet::new();
    for line in text.lines() {
        let relative = line.trim().replace('\\', "/");
        if relative.is_empty() {
            continue;
        }
        let path = Path::new(&relative);
        if !path.components().all(|c| matches!(c, Component::Normal(_))) {
            return Err(format!(
                "{} lists {relative:?}, which is not inside the game folder",
                manifest.display()
            ));
        }
        if let Some(Component::Normal(first)) = path.components().next() {
            listed.insert(first.to_string_lossy().into_owned());
        }
        if relative.ends_with(".log") {
            continue;
        }
        if std::fs::symlink_metadata(exe_dir.join(path)).is_err() {
            return Err(format!("{relative} is missing from {}", exe_dir.display()));
        }
    }
    let files = package::route_files_as(package_dir, route, proxy).map_err(|e| format!("{e:#}"))?;
    let injectors = package::injectors(route);
    let proxy_file = package::proxy_file(route, proxy);
    let compared = injectors
        .required
        .iter()
        .map(|name| match *name {
            "dxgi.dll" => proxy_file.as_str(),
            name => name,
        })
        .chain(
            injectors
                .when_listed
                .iter()
                .copied()
                .filter(|name| listed.contains(*name)),
        );
    for name in compared {
        let source = files
            .iter()
            .find(|f| f.name == *name)
            .and_then(|f| f.source.clone())
            .ok_or_else(|| format!("the package has no {name} for the {route} route"))?;
        if !same_bytes(&exe_dir.join(name), &source) {
            return Err(format!(
                "{name} in {} is not DLSSNR-AMD's",
                exe_dir.display()
            ));
        }
    }
    Ok(())
}

/// Back up, run `install.sh`, and keep the person's settings and added files
/// from an earlier install. On failure `install.sh`'s partial files are gone,
/// theirs wait for the next try, and the backup is left for the caller.
fn install(
    ctx: &Context,
    key: &str,
    package_dir: &Path,
    exe_dir: &Path,
    entry: &Entry,
) -> Result<()> {
    let files = files_for(package_dir, entry)?;
    let log = log_file(ctx, key);
    let before = Before::find(ctx, key, exe_dir, entry);
    bring_along(ctx, key, exe_dir, &log)?;
    backup(exe_dir, &files, &entry.package, entry.route)?;
    set_aside(exe_dir, before.as_ref(), package_dir, &files, entry.route)?;
    run_install(package_dir, exe_dir, entry.route, entry.model, &log)?;
    use_proxy(exe_dir, entry)?;
    record_installed(exe_dir, &files)?;
    let old_files = before.as_ref().map_or(&[][..], |b| &b.files);
    put_inis_back(exe_dir, old_files, &log);
    apply_menu_key(ctx, exe_dir)?;
    put_added_back(exe_dir, before.is_some(), &log);
    // Stays when something in it could not go back.
    let _ = std::fs::remove_dir(exe_dir.join(KEPT_DIR));
    apply_optiscaler_key(exe_dir, entry.route)
}

/// The executable moved: what waits in its old folder comes along, and the
/// entry says so, wherever this install ends. On another drive, or when this
/// folder has an install of its own, it stays where it is.
fn bring_along(ctx: &Context, key: &str, exe_dir: &Path, log: &Path) -> Result<()> {
    let Some(old) = state::get(&ctx.config_dir, key)? else {
        return Ok(());
    };
    let (from, to) = (old.install_dir.join(KEPT_DIR), exe_dir.join(KEPT_DIR));
    if from == to || !there(&from) {
        return Ok(());
    }
    if holds_ours(exe_dir) || std::fs::rename(&from, &to).is_err() {
        note(
            log,
            &format!(
                "what you changed in the mod before stays in {}",
                from.display()
            ),
        );
        return Ok(());
    }
    let here = Entry {
        install_dir: exe_dir.to_path_buf(),
        ..old
    };
    state::put(&ctx.config_dir, key, &here)
}

/// The package behind the install that is about to be replaced.
struct Before {
    files: Vec<RouteFile>,
    /// [`package::folder_files`].
    in_folders: BTreeMap<String, PathBuf>,
}

impl Before {
    /// Until the new install is recorded, the state names the package before
    /// it. After a first install that was cut off only the backup does.
    /// `None` when there was none, or its package is gone.
    fn find(ctx: &Context, key: &str, exe_dir: &Path, entry: &Entry) -> Option<Before> {
        let old = match state::get(&ctx.config_dir, key).ok().flatten() {
            Some(old) => old,
            None => Entry {
                package: read_backup(exe_dir).ok()??.package,
                ..entry.clone()
            },
        };
        let dir = package::unpacked(&ctx.root, &old.package, old.arch)?;
        Some(Before {
            files: files_for(&dir, &old).ok()?,
            in_folders: package::folder_files(&dir, old.route).ok()?,
        })
    }
}

/// Move what is the person's to where it waits: the [`INIS`], every file in the
/// mod's folders that is not the one a package copied there, and a file beside
/// the executable that they put in the place of the mod's. When the package
/// before is gone, every file in the folders that is not the new one's.
/// `install.sh` replaces or deletes all of these, so without this it must not
/// run.
fn set_aside(
    exe_dir: &Path,
    before: Option<&Before>,
    package_dir: &Path,
    files: &[RouteFile],
    route: Route,
) -> Result<()> {
    let listed = installed_names(exe_dir);
    let (saved, absent, installed) = read_backup(exe_dir)?
        .map(|m| (m.saved, m.absent, m.installed))
        .unwrap_or_default();
    // What is from before the first install is in the backup, or back already.
    let ours = |name: &str| {
        listed.contains(name)
            || absent.iter().any(|a| a == name)
            || (!installed.is_empty() && saved.iter().any(|s| s.path == name))
    };
    let new_package = package::folder_files(package_dir, route)?;
    let theirs = |relative: &Path, path: &Path| {
        let name = relative.to_string_lossy().to_ascii_lowercase();
        let copied = |from: &BTreeMap<String, PathBuf>| {
            !is_link(path) && from.get(&name).is_some_and(|source| copy_of(path, source))
        };
        !package::made_here(&name)
            && !copied(&new_package)
            && !before.is_some_and(|before| copied(&before.in_folders))
    };
    let old_files = before.map_or(&[][..], |b| &b.files);
    let all: Vec<&RouteFile> = old_files.iter().chain(files).collect();
    let folders: BTreeSet<&str> = all
        .iter()
        .filter(|f| f.dir)
        .map(|f| f.name.as_str())
        .collect();
    for folder in folders.into_iter().filter(|name| ours(name)) {
        let here = exe_dir.join(folder);
        if is_link(&here) {
            move_one_aside(exe_dir, Path::new(folder))
        } else if here.is_dir() {
            move_aside(exe_dir, Path::new(folder), &theirs)
        } else {
            Ok(())
        }
        .with_context(|| format!("cannot keep the files you added to {folder}"))?;
    }
    let copies: BTreeSet<&str> = all
        .iter()
        .filter(|f| !f.dir && f.source.is_some())
        .map(|f| f.name.as_str())
        .chain(installed.keys().map(String::as_str))
        // `install.sh` writes it whatever name OptiScaler gets.
        .chain(["dxgi.dll"])
        .collect();
    for name in copies.into_iter().filter(|name| ours(name)) {
        let here = exe_dir.join(name);
        if INIS.contains(&name) || !there(&here) {
            continue;
        }
        let replaced = match installed.get(name) {
            Some(hash) => !crate::updater::sha256_file(&here).is_ok_and(|now| &now == hash),
            None => !listed.contains(name),
        };
        let mut sources = all.iter();
        if replaced
            && !sources.any(|f| f.source.as_deref().is_some_and(|s| copy_of(&here, s)))
            && !same_bytes(&here, &exe_dir.join(BACKUP_DIR).join(name))
        {
            move_one_aside(exe_dir, Path::new(name))
                .with_context(|| format!("cannot keep your {name}"))?;
        }
    }
    for name in INIS.into_iter().filter(|name| ours(name)) {
        set_ini_aside(exe_dir, name).with_context(|| format!("cannot keep your {name}"))?;
    }
    Ok(())
}

/// Move one of the [`INIS`] to where it waits. When one waits already, from an
/// install that was cut off, that one goes back; this one may be the package's
/// or newer than it, and stays as `<name>.old`.
fn set_ini_aside(exe_dir: &Path, name: &str) -> std::io::Result<()> {
    let here = exe_dir.join(name);
    let mut to = waiting(exe_dir, name);
    if !there(&here) || same_bytes(&here, &to) {
        return Ok(());
    }
    if there(&to) {
        to = free_name(&to.with_extension("old"));
    }
    std::fs::create_dir_all(exe_dir.join(KEPT_DIR))?;
    // A link may not lead there from another folder.
    if is_link(&here)
        && std::fs::read(&here).is_ok_and(|bytes| crate::cache::write(&to, &bytes).is_ok())
    {
        return Ok(());
    }
    std::fs::rename(here, to)
}

/// Move the files in `folder` (relative to `exe_dir`) that are `theirs` to
/// where they wait. A link is moved as a link.
fn move_aside(
    exe_dir: &Path,
    folder: &Path,
    theirs: &dyn Fn(&Path, &Path) -> bool,
) -> std::io::Result<()> {
    let entries: Vec<_> = std::fs::read_dir(exe_dir.join(folder))?.collect::<Result<_, _>>()?;
    for entry in entries {
        let relative = folder.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            move_aside(exe_dir, &relative, theirs)?;
        } else if theirs(&relative, &entry.path()) {
            move_one_aside(exe_dir, &relative)?;
        }
    }
    Ok(())
}

fn move_one_aside(exe_dir: &Path, relative: &Path) -> std::io::Result<()> {
    let waiting = exe_dir.join(KEPT_DIR).join(ADDED).join(relative);
    std::fs::create_dir_all(waiting.parent().unwrap_or(&waiting))?;
    // One may wait there already, from an install that did not finish.
    std::fs::rename(exe_dir.join(relative), free_name(&waiting))
}

/// `path`, or with the first number after it that makes it a new name.
fn free_name(path: &Path) -> PathBuf {
    let mut free = path.to_path_buf();
    let mut number = 0;
    while there(&free) {
        number += 1;
        let mut name = path.as_os_str().to_owned();
        name.push(format!(".{number}"));
        free = PathBuf::from(name);
    }
    free
}

/// Move the waiting files into the folders just installed. One whose name the
/// package has, or that cannot go back, stays in [`KEPT_DIR`], and the log
/// says so. So do all of them when the package before is not `known`: they may
/// be its files.
fn put_added_back(exe_dir: &Path, known: bool, log: &Path) {
    let waiting = exe_dir.join(KEPT_DIR).join(ADDED);
    if !waiting.exists() {
        return;
    }
    let mut left = Vec::new();
    if known {
        move_back(exe_dir, Path::new(""), &mut left);
        if left.is_empty() {
            let _ = std::fs::remove_dir_all(&waiting);
            return;
        }
    }
    let mut kept = free_name(&exe_dir.join(KEPT_DIR).join(ADDED_OLD));
    if std::fs::rename(&waiting, &kept).is_err() {
        kept = waiting;
    }
    if !known {
        note(
            log,
            &format!(
                "the package that installed the mod before is gone, so files in its folders that \
                 are not the new one's were moved to {}; put back the ones you added or changed",
                kept.display()
            ),
        );
    }
    for relative in left {
        note(
            log,
            &format!(
                "{} did not go back into the game folder, which has the package's; yours is {}",
                relative.display(),
                kept.join(&relative).display()
            ),
        );
    }
}

/// Move back what waits in `folder` (relative), and list in `left` what stays.
fn move_back(exe_dir: &Path, folder: &Path, left: &mut Vec<PathBuf>) {
    let waiting = exe_dir.join(KEPT_DIR).join(ADDED).join(folder);
    let Ok(entries) = std::fs::read_dir(waiting).and_then(|e| e.collect::<Result<Vec<_>, _>>())
    else {
        left.push(folder.to_path_buf());
        return;
    };
    for entry in entries {
        let relative = folder.join(entry.file_name());
        if entry.file_type().is_ok_and(|t| t.is_dir()) {
            move_back(exe_dir, &relative, left);
        } else if !matches!(place(exe_dir, &relative, &entry.path()), Ok(true)) {
            left.push(relative);
        }
    }
}

/// Move `from` to `relative` in the game's folder, never through a link and
/// never over a file. `false` when another file has the name; the same file is
/// as good as moved.
fn place(exe_dir: &Path, relative: &Path, from: &Path) -> std::io::Result<bool> {
    let mut dir = exe_dir.to_path_buf();
    for part in relative.parent().unwrap_or(Path::new("")) {
        dir = named(&dir, part);
        match std::fs::symlink_metadata(&dir) {
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => return Ok(false),
            Err(_) => std::fs::create_dir(&dir)?,
        }
    }
    let to = named(&dir, relative.file_name().unwrap_or_default());
    if std::fs::symlink_metadata(&to).is_ok() {
        let same =
            std::fs::symlink_metadata(from).is_ok_and(|m| m.is_file()) && same_bytes(from, &to);
        return Ok(same);
    }
    // Beside the executable it took the place of a file the mod no longer has.
    if dir == exe_dir {
        return Ok(false);
    }
    std::fs::rename(from, &to)?;
    Ok(true)
}

/// `name` in `dir`, spelled as it is there: to a Windows program `Custom` and
/// `custom` are one folder.
fn named(dir: &Path, name: &std::ffi::OsStr) -> PathBuf {
    let exact = dir.join(name);
    if std::fs::symlink_metadata(&exact).is_ok() {
        return exact;
    }
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .find(|e| e.file_name().eq_ignore_ascii_case(name))
        .map_or(exact, |e| e.path())
}

/// Where the person's copy of one of the [`INIS`] waits.
fn waiting(exe_dir: &Path, name: &str) -> PathBuf {
    exe_dir.join(KEPT_DIR).join(format!("{name}.user"))
}

/// Whether an install that did not finish left the person's inis or added
/// files waiting. The inis in the game folder are not theirs then.
fn unfinished(exe_dir: &Path) -> bool {
    INIS.iter().any(|name| there(&waiting(exe_dir, name)))
        || there(&exe_dir.join(KEPT_DIR).join(ADDED))
}

/// Bring the person's changes from the waiting [`INIS`] into the fresh ones.
/// `before` is the files of the package that wrote the old ones. An ini this
/// fails for is no reason to go without the mod: the fresh one stays as it is,
/// the person's becomes `<name>.old`, and the log says so.
fn put_inis_back(exe_dir: &Path, before: &[RouteFile], log: &Path) {
    for name in INIS {
        let theirs = waiting(exe_dir, name);
        if !there(&theirs) {
            continue;
        }
        let file = before.iter().find(|f| f.name == name);
        match carry_over(name, &theirs, file.and_then(|f| f.source.clone()), exe_dir) {
            Ok(()) => {
                let _ = std::fs::remove_file(&theirs);
            }
            Err(e) => {
                let old = free_name(&theirs.with_extension("old"));
                let _ = std::fs::rename(&theirs, &old);
                note(
                    log,
                    &format!(
                        "{name} is the package's again, without your changes ({e:#}); yours is {}",
                        old.display()
                    ),
                );
            }
        }
    }
}

/// Bring what the person changed in `theirs` into the fresh file in `exe_dir`:
/// OptiScaler.ini value by value, because each version has other keys, and the
/// others whole, by a rename that a full disk does not stop. `before` is the
/// file as the old package has it; the mod's own ini is in no package.
fn carry_over(name: &str, theirs: &Path, before: Option<PathBuf>, exe_dir: &Path) -> Result<()> {
    let here = exe_dir.join(name);
    if name == INI {
        return Ok(std::fs::rename(theirs, here)?);
    }
    let before = before.context("the package that installed it is gone")?;
    if same_bytes(theirs, &before) {
        return Ok(());
    }
    let theirs_text = ini_text(theirs)?;
    if name != OPTISCALER_INI {
        return Ok(std::fs::rename(theirs, here)?);
    }
    let new = with_their_values(&ini_text(&here)?, &theirs_text, &ini_text(&before)?);
    crate::cache::write(&here, new.as_bytes())
}

/// An ini's text. One that a crash left empty or full of zeros is an error.
fn ini_text(path: &Path) -> Result<String> {
    let text = std::fs::read_to_string(path)?;
    if text.contains('\0') || ini_values(&text).is_empty() {
        bail!("the file is damaged");
    }
    Ok(text)
}

/// `fresh`, the OptiScaler.ini just installed, with every value in `theirs`
/// that is not the one in `before`. Only the one the mod needs stays as the
/// install set it.
///
/// A key that `fresh` does not have goes in too: OptiScaler reads the old name
/// of a setting it renamed while the new one is `auto`, saves some settings
/// that its own ini never lists, and ignores the rest.
fn with_their_values(fresh: &str, theirs: &str, before: &str) -> String {
    let (listed, before) = (ini_values(fresh), ini_values(before));
    let values = ini_values(theirs);
    let changed = |key: &(String, String)| {
        let own = values.get(key).copied();
        own.filter(|own| before.get(key) != Some(own))
    };
    let text = with_ini_lines(fresh, |section, name, _| {
        let key = ini_key(section, name);
        let own = changed(&key)?;
        ((key.0.as_str(), key.1.as_str()) != NEEDED).then(|| format!("{name}={own}"))
    })
    .unwrap_or_else(|| fresh.to_string());

    // By section: its name as they have it, and the lines to add.
    let mut unlisted: BTreeMap<String, (&str, BTreeMap<String, String>)> = BTreeMap::new();
    for (_, section, setting) in ini_lines(theirs) {
        let Some((name, _)) = setting.filter(|_| !section.is_empty()) else {
            continue;
        };
        let key = ini_key(section, name);
        // `auto` is what OptiScaler does without the key.
        let own = changed(&key).filter(|own| !own.eq_ignore_ascii_case("auto"));
        if let Some(own) = own.filter(|_| !listed.contains_key(&key)) {
            let lines = &mut unlisted
                .entry(key.0)
                .or_insert((section, BTreeMap::new()))
                .1;
            lines.insert(key.1, format!("{name}={own}"));
        }
    }
    with_ini_additions(&text, unlisted)
}

/// `text` with `lines` right below the header of their section, and the
/// sections it does not have at its end.
fn with_ini_additions(
    text: &str,
    mut lines: BTreeMap<String, (&str, BTreeMap<String, String>)>,
) -> String {
    let end = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let mut out = String::new();
    let add = |out: &mut String, lines: BTreeMap<String, String>| {
        if !out.is_empty() && !out.ends_with('\n') {
            out.push_str(end);
        }
        for line in lines.into_values() {
            out.push_str(&line);
            out.push_str(end);
        }
    };
    for (line, section, _) in ini_lines(text) {
        out.push_str(line);
        // The first line in a section is its header.
        if let Some((_, lines)) = lines.remove(&section.to_ascii_lowercase()) {
            add(&mut out, lines);
        }
    }
    for (section, lines) in lines.into_values() {
        let header = (String::new(), format!("[{section}]"));
        add(&mut out, [header].into_iter().chain(lines).collect());
    }
    out
}

/// A line of Ferestre's own in the game's log, among `install.sh`'s.
fn note(log: &Path, line: &str) {
    use std::io::Write;
    let file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log);
    if let Ok(mut file) = file {
        let _ = writeln!(file, "ferestre: {line}");
    }
}

/// The files an entry's install writes, OptiScaler under its DLL name.
fn files_for(package_dir: &Path, entry: &Entry) -> Result<Vec<RouteFile>> {
    package::route_files_as(package_dir, entry.route, entry.proxy.as_deref())
}

/// Every name restore may touch for a route, whichever DLL name OptiScaler
/// was installed as. An update adds to the backup of the package before, so the
/// names of every package that is still there count.
fn allowed_names(ctx: &Context, package_dir: &Path, route: Route) -> Result<BTreeSet<String>> {
    let mut allowed = names(&package::route_files(package_dir, route)?);
    for dir in package::all_unpacked(&ctx.root) {
        // Not every package has every route.
        if let Ok(files) = package::route_files(&dir, route) {
            allowed.extend(names(&files));
        }
    }
    if route == Route::Optiscaler {
        allowed.extend(package::PROXIES.iter().map(|p| format!("{p}.dll")));
    }
    Ok(allowed)
}

/// After `install.sh`: OptiScaler, which it wrote as `dxgi.dll`, renamed to
/// the entry's DLL name, and the install manifest saying so, so that
/// `install.sh remove` takes out the renamed file.
fn use_proxy(exe_dir: &Path, entry: &Entry) -> Result<()> {
    let name = package::proxy_file(entry.route, entry.proxy.as_deref());
    if name == "dxgi.dll" {
        return Ok(());
    }
    let target = exe_dir.join(&name);
    // Whatever was there is in the backup already.
    remove_any(&target).with_context(|| format!("cannot replace {}", target.display()))?;
    std::fs::rename(exe_dir.join("dxgi.dll"), &target)
        .with_context(|| format!("cannot install OptiScaler as {}", target.display()))?;
    let manifest = exe_dir.join(INSTALL_MANIFEST);
    let text =
        std::fs::read_to_string(&manifest).with_context(|| format!("{}", manifest.display()))?;
    let renamed: String = text
        .split_inclusive('\n')
        .map(|line| {
            let body = line.trim_end_matches(['\r', '\n']);
            if body.trim().eq_ignore_ascii_case("dxgi.dll") {
                format!("{name}{}", &line[body.len()..])
            } else {
                line.to_string()
            }
        })
        .collect();
    crate::cache::write(&manifest, renamed.as_bytes())
}

/// `[dlssnr] menu-key` (Ctrl+Y unless set) written into the game's
/// `dlssnr-amd.ini`, keeping the file's line endings; nothing when it is
/// already that key.
fn apply_menu_key(ctx: &Context, exe_dir: &Path) -> Result<()> {
    let key = crate::settings::dlssnr_menu_key(&ctx.config_dir)?;
    let ini = exe_dir.join(INI);
    let Ok(text) = std::fs::read_to_string(&ini) else {
        return Ok(());
    };
    if let Some(changed) = with_menu_key(&text, &key) {
        crate::cache::write(&ini, changed.as_bytes())?;
    }
    Ok(())
}

/// `text` with `MenuKey` in `[NRControl]` set to `key`, or `None` when it is
/// already or the ini has no such line.
fn with_menu_key(text: &str, key: &str) -> Option<String> {
    with_ini_line(text, "NRControl", "MenuKey", |value| {
        (value != key).then(|| format!("MenuKey = {key}"))
    })
}

/// OptiScaler's menu opens with Home where nobody chose a key: its own
/// default, Insert, is missing from many keyboards, and it takes a single
/// key, without Ctrl.
fn apply_optiscaler_key(exe_dir: &Path, route: Route) -> Result<()> {
    if route != Route::Optiscaler {
        return Ok(());
    }
    let ini = exe_dir.join(OPTISCALER_INI);
    let Ok(text) = std::fs::read_to_string(&ini) else {
        return Ok(());
    };
    if let Some(changed) = with_optiscaler_key(&text) {
        crate::cache::write(&ini, changed.as_bytes())?;
    }
    Ok(())
}

fn with_optiscaler_key(text: &str) -> Option<String> {
    with_ini_line(text, "Menu", "ShortcutKey", |value| {
        value
            .eq_ignore_ascii_case("auto")
            .then(|| "ShortcutKey=0x24".to_string())
    })
}

/// `text` with the line setting `key` in `[wanted]` replaced by what `replace`
/// makes of its value, keeping line endings; `None` when nothing changed.
fn with_ini_line(
    text: &str,
    wanted: &str,
    key: &str,
    replace: impl Fn(&str) -> Option<String>,
) -> Option<String> {
    let wanted = ini_key(wanted, key);
    with_ini_lines(text, |section, name, value| {
        if ini_key(section, name) != wanted {
            return None;
        }
        replace(value)
    })
}

/// `text` with each line that sets something replaced by what `replace` makes
/// of its section, name and value, keeping line endings; `None` when nothing
/// changed.
fn with_ini_lines(
    text: &str,
    replace: impl Fn(&str, &str, &str) -> Option<String>,
) -> Option<String> {
    let mut changed = false;
    let out = ini_lines(text)
        .map(|(line, section, setting)| {
            match setting.and_then(|(name, value)| replace(section, name, value)) {
                Some(new) => {
                    changed = true;
                    let end = line.trim_end_matches(['\r', '\n']).len();
                    format!("{new}{}", &line[end..])
                }
                None => line.to_string(),
            }
        })
        .collect();
    changed.then_some(out)
}

/// The lines of an ini, each with its line ending, the section it is in, and
/// the name and value when it sets one.
fn ini_lines(text: &str) -> impl Iterator<Item = (&str, &str, Option<(&str, &str)>)> {
    let mut section = "";
    text.split_inclusive('\n').map(move |line| {
        let body = line.trim_start_matches('\u{feff}').trim();
        if let Some((name, _)) = body.strip_prefix('[').and_then(|b| b.split_once(']')) {
            section = name.trim();
            return (line, section, None);
        }
        let setting = body
            .split_once('=')
            .filter(|_| !body.starts_with([';', '#']))
            .map(|(name, value)| (name.trim(), value.trim()));
        (line, section, setting)
    })
}

/// How a setting is told from others: names count without their case.
fn ini_key(section: &str, name: &str) -> (String, String) {
    (section.to_ascii_lowercase(), name.to_ascii_lowercase())
}

/// Every value an ini sets, the last one of a name set twice.
fn ini_values(text: &str) -> BTreeMap<(String, String), &str> {
    ini_lines(text)
        .filter_map(|(_, section, setting)| {
            setting.map(|(name, value)| (ini_key(section, name), value))
        })
        .collect()
}

/// The model files a network needs.
fn needs(model: Network, expect: &Expect) -> &ModelFile {
    match model {
        Network::SmallFp8 | Network::SmallFp8Experimental => &expect.small,
        Network::SilverAardwold | Network::SilverAardwoldOptimized => &expect.aardwold,
    }
}

pub struct EnableRequest<'a> {
    /// The product id the state is kept under.
    pub key: &'a str,
    pub game_dir: &'a Path,
    /// Relative to `game_dir` (either separator) or absolute.
    pub executable: &'a str,
    /// Chosen by hand; detected when `None`.
    pub route: Option<Route>,
    pub model: Option<Network>,
    pub accept_anticheat_risk: bool,
    /// The anti-cheats the person was shown when they accepted the risk.
    /// When given, accepting covers only these: one found now that is not
    /// among them refuses, so nobody acknowledges a name they never saw.
    pub shown_anticheat: Option<&'a [String]>,
}

#[derive(Debug, Clone)]
pub struct Enabled {
    pub entry: Entry,
    pub detected: Detected,
    pub warnings: Vec<String>,
}

/// Turn neural rendering on for a game: gate, route, package, model, backup,
/// install, and only then record it (with any acknowledgement), so a failure
/// at any step stores nothing.
pub fn enable(ctx: &Context, req: &EnableRequest) -> Result<Enabled> {
    let found = anticheat::detect(req.game_dir, req.executable);
    enable_with(ctx, req, &found)
}

fn enable_with(ctx: &Context, req: &EnableRequest, found: &[Detection]) -> Result<Enabled> {
    if let Some(reason) = hardware::gate(&ctx.drm) {
        bail!("{reason}");
    }
    // A game started by a script names the script: the mod would land beside
    // it, not beside the program the script runs.
    let lower = req.executable.to_ascii_lowercase();
    if !(lower.ends_with(".exe") || lower.ends_with(".bat")) {
        bail!(
            "{}: neural rendering goes beside the game's Windows program; choose the .exe it \
             runs in Edit launch settings",
            req.executable
        );
    }
    let _lock = lock(ctx, req.key)?;
    let name = game_name(req.game_dir, req.key);
    let acknowledged = state::acknowledged(&ctx.config_dir, req.key)?;
    let newly = match gate(found, &acknowledged) {
        Gate::Allowed => Vec::new(),
        Gate::NeedsAcknowledgement(names) if !req.accept_anticheat_risk => {
            let kernel = kernel_risk(found);
            if kernel.is_empty() {
                bail!(
                    "{name} uses {}. Modding a game with anti-cheat can get the account banned; \
                     to enable neural rendering anyway, pass --accept-anticheat-risk",
                    names.join(", ")
                )
            }
            bail!(
                "{name} uses {}, a kernel-level anti-cheat. Online, loading a mod with it is \
                 likely to get the account banned. Only for a build that never goes online: \
                 to enable neural rendering at your own risk, pass --accept-anticheat-risk",
                kernel.join(", ")
            )
        }
        Gate::NeedsAcknowledgement(names) => {
            let unseen: Vec<&str> = req
                .shown_anticheat
                .map(|shown| {
                    names
                        .iter()
                        .copied()
                        .filter(|name| !shown.iter().any(|s| s == name))
                        .collect()
                })
                .unwrap_or_default();
            if !unseen.is_empty() {
                bail!(
                    "{name} now also uses {}, which was not shown when the risk was accepted; \
                     look again before enabling neural rendering",
                    unseen.join(", ")
                );
            }
            names
        }
    };
    let dir = exe_dir(req.game_dir, req.executable);
    if !dir.is_dir() {
        bail!("{} is not a folder; is {name} installed?", dir.display());
    }
    if dir.join(INSTALL_MANIFEST).exists() && read_backup(&dir)?.is_none() {
        bail!(
            "DLSSNR-AMD in {} was installed by hand; remove it with its own install.sh \
             (install.sh \"{}\" remove) first",
            dir.display(),
            dir.display()
        );
    }
    let executable = PathBuf::from(req.executable.replace('\\', "/"));
    let detected = detect::detect(req.game_dir, &executable);
    // What was installed for this game before, on or off, stays chosen
    // unless the person picks again: "Automatic" detects for a new game.
    let kept = state::choice(&ctx.config_dir, req.key)?;
    let route = match req
        .route
        .or(kept.as_ref().map(|e| e.route))
        .or(detected.route)
    {
        Some(route) => route,
        None => bail!(
            "cannot tell which DLSSNR-AMD route suits {} ({}); pass --route with one of {}",
            req.executable,
            match detected.bits {
                0 => "its executable could not be read".to_string(),
                bits => format!("{bits}-bit, {:?}", detected.api),
            },
            Route::ALL.map(Route::as_str).join(", ")
        ),
    };
    if route == Route::Optiscaler && detected.bits == 32 {
        bail!(
            "the optiscaler route needs a 64-bit game; {} is 32-bit",
            req.executable
        );
    }
    // Refused before anything is written: one install per game, one route. What
    // waits from a paused install is of its route too.
    let old = entry_of(ctx, req.key, req.game_dir)?;
    let backup = read_backup(&dir)?.map(|backup| backup.route);
    let waits = old
        .as_ref()
        .filter(|old| there(&old.install_dir.join(KEPT_DIR)));
    let previous = backup.or(waits.map(|old| old.route));
    if let Some(previous) = previous.filter(|previous| *previous != route) {
        bail!(
            "neural rendering is set up for {name} with the {previous} route; turn it off before \
             choosing another. That deletes what you changed in the mod or added to it"
        );
    }
    if let Some(old) = &old {
        if old.install_dir != dir && holds_ours(&old.install_dir) {
            bail!(
                "neural rendering for {name} is installed in {}; turn it off before installing it in {}",
                old.install_dir.display(),
                dir.display()
            );
        }
    }
    // On failure an install that is recorded stays for the next launch to
    // repair. No launch does that for one that was cut off before.
    let earlier = has_backup(&dir);
    let recorded = earlier && old.is_some();
    let arch = if detected.bits == 32 {
        Arch::I686
    } else {
        Arch::X86_64
    };
    let package = (ctx.packages)(arch)?;
    let package_dir = package::ensure(&ctx.root, &package)?;
    if !package::expects_models(&package_dir, &ctx.expect) {
        bail!(
            "the DLSSNR-AMD {} package expects other model files than this Ferestre caches; \
             use the package this Ferestre pins",
            package.version
        );
    }
    let cached = models::verify(&ctx.root, &ctx.expect)?;
    if cached.is_empty() {
        bail!("no model cached; run: ferestre neural setup");
    }
    let has = |model: Network| cached.contains(needs(model, &ctx.expect));
    let model = match req.model {
        Some(model) if has(model) => model,
        Some(model) => bail!(
            "{model} needs {}, which is not cached (nvngx_dlssnr.dll 310.9.16 carries it); \
             run: ferestre neural setup --dll <its path>",
            needs(model, &ctx.expect).file
        ),
        None if kept.as_ref().is_some_and(|e| has(e.model)) => kept
            .as_ref()
            .map(|e| e.model)
            .unwrap_or(Network::SilverAardwold),
        None if has(Network::SmallFp8) => Network::SmallFp8,
        None => Network::SilverAardwold,
    };
    models::stage(&package_dir, &ctx.root, &ctx.expect)?;
    let entry = Entry {
        enabled: true,
        route,
        model,
        package: package.version.clone(),
        arch,
        install_dir: dir.clone(),
        proxy: state::proxy(&ctx.config_dir, req.key)?.filter(|_| route == Route::Optiscaler),
    };
    let undo = |error: anyhow::Error| -> anyhow::Error {
        if recorded {
            return error.context(format!(
                "the earlier install in {} was not removed and your files are still kept in {}; \
                 the next launch installs it again, or turn neural rendering off",
                dir.display(),
                dir.join(BACKUP_DIR).display()
            ));
        }
        // What waited from a paused install may be back in place.
        let keep = earlier || old.is_some();
        if let Err(e) = take_out(ctx, req.key, &dir, Some(&entry), keep) {
            return error.context(format!("{e:#}"));
        }
        error
    };
    if let Err(error) = install(ctx, req.key, &package_dir, &dir, &entry) {
        return Err(undo(error));
    }
    if let Err(error) = state::record(&ctx.config_dir, req.key, &entry, &newly) {
        return Err(undo(error));
    }
    let mut warnings = hardware::check(&ctx.drm).warnings;
    if detected.assumed {
        warnings.push(format!(
            "{} could not be read (an Xbox install keeps it encrypted); assumed x86-64 D3D12",
            req.executable
        ));
    }
    Ok(Enabled {
        entry,
        detected,
        warnings,
    })
}

/// Turn neural rendering off for a game: `install.sh remove`, the person's
/// files back, what waits in [`KEPT_DIR`] deleted, the entry forgotten. Any
/// error leaves the entry in place.
pub fn disable(ctx: &Context, key: &str, game_dir: &Path, executable: &str) -> Result<()> {
    let _lock = lock(ctx, key)?;
    let entry = entry_of(ctx, key, game_dir)?;
    // Without its recipe only the entry knows the folder.
    let now = (!executable.is_empty()).then(|| exe_dir(game_dir, executable));
    let dirs = mod_dirs(entry.as_ref(), now);
    take_out_all(ctx, key, &dirs, entry.as_ref(), false)?;
    for dir in dirs {
        let kept = dir.join(KEPT_DIR);
        remove_any(&kept).with_context(|| format!("cannot remove {}", kept.display()))?;
    }
    state::forget(&ctx.config_dir, key)
}

/// The entry of a game. When its folder was moved with the mod in it or with
/// what waits, the entry follows: the executable may be elsewhere in it now.
fn entry_of(ctx: &Context, key: &str, game_dir: &Path) -> Result<Option<Entry>> {
    let Some(mut entry) = state::get(&ctx.config_dir, key)? else {
        return Ok(None);
    };
    let old = entry.install_dir.clone();
    if !there(&old) {
        let inside = old.ancestors().filter_map(|a| old.strip_prefix(a).ok());
        let now = inside
            .map(|inside| game_dir.join(inside).components().collect::<PathBuf>())
            .find(|dir| has_backup(dir) || there(&dir.join(KEPT_DIR)));
        if let Some(now) = now {
            entry.install_dir = now;
            // Not written, it is found again the next time.
            let _ = state::put(&ctx.config_dir, key, &entry);
        }
    }
    Ok(Some(entry))
}

/// Where the mod may be: the folder it was installed in, and the one the
/// executable is in `now`, when the game was moved or copied with it.
fn mod_dirs(entry: Option<&Entry>, now: Option<PathBuf>) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = entry.map(|e| e.install_dir.clone()).into_iter().collect();
    dirs.extend(now.filter(|now| !dirs.contains(now)));
    dirs
}

/// [`take_out`] in each of the [`mod_dirs`].
fn take_out_all(
    ctx: &Context,
    key: &str,
    dirs: &[PathBuf],
    entry: Option<&Entry>,
    keep: bool,
) -> Result<()> {
    for dir in dirs {
        // A copy of the game has a backup that names its install.
        let entry = entry.filter(|e| &e.install_dir == dir || !e.install_dir.is_dir());
        take_out(ctx, key, dir, entry, keep)?;
    }
    Ok(())
}

/// Whether a folder holds any of Ferestre's install or backup.
fn holds_ours(dir: &Path) -> bool {
    there(&dir.join(INSTALL_MANIFEST)) || has_backup(dir)
}

/// `install.sh remove` in `dir` and the person's files back, leaving the
/// state alone. `entry` names the package and route; without one the backup
/// manifest does. With `keep`, for whatever the person did not ask for, what
/// they changed or added waits in [`KEPT_DIR`].
fn take_out(ctx: &Context, key: &str, dir: &Path, entry: Option<&Entry>, keep: bool) -> Result<()> {
    if !has_backup(dir) {
        // The empty folder of a run that was cut off.
        let _ = remove_any(&dir.join(BACKUP_DIR));
    }
    if !dir.is_dir() || !holds_ours(dir) {
        return Ok(());
    }
    let (version, arches, route) = match entry {
        Some(e) => {
            // An Enable with another route that was cut off left its own backup.
            let backup = read_backup(dir).ok().flatten();
            let route = backup.map_or(e.route, |m| m.route);
            (e.package.clone(), vec![e.arch], route)
        }
        None => match read_backup(dir)? {
            Some(m) => (m.package, Arch::ALL.to_vec(), m.route),
            None => return Ok(()),
        },
    };
    let package_dir = arches
        .iter()
        .find_map(|&arch| package::unpacked(&ctx.root, &version, arch))
        .ok_or_else(|| {
            anyhow!(
                "the DLSSNR-AMD {version} package that installed neural rendering in {} is gone; \
                 run: ferestre neural setup, then turn it off again",
                dir.display()
            )
        })?;
    let allowed = allowed_names(ctx, &package_dir, route)?;
    // Checked whole before `install.sh remove` deletes anything.
    let backup = validated(dir, &allowed)?;
    if keep {
        let before = Before {
            files: package::route_files(&package_dir, route)?,
            in_folders: package::folder_files(&package_dir, route)?,
        };
        set_aside(dir, Some(&before), &package_dir, &[], route)?;
    }
    if dir.join(INSTALL_MANIFEST).exists() {
        run_remove(&package_dir, dir, &log_file(ctx, key))?;
    }
    if let Some(manifest) = backup {
        put_back(dir, &manifest, keep)?;
    }
    Ok(())
}

/// Move [`KEPT_DIR`] out of the game's folder, where an anti-cheat may look, to
/// a new folder that nothing brings back or deletes. `None` when none is there.
fn move_out(ctx: &Context, key: &str, dir: &Path) -> Result<Option<PathBuf>> {
    let kept = dir.join(KEPT_DIR);
    if !there(&kept) {
        return Ok(None);
    }
    let all = ctx.root.join("kept");
    let to = free_name(&all.join(safe_key(key)));
    let moved = std::fs::create_dir_all(&all).and_then(|()| {
        // The game may be on another drive.
        std::fs::rename(&kept, &to).or_else(|_| {
            copy_tree(&kept, &to)
                .and_then(|()| flush(&to))
                .inspect_err(|_| {
                    let _ = remove_any(&to);
                })?;
            // All of it is there now, so what cannot be deleted is no loss.
            let _ = remove_any(&kept);
            Ok(())
        })
    });
    moved.with_context(|| format!("cannot move {} to {}", kept.display(), to.display()))?;
    Ok(Some(to))
}

/// Write the drive `path` is on out, so that a full one is an error here.
fn flush(path: &Path) -> std::io::Result<()> {
    use std::os::unix::io::AsRawFd;
    let file = std::fs::File::open(path)?;
    // SAFETY: the descriptor belongs to `file`, which outlives the call.
    if unsafe { libc::syncfs(file.as_raw_fd()) } == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

/// Where the person's files of a game wait: beside the paused install of
/// `entry`, and where they went from a game with an anti-cheat.
pub fn kept(ctx: &Context, key: &str, entry: Option<&Entry>) -> Vec<PathBuf> {
    let beside = entry.map(|e| e.install_dir.join(KEPT_DIR));
    let mut dirs: Vec<PathBuf> = beside.into_iter().filter(|dir| dir.is_dir()).collect();
    let key = safe_key(key);
    let out = std::fs::read_dir(ctx.root.join("kept"));
    let mut out: Vec<PathBuf> = out
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            // [`free_name`]
            name.strip_prefix(&key).is_some_and(|rest| {
                rest.is_empty()
                    || rest
                        .strip_prefix('.')
                        .is_some_and(|n| n.parse::<u32>().is_ok())
            })
        })
        .map(|e| e.path())
        .collect();
    out.sort();
    dirs.extend(out);
    dirs
}

/// What [`ensure_installed`] found or did before a launch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ensured {
    NotEnabled,
    /// Installed and whole; add the launch env.
    Present(Entry),
    /// Installed again (a newer package came, or a game update or file check
    /// removed it); add the launch env.
    Reinstalled(Entry),
    /// Off for this launch, nothing of the mod in the game folder.
    Skipped(String),
    /// An anti-cheat now forbids it: taken out, the person's files back, the
    /// entry forgotten.
    TakenOut(String),
    /// No RDNA4 GPU now (an eGPU unplugged, another card in): taken out for
    /// this launch with the person's files back, the entry kept so the next
    /// launch on a supported GPU installs it again.
    Paused(String),
    /// An anti-cheat now forbids it and its files could not be taken out:
    /// the launch must stop.
    Blocked(String),
}

/// Before every launch: re-run the anti-cheat gate and the GPU check, then
/// make sure an enabled install is whole, reinstalling it when it is not.
pub fn ensure_installed(ctx: &Context, key: &str, game_dir: &Path, executable: &str) -> Ensured {
    let found = anticheat::detect(game_dir, executable);
    ensure_with(ctx, key, game_dir, executable, &found)
}

fn ensure_with(
    ctx: &Context,
    key: &str,
    game_dir: &Path,
    executable: &str,
    found: &[Detection],
) -> Ensured {
    let _lock = match lock(ctx, key) {
        Ok(lock) => lock,
        Err(e) => return Ensured::Skipped(format!("{e:#}")),
    };
    let entry = match entry_of(ctx, key, game_dir) {
        Ok(Some(entry)) if entry.enabled => entry,
        Ok(_) => return Ensured::NotEnabled,
        Err(e) => return Ensured::Skipped(format!("{e:#}")),
    };
    let acknowledged = match state::acknowledged(&ctx.config_dir, key) {
        Ok(acknowledged) => acknowledged,
        Err(e) => return Ensured::Skipped(format!("{e:#}")),
    };
    let dir = exe_dir(game_dir, executable);
    let dirs = mod_dirs(Some(&entry), Some(dir.clone()));
    let by_hand = format!(
        "turn it off with: ferestre neural disable {key} (this deletes what you changed in it \
         or added to it)"
    );
    if let Some(reason) = gate_reason(&gate(found, &acknowledged)) {
        if !dirs
            .iter()
            .any(|dir| holds_ours(dir) || there(&dir.join(KEPT_DIR)))
        {
            return Ensured::Skipped(reason);
        }
        if let Err(e) = take_out_all(ctx, key, &dirs, Some(&entry), true) {
            return Ensured::Blocked(format!(
                "{reason}, and its files could not be taken out: {e:#}; {by_hand}"
            ));
        }
        // The mod is out, so nothing from here on stops the game.
        let mut done = format!("{reason}; its files were taken out and yours put back");
        for dir in &dirs {
            match move_out(ctx, key, dir) {
                Ok(None) => {}
                Ok(Some(to)) => done.push_str(&format!(
                    "; what you changed in it or added to it is now in {}",
                    to.display()
                )),
                Err(e) => {
                    return Ensured::Skipped(format!("{done}; {e:#}; the next launch tries again"))
                }
            }
        }
        return match state::forget(&ctx.config_dir, key) {
            Ok(()) => Ensured::TakenOut(done),
            Err(e) => Ensured::Skipped(format!("{done}; {e:#}")),
        };
    }
    if let Some(reason) = hardware::gate(&ctx.drm) {
        return match take_out_all(ctx, key, &dirs, Some(&entry), true) {
            Ok(()) => Ensured::Paused(format!(
                "{reason} It stays on for this game and comes back on a supported GPU, \
                 with what you changed in it."
            )),
            Err(e) => Ensured::Blocked(format!(
                "{reason} Its files could not be taken out for this launch: {e:#}; {by_hand}"
            )),
        };
    }
    let current = (ctx.packages)(entry.arch);
    let same_package = current
        .as_ref()
        .map_or(true, |p| p.version == entry.package);
    let wanted = match state::proxy(&ctx.config_dir, key) {
        Ok(proxy) => proxy.filter(|_| entry.route == Route::Optiscaler),
        Err(e) => return Ensured::Skipped(format!("{e:#}")),
    };
    let whole = entry.install_dir == dir
        && same_package
        && entry.proxy == wanted
        && !unfinished(&dir)
        && package::unpacked(&ctx.root, &entry.package, entry.arch)
            .is_some_and(|pkg| verify_as(&pkg, &dir, entry.route, entry.proxy.as_deref()).is_ok());
    if whole {
        // A menu key set since the install takes effect now.
        if let Err(e) = apply_menu_key(ctx, &dir) {
            eprintln!("-- neural rendering: the menu key was not set: {e:#}");
        }
        if let Err(e) = apply_optiscaler_key(&dir, entry.route) {
            eprintln!("-- neural rendering: OptiScaler's menu key was not set: {e:#}");
        }
        return Ensured::Present(entry);
    }
    // Another DLL name: the old install comes out whole first, so a file of
    // the game's under the old name is back before the new one goes in.
    if entry.proxy != wanted && entry.install_dir == dir && holds_ours(&dir) {
        if let Err(e) = take_out(ctx, key, &dir, Some(&entry), true) {
            return Ensured::Skipped(format!(
                "OptiScaler could not be taken out to go in under another name: {e:#}"
            ));
        }
    }
    let entry = Entry {
        proxy: wanted,
        ..entry
    };
    // The executable moved to another folder: the old install comes out
    // first, so neither it nor the person's files kept beside it are lost.
    if entry.install_dir != dir && holds_ours(&entry.install_dir) {
        if let Err(e) = take_out(ctx, key, &entry.install_dir, Some(&entry), true) {
            return Ensured::Skipped(format!(
                "the executable is now in {}, and neural rendering's earlier install in {} \
                 could not be taken out: {e:#}",
                dir.display(),
                entry.install_dir.display()
            ));
        }
    }
    match reinstall(ctx, key, &dir, &entry, current) {
        Ok(entry) => Ensured::Reinstalled(entry),
        Err(e) => Ensured::Skipped(format!("{e:#}")),
    }
}

fn reinstall(
    ctx: &Context,
    key: &str,
    dir: &Path,
    entry: &Entry,
    current: Result<package::Package>,
) -> Result<Entry> {
    if !dir.is_dir() {
        bail!("{} is not a folder", dir.display());
    }
    let package = current?;
    let package_dir = package::ensure(&ctx.root, &package)?;
    if !package::expects_models(&package_dir, &ctx.expect) {
        bail!(
            "the DLSSNR-AMD {} package expects other model files than this Ferestre caches",
            package.version
        );
    }
    let model = needs(entry.model, &ctx.expect);
    if !models::verify(&ctx.root, &ctx.expect)?.contains(model) {
        bail!("{} is not cached; run: ferestre neural setup", model.file);
    }
    models::stage(&package_dir, &ctx.root, &ctx.expect)?;
    let entry = Entry {
        package: package.version.clone(),
        install_dir: dir.to_path_buf(),
        ..entry.clone()
    };
    if let Err(error) = install(ctx, key, &package_dir, dir, &entry) {
        // Without the mod the game needs its own files back.
        if !there(&dir.join(INSTALL_MANIFEST)) {
            if let Err(e) = take_out(ctx, key, dir, Some(&entry), true) {
                return Err(error.context(format!("{e:#}")));
            }
        }
        return Err(error);
    }
    state::put(&ctx.config_dir, key, &entry)?;
    Ok(entry)
}

/// The enabled entry when the GPU and the anti-cheat gate allow it, reading only: what
/// a dry run shows a launch would add.
pub fn preview(ctx: &Context, key: &str, game_dir: &Path, executable: &str) -> Option<Entry> {
    let entry = state::get(&ctx.config_dir, key).ok()??;
    if !entry.enabled {
        return None;
    }
    if hardware::gate(&ctx.drm).is_some() {
        return None;
    }
    let acknowledged = state::acknowledged(&ctx.config_dir, key).ok()?;
    let found = anticheat::detect(game_dir, executable);
    (gate(&found, &acknowledged) == Gate::Allowed).then_some(entry)
}

/// The DLL overrides a route loads through.
pub fn dll_overrides(route: Route) -> &'static [(&'static str, &'static str)] {
    match route {
        Route::Optiscaler | Route::ReshadeFeeder => &[("dxgi", "n,b")],
        Route::ReshadeFeederVulkan | Route::ReshadeFeederDx9 => {
            &[("winevulkan", "n,b"), ("vulkan-1", "n,b")]
        }
    }
}

/// The DLLs an installed entry needs loaded native first: the route's, or
/// the proxy name OptiScaler went in as.
pub fn override_dlls(entry: &Entry) -> Vec<String> {
    let proxy_file = package::proxy_file(entry.route, entry.proxy.as_deref());
    if proxy_file == "dxgi.dll" {
        dll_overrides(entry.route)
            .iter()
            .map(|(name, _)| name.to_string())
            .collect()
    } else {
        vec![proxy_file.trim_end_matches(".dll").to_string()]
    }
}

/// Whether an installed entry also needs launch environment beyond DLL
/// overrides (the INT4 network's Vulkan layer), which a game Steam starts
/// cannot be given.
pub fn needs_layer_env(entry: &Entry, exe_dir: &Path) -> bool {
    entry.route != Route::Optiscaler
        && entry.model == Network::SilverAardwoldOptimized
        && exe_dir.join(INT4_MODEL).is_file()
}

/// Wine's `*name` is the same DLL, wherever a program loads it from.
fn dll_name(name: &str) -> String {
    let name = name.trim().trim_start_matches('*').to_ascii_lowercase();
    name.strip_suffix(".dll").unwrap_or(&name).to_string()
}

/// `existing` with ours appended for every DLL it does not name already
/// (the person's own setting wins), and the names it already set.
pub fn merge_dll_overrides(existing: Option<&str>, ours: &[(&str, &str)]) -> (String, Vec<String>) {
    let existing = existing.unwrap_or("");
    let specified: BTreeSet<String> = existing
        .split(';')
        .flat_map(|group| group.split('=').next().unwrap_or("").split(','))
        .map(dll_name)
        .filter(|n| !n.is_empty())
        .collect();
    let mut groups = Vec::new();
    if !existing.is_empty() {
        groups.push(existing.to_string());
    }
    let mut theirs = Vec::new();
    for (name, mode) in ours {
        if specified.contains(&dll_name(name)) {
            theirs.push(name.to_string());
        } else {
            groups.push(format!("{name}={mode}"));
        }
    }
    (groups.join(";"), theirs)
}

/// What a launch adds for neural rendering.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LaunchEnv {
    pub set: Vec<(String, String)>,
    pub notes: Vec<String>,
}

/// `value` with `item` appended to its `:`-list unless it is there already.
fn append_path_list(value: Option<String>, item: &str) -> String {
    match value {
        Some(v) if v.split(':').any(|part| part == item) => v,
        Some(v) if !v.is_empty() => format!("{v}:{item}"),
        _ => item.to_string(),
    }
}

/// The launch env for an installed entry. `current` is the value a key
/// would have at launch without neural rendering.
pub fn launch_env(
    entry: &Entry,
    exe_dir: &Path,
    current: &dyn Fn(&str) -> Option<String>,
) -> LaunchEnv {
    let mut env = LaunchEnv::default();
    let existing = current("WINEDLLOVERRIDES");
    let names = override_dlls(entry);
    let ours: Vec<(&str, &str)> = names.iter().map(|n| (n.as_str(), "n,b")).collect();
    let (merged, theirs) = merge_dll_overrides(existing.as_deref(), &ours);
    env.set.push(("WINEDLLOVERRIDES".to_string(), merged));
    for name in theirs {
        env.notes.push(format!(
            "-- neural rendering: your WINEDLLOVERRIDES sets {name} itself, so DLSSNR-AMD may not load"
        ));
    }
    if needs_layer_env(entry, exe_dir) {
        let layer = exe_dir.join(INT4_LAYER_DIR).display().to_string();
        env.set.push((
            "VK_ADD_LAYER_PATH".to_string(),
            append_path_list(current("VK_ADD_LAYER_PATH"), &layer),
        ));
        env.set.push((
            "VK_INSTANCE_LAYERS".to_string(),
            append_path_list(current("VK_INSTANCE_LAYERS"), INT4_LAYER),
        ));
    }
    env
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::neural::dll::tests::expect_with;
    use crate::neural::overview;
    use crate::neural::package;
    use std::process::Command;

    const THEIRS: &[u8] = b"theirs";

    fn write(path: &Path, bytes: &[u8]) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    fn read(path: &Path) -> Vec<u8> {
        std::fs::read(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
    }

    /// Emulates upstream `install.sh` at the pin: `remove` deletes what the
    /// manifest lists, the manifest first; a route first removes a previous
    /// install, then lists each file once it is copied, a folder as `name/`,
    /// which `rm -rf` follows when it is a link, sets what `patch_ini.py` sets, and fails
    /// after writing when the package has a `fail-with` file (as
    /// `patch_ini.py` would, part way).
    const INSTALL_SH: &str = r#"#!/bin/bash
set -euo pipefail
model_sha256=@AARDWOLD@
small_sha256=@SMALL@
pkg="$(cd "$(dirname "$0")" && pwd)"
dir="$1"
route="$2"
model="${4:-}"
echo "install.sh $route $model"
manifest="$dir/dlssnr-amd-install.txt"
remove() {
  if [ -f "$manifest" ]; then
    while IFS= read -r p; do
      [ -n "$p" ] && rm -rf "${dir:?}/$p"
    done < "$manifest"
    rm -f "$manifest"
  fi
}
if [ "$route" = remove ]; then remove; echo removed; exit 0; fi
remove
pairs=("$pkg/dlssnr-amd|dlssnr-amd")
case "$route" in
  reshade-feeder)
    for f in "$pkg"/reshade/*; do pairs+=("$f|$(basename "$f")"); done ;;
  reshade-feeder-vulkan|reshade-feeder-dx9)
    for f in "$pkg"/reshade/* "$pkg"/vulkan/*; do
      n="$(basename "$f")"
      [ "$n" = dxgi.dll ] || [ "$n" = ReShadePreset-d3d9.ini ] && continue
      pairs+=("$f|$n")
    done ;;
  optiscaler)
    pairs+=("$pkg/optiscaler/release/OptiScaler.dll|dxgi.dll")
    pairs+=("$pkg/optiscaler/release/OptiScaler.ini|OptiScaler.ini")
    pairs+=("$pkg/optiscaler/release/OptiScaler|OptiScaler")
    [ -e "$dir/vulkan-1.dll" ] || pairs+=("$pkg/optiscaler/vulkan-1.dll|vulkan-1.dll") ;;
  *) echo "unknown route $route" >&2; exit 1 ;;
esac
echo dlssnr-amd-install.txt > "$manifest"
for p in "${pairs[@]}"; do
  src="${p%%|*}"; dst="${p#*|}"
  if [ -d "$src" ]; then
    mkdir -p "$dir/$dst"; cp -r "$src/." "$dir/$dst/"; echo "$dst/" >> "$manifest"
  else
    cp "$src" "$dir/$dst"; echo "$dst" >> "$manifest"
  fi
done
echo dlssnr-amd.ini >> "$manifest"
if [ "$route" = reshade-feeder-dx9 ] && [ -e "$pkg/vulkan/ReShadePreset-d3d9.ini" ]; then
  cp "$pkg/vulkan/ReShadePreset-d3d9.ini" "$dir/ReShadePreset.ini"
fi
if [ "$route" = optiscaler ]; then
  sed -i 's/^LoadAsiPlugins=auto/LoadAsiPlugins=true/; s/^FGShortcutKey=auto/FGShortcutKey=-1/' "$dir/OptiScaler.ini"
fi
printf 'default\n' > "$dir/dlssnr-amd.ini"
if [ "$model" = CC_SILVER_AARDWOLD_OPTIMIZED ]; then
  printf int4 > "$dir/dlssnr-amd/CC_SILVER_AARDWOLD_OPTIMIZED_INT4.bin"
fi
echo "installed $route"
exit "$(cat "$pkg/fail-with" 2>/dev/null || echo 0)"
"#;

    /// A fake package tarball in `dir` (the [`package::LOCAL_ENV`] layout);
    /// returns `dir`.
    fn fake_package(dir: &Path, expect: &Expect, fail_with: Option<u8>) -> PathBuf {
        fake_package_as(dir, "0.0.9", expect, fail_with, &[])
    }

    /// [`fake_package`] of a version, with files of its own.
    fn fake_package_as(
        dir: &Path,
        version: &str,
        expect: &Expect,
        fail_with: Option<u8>,
        own: &[(&str, &str)],
    ) -> PathBuf {
        let src = tempfile::tempdir().unwrap();
        let p = src.path();
        let script = INSTALL_SH
            .replace("@AARDWOLD@", &expect.aardwold.sha256)
            .replace("@SMALL@", &expect.small.sha256);
        write(&p.join("install.sh"), script.as_bytes());
        write(&p.join("model-tools/extract_model.sh"), b"#!/bin/bash\n");
        write(&p.join("dlssnr-amd/shader.spv"), b"spv");
        write(&p.join("reshade/dxgi.dll"), b"reshade dxgi");
        write(&p.join("reshade/ReShade.ini"), b"package ini");
        write(&p.join("reshade/reshade-shaders/x.fx"), b"fx");
        write(&p.join("vulkan/vulkan-1.dll"), b"loader");
        write(&p.join("vulkan/winevulkan.dll"), b"winevulkan");
        write(&p.join("optiscaler/release/OptiScaler.dll"), b"opti");
        write(&p.join("optiscaler/release/OptiScaler.ini"), b"opti ini");
        write(&p.join("optiscaler/release/OptiScaler/x"), b"x");
        write(&p.join("optiscaler/vulkan-1.dll"), b"forwarder");
        if let Some(code) = fail_with {
            write(&p.join("fail-with"), code.to_string().as_bytes());
        }
        for (name, contents) in own {
            write(&p.join(name), contents.as_bytes());
        }
        std::fs::create_dir_all(dir).unwrap();
        let ok = Command::new("tar")
            .arg("-czf")
            .arg(dir.join(package::asset_name(version, Arch::X86_64)))
            .arg("-C")
            .arg(p)
            .arg(".")
            .status()
            .unwrap()
            .success();
        assert!(ok);
        dir.to_path_buf()
    }

    struct World {
        tmp: tempfile::TempDir,
        game: PathBuf,
        ctx: Context,
    }

    impl World {
        fn new() -> World {
            World::with(None)
        }

        fn with(fail_with: Option<u8>) -> World {
            let tmp = tempfile::tempdir().unwrap();
            let expect = expect_with(b"aardwold", b"small");
            let packages = fake_package(&tmp.path().join("pkgs"), &expect, fail_with);
            let root = tmp.path().join("state/dlssnr");
            write(&root.join("models/CC_SILVER_AARDWOLD.bin"), b"aardwold");
            write(&root.join("models/CC_SMALL_FP8.bin"), b"small");
            let game = tmp.path().join("games/Game");
            write(
                &game.join("Game.exe"),
                &crate::neural::pe::tiny_pe(0x8664, 0x20b, &["d3d12.dll"]),
            );
            let drm = tmp.path().join("drm");
            rdna4_card(&drm);
            let ctx = Context {
                root,
                config_dir: tmp.path().join("config"),
                packages: Box::new(move |arch| package::local(&packages, arch)),
                expect,
                drm,
            };
            World { tmp, game, ctx }
        }

        fn req(&self, route: Option<Route>, accept: bool) -> EnableRequest<'_> {
            EnableRequest {
                key: "local-game",
                game_dir: &self.game,
                executable: "Game.exe",
                route,
                model: None,
                accept_anticheat_risk: accept,
                shown_anticheat: None,
            }
        }

        fn enable(&self, route: Route) -> Enabled {
            enable_with(&self.ctx, &self.req(Some(route), false), &[]).unwrap()
        }

        fn entry(&self) -> Option<Entry> {
            state::get(&self.ctx.config_dir, "local-game").unwrap()
        }

        fn ensure(&self, found: &[Detection]) -> Ensured {
            ensure_with(&self.ctx, "local-game", &self.game, "Game.exe", found)
        }

        fn log(&self) -> String {
            std::fs::read_to_string(self.ctx.root.join("logs/LOCAL-GAME.log")).unwrap_or_default()
        }

        fn log_lines(&self) -> usize {
            self.log().lines().count()
        }

        /// From now on, this package is the one Ferestre wants.
        fn pin(&self, version: &str, own: &[(&str, &str)]) {
            let dir = self.tmp.path().join("pkgs");
            std::fs::remove_dir_all(&dir).unwrap();
            fake_package_as(&dir, version, &self.ctx.expect, None, own);
        }

        /// The next launch installs the package pinned last.
        fn update(&self) {
            match self.ensure(&[]) {
                Ensured::Reinstalled(entry) => assert_eq!(Some(entry), self.entry()),
                other => panic!("{other:?}"),
            }
        }

        fn package_dir(&self) -> PathBuf {
            self.ctx.root.join("packages/0.0.9-x86_64")
        }
    }

    /// One GPU card under a `/sys/class/drm`-shaped `drm`, replacing any.
    fn gpu_card(drm: &Path, vendor: &str, device: &str) {
        let _ = std::fs::remove_dir_all(drm);
        write(
            &drm.join("card0/device/vendor"),
            format!("{vendor}\n").as_bytes(),
        );
        write(
            &drm.join("card0/device/device"),
            format!("{device}\n").as_bytes(),
        );
    }

    /// An RX 9070 XT.
    fn rdna4_card(drm: &Path) {
        gpu_card(drm, "0x1002", "0x7550");
    }

    fn det(name: &'static str, kernel: bool, proton_runtime: bool) -> Detection {
        Detection {
            name,
            kernel,
            proton_runtime,
            evidence: PathBuf::new(),
        }
    }

    fn listing(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn every_anti_cheat_needs_an_acknowledgement_kernel_ones_included() {
        let none = BTreeSet::new();
        assert_eq!(gate(&[], &none), Gate::Allowed);
        let both = [
            det("Easy Anti-Cheat", true, true),
            det("Ricochet", true, false),
        ];
        assert_eq!(
            gate(&both, &none),
            Gate::NeedsAcknowledgement(vec!["Easy Anti-Cheat", "Ricochet"])
        );
        assert_eq!(kernel_risk(&both), vec!["Ricochet"]);
        assert_eq!(
            gate(&both, &BTreeSet::from(["Ricochet".to_string()])),
            Gate::NeedsAcknowledgement(vec!["Easy Anti-Cheat"])
        );
        assert_eq!(
            gate(&[det("BattlEye", true, true)], &none),
            Gate::NeedsAcknowledgement(vec!["BattlEye"])
        );
        let acknowledged = BTreeSet::from(["BattlEye".to_string()]);
        assert_eq!(
            gate(&[det("BattlEye", true, true)], &acknowledged),
            Gate::Allowed
        );
    }

    #[test]
    fn a_chosen_route_stays_chosen_through_off_and_on() {
        let w = World::new();
        // Detected: reshade-feeder. Chosen: the Vulkan one.
        w.enable(Route::ReshadeFeederVulkan);
        disable(&w.ctx, "local-game", &w.game, "Game.exe").unwrap();
        assert_eq!(w.entry(), None);
        let again = enable_with(&w.ctx, &w.req(None, false), &[]).unwrap();
        assert_eq!(again.entry.route, Route::ReshadeFeederVulkan);
        assert_eq!(
            state::choice(&w.ctx.config_dir, "local-game")
                .unwrap()
                .map(|c| c.route),
            Some(Route::ReshadeFeederVulkan)
        );
    }

    #[test]
    fn a_script_is_no_place_for_the_mod() {
        let w = World::new();
        std::fs::write(w.game.join("launch.sh"), b"#!/bin/sh\n").unwrap();
        let before = listing(&w.game);
        let mut req = w.req(Some(Route::ReshadeFeeder), true);
        req.executable = "launch.sh";
        let text = format!("{:#}", enable_with(&w.ctx, &req, &[]).unwrap_err());
        assert!(text.contains("choose the .exe it runs"), "{text}");
        assert_eq!(listing(&w.game), before);
        assert_eq!(w.entry(), None);
    }

    #[test]
    fn a_kernel_anti_cheat_is_allowed_only_at_the_persons_own_risk() {
        let w = World::new();
        let ricochet = [det("Ricochet", true, false)];
        let before = listing(&w.game);
        let text = format!(
            "{:#}",
            enable_with(&w.ctx, &w.req(Some(Route::ReshadeFeeder), false), &ricochet).unwrap_err()
        );
        assert!(text.contains("Ricochet, a kernel-level"), "{text}");
        assert!(text.contains("own risk"), "{text}");
        assert!(text.contains("--accept-anticheat-risk"), "{text}");
        assert_eq!(listing(&w.game), before, "no file written");
        assert_eq!(w.entry(), None);

        enable_with(&w.ctx, &w.req(Some(Route::ReshadeFeeder), true), &ricochet).unwrap();
        assert!(w.entry().unwrap().enabled);
        assert!(state::acknowledged(&w.ctx.config_dir, "local-game")
            .unwrap()
            .contains("Ricochet"));
        // Remembered: the launch keeps it.
        assert!(matches!(w.ensure(&ricochet), Ensured::Present(_)));
    }

    #[test]
    fn another_anti_cheat_needs_an_acknowledgement_that_is_remembered() {
        let w = World::new();
        let eac = [det("Easy Anti-Cheat", true, true)];
        let error = enable_with(&w.ctx, &w.req(Some(Route::ReshadeFeeder), false), &eac)
            .unwrap_err()
            .to_string();
        assert!(error.contains("--accept-anticheat-risk"), "{error}");
        assert!(error.contains("Easy Anti-Cheat"), "{error}");
        assert!(!w.game.join(INSTALL_MANIFEST).exists());

        enable_with(&w.ctx, &w.req(Some(Route::ReshadeFeeder), true), &eac).unwrap();
        assert!(state::acknowledged(&w.ctx.config_dir, "local-game")
            .unwrap()
            .contains("Easy Anti-Cheat"));
        enable_with(&w.ctx, &w.req(Some(Route::ReshadeFeeder), false), &eac).unwrap();
        assert!(w.entry().unwrap().enabled);
    }

    #[test]
    fn accepting_covers_only_the_anti_cheats_that_were_shown() {
        let w = World::new();
        let found = [
            det("Easy Anti-Cheat", true, true),
            det("BattlEye", true, true),
        ];
        let shown = ["Easy Anti-Cheat".to_string()];
        let req = EnableRequest {
            shown_anticheat: Some(&shown),
            ..w.req(Some(Route::ReshadeFeeder), true)
        };
        let error = enable_with(&w.ctx, &req, &found).unwrap_err().to_string();
        assert!(error.contains("BattlEye"), "{error}");
        assert!(!error.contains("Easy Anti-Cheat,"), "{error}");
        assert!(!w.game.join(INSTALL_MANIFEST).exists());
        assert!(state::acknowledged(&w.ctx.config_dir, "local-game")
            .unwrap()
            .is_empty());

        let shown = ["Easy Anti-Cheat".to_string(), "BattlEye".to_string()];
        let req = EnableRequest {
            shown_anticheat: Some(&shown),
            ..w.req(Some(Route::ReshadeFeeder), true)
        };
        enable_with(&w.ctx, &req, &found).unwrap();
        assert!(w.entry().unwrap().enabled);
    }

    #[test]
    fn another_mods_files_come_back_byte_identical_after_disable() {
        let w = World::new();
        write(&w.game.join("dxgi.dll"), THEIRS);
        write(&w.game.join("ReShade.ini"), b"their ini");
        write(&w.game.join("reshade-shaders/a.fx"), b"their fx");
        // Old, and in a folder read-only, as a game's own files often are.
        let old = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
        for name in ["dxgi.dll", "reshade-shaders/a.fx"] {
            std::fs::File::options()
                .write(true)
                .open(w.game.join(name))
                .unwrap()
                .set_modified(old)
                .unwrap();
        }
        let shader = w.game.join("reshade-shaders/a.fx");
        let mut readonly = std::fs::metadata(&shader).unwrap().permissions();
        readonly.set_readonly(true);
        std::fs::set_permissions(&shader, readonly).unwrap();
        let enabled = w.enable(Route::ReshadeFeeder);
        assert_eq!(enabled.entry.route, Route::ReshadeFeeder);
        assert_eq!(enabled.entry.install_dir, w.game);
        assert_eq!(read(&w.game.join("dxgi.dll")), b"reshade dxgi");
        assert!(w.game.join("reshade-shaders/x.fx").is_file());
        assert!(verify(&w.package_dir(), &w.game, Route::ReshadeFeeder).is_ok());

        disable(&w.ctx, "local-game", &w.game, "Game.exe").unwrap();
        assert_eq!(read(&w.game.join("dxgi.dll")), THEIRS);
        assert_eq!(read(&w.game.join("ReShade.ini")), b"their ini");
        assert_eq!(read(&w.game.join("reshade-shaders/a.fx")), b"their fx");
        let back = std::fs::metadata(w.game.join("dxgi.dll")).unwrap();
        assert_eq!(back.modified().unwrap(), old);
        let back = std::fs::metadata(&shader).unwrap();
        assert_eq!(back.modified().unwrap(), old);
        assert!(back.permissions().readonly());
        assert!(!w.game.join("reshade-shaders/x.fx").exists());
        assert!(!w.game.join(BACKUP_DIR).exists());
        assert!(!w.game.join(INSTALL_MANIFEST).exists());
        assert_eq!(
            listing(&w.game),
            vec!["Game.exe", "ReShade.ini", "dxgi.dll", "reshade-shaders"]
        );
        assert_eq!(w.entry(), None);
    }

    #[test]
    fn a_failed_install_is_rolled_back_and_not_recorded() {
        let w = World::with(Some(1));
        write(&w.game.join("dxgi.dll"), THEIRS);
        let error = enable_with(
            &w.ctx,
            &w.req(Some(Route::ReshadeFeeder), true),
            &[det("Easy Anti-Cheat", true, true)],
        )
        .unwrap_err();
        let text = format!("{error:#}");
        assert!(
            text.contains("installed reshade-feeder"),
            "log tail: {text}"
        );
        assert_eq!(read(&w.game.join("dxgi.dll")), THEIRS);
        assert!(!w.game.join(INSTALL_MANIFEST).exists());
        assert!(!w.game.join(BACKUP_DIR).exists());
        assert_eq!(listing(&w.game), vec!["Game.exe", "dxgi.dll"]);
        assert_eq!(w.entry(), None);
        assert!(state::acknowledged(&w.ctx.config_dir, "local-game")
            .unwrap()
            .is_empty());
    }

    #[test]
    fn a_tampered_backup_manifest_deletes_nothing() {
        let w = World::new();
        write(&w.game.join("dxgi.dll"), THEIRS);
        let canary = w.game.parent().unwrap().join("canary");
        write(&canary, b"alive");
        w.enable(Route::ReshadeFeeder);
        let manifest = w.game.join(BACKUP_DIR).join("manifest.json");
        let original = std::fs::read_to_string(&manifest).unwrap();
        let json: serde_json::Value = serde_json::from_str(&original).unwrap();
        assert_eq!(json["saved"][0]["path"], "dxgi.dll");
        assert!(json["absent"].as_array().unwrap().len() > 1);
        let mut tampered = Vec::new();
        for bad in ["..", "/tmp/x", "", "a/b", ".", "Game.exe", BACKUP_DIR] {
            let mut saved = json.clone();
            saved["saved"][0]["path"] = serde_json::Value::String(bad.to_string());
            tampered.push((format!("saved {bad:?}"), saved));
            let mut absent = json.clone();
            absent["absent"]
                .as_array_mut()
                .unwrap()
                .push(serde_json::Value::String(bad.to_string()));
            tampered.push((format!("absent {bad:?}"), absent));
        }
        // A name both saved and absent would be put back, then deleted.
        let mut both = json.clone();
        both["absent"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::Value::String("dxgi.dll".into()));
        tampered.push(("saved and absent".into(), both));
        let mut twice = json.clone();
        let first = twice["absent"][0].clone();
        twice["absent"].as_array_mut().unwrap().push(first);
        tampered.push(("absent twice".into(), twice));
        for (bad, json) in tampered {
            std::fs::write(&manifest, json.to_string()).unwrap();
            let before = listing(&w.game);
            let error = disable(&w.ctx, "local-game", &w.game, "Game.exe").unwrap_err();
            assert!(
                format!("{error:#}").contains(BACKUP_DIR),
                "{bad}: {error:#}"
            );
            assert_eq!(listing(&w.game), before, "{bad}");
            assert!(w.game.join(BACKUP_DIR).is_dir(), "{bad}");
            assert_eq!(read(&canary), b"alive");
            assert_eq!(read(&w.game.join(BACKUP_DIR).join("dxgi.dll")), THEIRS);
            assert!(w.entry().is_some(), "{bad}: the entry stays");
            assert!(
                w.game.join(INSTALL_MANIFEST).is_file(),
                "{bad}: not removed"
            );
            std::fs::write(&manifest, &original).unwrap();
        }
        // A saved copy that is a symlink is refused too.
        let copy = w.game.join(BACKUP_DIR).join("dxgi.dll");
        std::fs::remove_file(&copy).unwrap();
        std::os::unix::fs::symlink(&canary, &copy).unwrap();
        let before = listing(&w.game);
        let backup_before = listing(&w.game.join(BACKUP_DIR));
        assert!(disable(&w.ctx, "local-game", &w.game, "Game.exe").is_err());
        assert_eq!(read(&canary), b"alive");
        assert_eq!(listing(&w.game), before);
        assert_eq!(listing(&w.game.join(BACKUP_DIR)), backup_before);
        assert!(w.game.join(INSTALL_MANIFEST).is_file());
        assert!(w.entry().is_some());
    }

    #[test]
    fn choosing_another_route_is_refused_without_changes() {
        let w = World::new();
        write(&w.game.join("winevulkan.dll"), THEIRS);
        w.enable(Route::ReshadeFeederVulkan);
        write(&w.game.join(INI), b"mine");
        let before = listing(&w.game);
        let backup_before = listing(&w.game.join(BACKUP_DIR));
        let lines = w.log_lines();
        let error = enable_with(&w.ctx, &w.req(Some(Route::ReshadeFeederDx9), false), &[])
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("turn it off before choosing another"),
            "{error}"
        );
        assert_eq!(listing(&w.game), before);
        assert_eq!(listing(&w.game.join(BACKUP_DIR)), backup_before);
        assert_eq!(read(&w.game.join(INI)), b"mine");
        assert_eq!(w.log_lines(), lines, "install.sh did not run");
        assert_eq!(w.entry().unwrap().route, Route::ReshadeFeederVulkan);
        assert!(verify(&w.package_dir(), &w.game, Route::ReshadeFeederVulkan).is_ok());
        disable(&w.ctx, "local-game", &w.game, "Game.exe").unwrap();
        assert_eq!(listing(&w.game), vec!["Game.exe", "winevulkan.dll"]);
        assert_eq!(read(&w.game.join("winevulkan.dll")), THEIRS);
    }

    #[test]
    fn a_failed_reenable_keeps_the_backup_and_the_persons_ini() {
        let w = World::new();
        write(&w.game.join("dxgi.dll"), THEIRS);
        w.enable(Route::ReshadeFeeder);
        write(&w.game.join(INI), b"mine");
        let fail = w.package_dir().join("fail-with");
        write(&fail, b"1");
        let error =
            enable_with(&w.ctx, &w.req(Some(Route::ReshadeFeeder), false), &[]).unwrap_err();
        assert!(
            format!("{error:#}").contains("was not removed"),
            "{error:#}"
        );
        assert_eq!(read(&waiting(&w.game, INI)), b"mine");
        assert_eq!(read(&w.game.join(BACKUP_DIR).join("dxgi.dll")), THEIRS);
        assert!(w.entry().unwrap().enabled);

        std::fs::remove_file(&fail).unwrap();
        assert!(matches!(w.ensure(&[]), Ensured::Reinstalled(_)));
        assert_eq!(read(&w.game.join(INI)), b"mine");
        assert_eq!(read(&w.game.join("dxgi.dll")), b"reshade dxgi");
        disable(&w.ctx, "local-game", &w.game, "Game.exe").unwrap();
        assert_eq!(listing(&w.game), vec!["Game.exe", "dxgi.dll"]);
        assert_eq!(read(&w.game.join("dxgi.dll")), THEIRS);
    }

    #[test]
    fn an_ini_from_before_does_not_cost_the_changes_made_since() {
        let w = World::new();
        let ini = w.game.join(INI);
        write(&ini, b"from before");
        w.enable(Route::ReshadeFeeder);
        assert_eq!(read(&ini), b"default\n");
        write(&ini, b"mine");
        // Through an update that fails, too.
        w.pin("0.0.9.1", &[("fail-with", "1")]);
        assert!(matches!(w.ensure(&[]), Ensured::Skipped(_)));
        w.pin("0.0.9.1", &[]);
        w.update();
        assert_eq!(read(&ini), b"mine");
        disable(&w.ctx, "local-game", &w.game, "Game.exe").unwrap();
        assert_eq!(read(&ini), b"from before");
    }

    #[test]
    fn a_changed_package_with_a_wiped_manifest_never_saves_our_old_files() {
        let w = World::new();
        w.enable(Route::ReshadeFeeder);
        std::fs::remove_file(w.game.join(INSTALL_MANIFEST)).unwrap();
        write(
            &w.package_dir().join("reshade/dxgi.dll"),
            b"newer reshade dxgi",
        );
        match w.ensure(&[]) {
            Ensured::Reinstalled(entry) => assert_eq!(entry.route, Route::ReshadeFeeder),
            other => panic!("{other:?}"),
        }
        assert!(!w.game.join(BACKUP_DIR).join("dxgi.dll").exists());
        assert_eq!(read(&w.game.join("dxgi.dll")), b"newer reshade dxgi");
        disable(&w.ctx, "local-game", &w.game, "Game.exe").unwrap();
        assert_eq!(listing(&w.game), vec!["Game.exe"]);
    }

    #[test]
    fn a_file_that_only_the_package_before_had_comes_out_too() {
        let w = World::new();
        w.pin(
            "0.0.9",
            &[("reshade/theirs.dll", "ours"), ("reshade/new.dll", "ours")],
        );
        write(&w.game.join("theirs.dll"), THEIRS);
        w.enable(Route::ReshadeFeeder);
        w.pin("0.0.9.1", &[]);
        w.update();
        disable(&w.ctx, "local-game", &w.game, "Game.exe").unwrap();
        assert_eq!(listing(&w.game), vec!["Game.exe", "theirs.dll"]);
        assert_eq!(read(&w.game.join("theirs.dll")), THEIRS);
    }

    #[test]
    fn a_moved_executable_takes_the_old_install_out_first() {
        let w = World::new();
        write(&w.game.join("dxgi.dll"), THEIRS);
        w.enable(Route::ReshadeFeeder);
        let bin = w.game.join("Bin");
        write(
            &bin.join("Game.exe"),
            &crate::neural::pe::tiny_pe(0x8664, 0x20b, &["d3d12.dll"]),
        );
        // Enable refuses a second folder while the first holds the mod.
        let req = EnableRequest {
            executable: "Bin/Game.exe",
            ..w.req(Some(Route::ReshadeFeeder), false)
        };
        let error = enable_with(&w.ctx, &req, &[]).unwrap_err().to_string();
        assert!(error.contains("turn it off"), "{error}");
        assert_eq!(listing(&bin), vec!["Game.exe"]);

        match ensure_with(&w.ctx, "local-game", &w.game, "Bin/Game.exe", &[]) {
            Ensured::Reinstalled(entry) => assert_eq!(entry.install_dir, bin),
            other => panic!("{other:?}"),
        }
        assert_eq!(listing(&w.game), vec!["Bin", "Game.exe", "dxgi.dll"]);
        assert_eq!(read(&w.game.join("dxgi.dll")), THEIRS);
        assert!(verify(&w.package_dir(), &bin, Route::ReshadeFeeder).is_ok());
        disable(&w.ctx, "local-game", &w.game, "Bin/Game.exe").unwrap();
        assert_eq!(listing(&bin), vec!["Game.exe"]);
        assert_eq!(w.entry(), None);
    }

    #[test]
    fn a_moved_executable_whose_old_install_cannot_come_out_is_skipped() {
        let w = World::new();
        w.enable(Route::ReshadeFeeder);
        let mut entry = w.entry().unwrap();
        entry.package = "0.0.8".into();
        state::put(&w.ctx.config_dir, "local-game", &entry).unwrap();
        let bin = w.game.join("Bin");
        write(
            &bin.join("Game.exe"),
            &crate::neural::pe::tiny_pe(0x8664, 0x20b, &["d3d12.dll"]),
        );
        let before = listing(&w.game);
        match ensure_with(&w.ctx, "local-game", &w.game, "Bin/Game.exe", &[]) {
            Ensured::Skipped(reason) => assert!(reason.contains("taken out"), "{reason}"),
            other => panic!("{other:?}"),
        }
        assert_eq!(listing(&w.game), before);
        assert_eq!(listing(&bin), vec!["Game.exe"]);
        assert_eq!(w.entry().unwrap().install_dir, w.game);
    }

    #[test]
    fn an_absolute_executable_installs_beside_itself() {
        let w = World::new();
        let elsewhere = w.tmp.path().join("elsewhere");
        write(
            &elsewhere.join("Game.exe"),
            &crate::neural::pe::tiny_pe(0x8664, 0x20b, &["d3d11.dll"]),
        );
        let executable = elsewhere.join("Game.exe").display().to_string();
        assert_eq!(exe_dir(&w.game, &executable), elsewhere);
        assert_eq!(
            exe_dir(Path::new("/g"), r"Bin\Win64\Game.exe"),
            PathBuf::from("/g/Bin/Win64")
        );
        let before = listing(&w.game);
        let req = EnableRequest {
            executable: &executable,
            ..w.req(None, false)
        };
        let enabled = enable_with(&w.ctx, &req, &[]).unwrap();
        assert_eq!(enabled.entry.route, Route::ReshadeFeeder, "detected");
        assert_eq!(enabled.entry.install_dir, elsewhere);
        assert!(elsewhere.join(INSTALL_MANIFEST).is_file());
        assert_eq!(listing(&w.game), before);
    }

    #[test]
    fn optiscaler_verifies_vulkan_1_only_when_it_installed_it() {
        let w = World::new();
        write(&w.game.join("vulkan-1.dll"), b"the game's loader");
        w.enable(Route::Optiscaler);
        let listed = std::fs::read_to_string(w.game.join(INSTALL_MANIFEST)).unwrap();
        assert!(!listed.lines().any(|l| l == "vulkan-1.dll"));
        assert!(verify(&w.package_dir(), &w.game, Route::Optiscaler).is_ok());
        disable(&w.ctx, "local-game", &w.game, "Game.exe").unwrap();
        assert_eq!(read(&w.game.join("vulkan-1.dll")), b"the game's loader");

        std::fs::remove_file(w.game.join("vulkan-1.dll")).unwrap();
        w.enable(Route::Optiscaler);
        assert_eq!(read(&w.game.join("vulkan-1.dll")), b"forwarder");
        assert!(verify(&w.package_dir(), &w.game, Route::Optiscaler).is_ok());
        write(&w.game.join("vulkan-1.dll"), b"corrupt");
        let error = verify(&w.package_dir(), &w.game, Route::Optiscaler).unwrap_err();
        assert!(error.contains("vulkan-1.dll"), "{error}");
        disable(&w.ctx, "local-game", &w.game, "Game.exe").unwrap();
        assert!(!w.game.join("vulkan-1.dll").exists());
    }

    #[test]
    fn optiscaler_goes_in_under_the_chosen_name_and_comes_out_whole() {
        let w = World::new();
        write(&w.game.join("winmm.dll"), THEIRS);
        state::set_proxy(&w.ctx.config_dir, "local-game", Some("WinMM.dll")).unwrap();
        let enabled = w.enable(Route::Optiscaler);
        assert_eq!(enabled.entry.proxy.as_deref(), Some("winmm"));
        let optiscaler = read(&w.package_dir().join("optiscaler/release/OptiScaler.dll"));
        assert_eq!(read(&w.game.join("winmm.dll")), optiscaler);
        assert!(!w.game.join("dxgi.dll").exists());
        let listed = std::fs::read_to_string(w.game.join(INSTALL_MANIFEST)).unwrap();
        assert!(listed.lines().any(|l| l == "winmm.dll"), "{listed}");
        assert!(!listed.lines().any(|l| l == "dxgi.dll"), "{listed}");
        assert!(verify_as(&w.package_dir(), &w.game, Route::Optiscaler, Some("winmm")).is_ok());
        assert!(verify(&w.package_dir(), &w.game, Route::Optiscaler).is_err());
        assert!(matches!(w.ensure(&[]), Ensured::Present(_)));

        let env = launch_env(&enabled.entry, &w.game, &|_| None);
        assert_eq!(env.set[0], ("WINEDLLOVERRIDES".into(), "winmm=n,b".into()));

        // Back to dxgi: the next launch installs it under that name.
        state::set_proxy(&w.ctx.config_dir, "local-game", Some("dxgi")).unwrap();
        match w.ensure(&[]) {
            Ensured::Reinstalled(entry) => assert_eq!(entry.proxy, None),
            other => panic!("{other:?}"),
        }
        assert_eq!(read(&w.game.join("dxgi.dll")), optiscaler);
        assert_eq!(read(&w.game.join("winmm.dll")), THEIRS);

        // And to winmm again, then off: the person's winmm.dll is back.
        state::set_proxy(&w.ctx.config_dir, "local-game", Some("winmm")).unwrap();
        assert!(matches!(w.ensure(&[]), Ensured::Reinstalled(_)));
        assert_eq!(read(&w.game.join("winmm.dll")), optiscaler);
        disable(&w.ctx, "local-game", &w.game, "Game.exe").unwrap();
        assert_eq!(read(&w.game.join("winmm.dll")), THEIRS);
        assert_eq!(listing(&w.game), vec!["Game.exe", "winmm.dll"]);
        assert_eq!(
            state::proxy(&w.ctx.config_dir, "local-game")
                .unwrap()
                .as_deref(),
            Some("winmm"),
            "the choice outlives turning it off"
        );
    }

    #[test]
    fn a_proxy_name_is_one_optiscaler_loads_as() {
        let config = tempfile::tempdir().unwrap();
        for bad in ["kernel32", "../dxgi", "", "dxgi.exe"] {
            assert!(
                state::set_proxy(config.path(), "g", Some(bad)).is_err(),
                "{bad:?}"
            );
        }
        state::set_proxy(config.path(), "g", Some("VERSION.DLL")).unwrap();
        assert_eq!(
            state::proxy(config.path(), "G").unwrap().as_deref(),
            Some("version")
        );
    }

    #[test]
    fn the_menu_key_is_set_only_in_nr_control_keeping_line_endings() {
        let ini =
            "[Other]\r\nMenuKey = End\r\n[NRControl]\r\n; MenuKey = x\r\nMenuKey = End\r\nX=1\r\n";
        let changed = with_menu_key(ini, "Ctrl+Y").unwrap();
        assert_eq!(
            changed,
            "[Other]\r\nMenuKey = End\r\n[NRControl]\r\n; MenuKey = x\r\nMenuKey = Ctrl+Y\r\nX=1\r\n"
        );
        assert_eq!(with_menu_key(&changed, "Ctrl+Y"), None);
        assert_eq!(with_menu_key("[NRControl]\nOther = 1\n", "F7"), None);
    }

    #[test]
    fn the_configured_menu_key_reaches_an_installed_game() {
        let w = World::new();
        w.enable(Route::Optiscaler);
        write(&w.game.join(INI), b"[NRControl]\nMenuKey = End\n");
        assert!(matches!(w.ensure(&[]), Ensured::Present(_)));
        assert_eq!(
            read(&w.game.join(INI)),
            b"[NRControl]\nMenuKey = Ctrl+Y\n",
            "Ctrl+Y unless another key is set"
        );
        crate::settings::set_dlssnr_menu_key(&w.ctx.config_dir, Some("F7")).unwrap();
        assert!(matches!(w.ensure(&[]), Ensured::Present(_)));
        assert_eq!(read(&w.game.join(INI)), b"[NRControl]\nMenuKey = F7\n");
    }

    #[test]
    fn optiscalers_menu_opens_with_home_unless_a_key_was_chosen() {
        let ini =
            "[FG]\r\nShortcutKey=auto\r\n[Menu]\r\nShortcutKey=auto\r\nFpsShortcutKey=auto\r\n";
        let changed = with_optiscaler_key(ini).unwrap();
        assert_eq!(
            changed,
            "[FG]\r\nShortcutKey=auto\r\n[Menu]\r\nShortcutKey=0x24\r\nFpsShortcutKey=auto\r\n"
        );
        assert_eq!(with_optiscaler_key(&changed), None);
        assert_eq!(with_optiscaler_key("[Menu]\nShortcutKey=0x23\n"), None);

        let w = World::new();
        w.enable(Route::Optiscaler);
        let ini = w.game.join(OPTISCALER_INI);
        write(&ini, b"[Menu]\nShortcutKey=auto\n");
        assert!(matches!(w.ensure(&[]), Ensured::Present(_)));
        assert_eq!(read(&ini), b"[Menu]\nShortcutKey=0x24\n");
    }

    #[test]
    fn optiscaler_refuses_a_32_bit_executable() {
        let w = World::new();
        write(
            &w.game.join("Game.exe"),
            &crate::neural::pe::tiny_pe(0x14c, 0x10b, &["d3d11.dll"]),
        );
        let error = enable_with(&w.ctx, &w.req(Some(Route::Optiscaler), false), &[])
            .unwrap_err()
            .to_string();
        assert!(error.contains("32-bit"), "{error}");
        assert_eq!(w.entry(), None);
    }

    #[test]
    fn an_unknown_api_asks_for_a_route() {
        let w = World::new();
        write(
            &w.game.join("Game.exe"),
            &crate::neural::pe::tiny_pe(0x8664, 0x20b, &["opengl32.dll"]),
        );
        let error = enable_with(&w.ctx, &w.req(None, false), &[])
            .unwrap_err()
            .to_string();
        assert!(error.contains("--route"), "{error}");
    }

    #[test]
    fn a_game_folder_with_spaces_and_unicode_works() {
        let w = World::new();
        let game = w.tmp.path().join("Mé Game");
        write(
            &game.join("Bin 64/Game.exe"),
            &crate::neural::pe::tiny_pe(0x8664, 0x20b, &["vulkan-1.dll"]),
        );
        write(&game.join("Bin 64/winevulkan.dll"), THEIRS);
        let req = EnableRequest {
            key: "local-game",
            game_dir: &game,
            executable: r"Bin 64\Game.exe",
            route: None,
            model: None,
            accept_anticheat_risk: false,
            shown_anticheat: None,
        };
        let enabled = enable_with(&w.ctx, &req, &[]).unwrap();
        let bin = game.join("Bin 64");
        assert_eq!(enabled.entry.route, Route::ReshadeFeederVulkan);
        assert_eq!(enabled.entry.install_dir, bin);
        assert!(verify(&w.package_dir(), &bin, Route::ReshadeFeederVulkan).is_ok());
        disable(&w.ctx, "local-game", &game, r"Bin 64\Game.exe").unwrap();
        assert_eq!(read(&bin.join("winevulkan.dll")), THEIRS);
        assert_eq!(listing(&bin), vec!["Game.exe", "winevulkan.dll"]);
    }

    #[test]
    fn a_hand_made_install_is_refused() {
        let w = World::new();
        write(&w.game.join(INSTALL_MANIFEST), b"dxgi.dll\n");
        let error = enable_with(&w.ctx, &w.req(Some(Route::ReshadeFeeder), false), &[])
            .unwrap_err()
            .to_string();
        assert!(error.contains("installed by hand"), "{error}");
        assert!(!w.game.join(BACKUP_DIR).exists());
    }

    #[test]
    fn a_model_that_is_not_cached_is_refused() {
        let w = World::new();
        std::fs::remove_file(w.ctx.root.join("models/CC_SMALL_FP8.bin")).unwrap();
        let req = EnableRequest {
            model: Some(Network::SmallFp8Experimental),
            ..w.req(Some(Route::ReshadeFeeder), false)
        };
        assert!(enable_with(&w.ctx, &req, &[]).is_err());
        let enabled = w.enable(Route::ReshadeFeeder);
        assert_eq!(enabled.entry.model, Network::SilverAardwold, "the default");
        std::fs::remove_file(w.ctx.root.join("models/CC_SILVER_AARDWOLD.bin")).unwrap();
        disable(&w.ctx, "local-game", &w.game, "Game.exe").unwrap();
        let error = enable_with(&w.ctx, &w.req(Some(Route::ReshadeFeeder), false), &[])
            .unwrap_err()
            .to_string();
        assert!(error.contains("ferestre neural setup"), "{error}");
    }

    #[test]
    fn a_wiped_install_is_redone_without_backing_up_our_own_files() {
        let w = World::new();
        write(&w.game.join("dxgi.dll"), THEIRS);
        w.enable(Route::ReshadeFeeder);
        std::fs::remove_dir_all(w.game.join("dlssnr-amd")).unwrap();
        std::fs::remove_file(w.game.join(INSTALL_MANIFEST)).unwrap();
        match w.ensure(&[]) {
            Ensured::Reinstalled(entry) => assert_eq!(entry.route, Route::ReshadeFeeder),
            other => panic!("{other:?}"),
        }
        assert!(w.game.join(INSTALL_MANIFEST).is_file());
        assert_eq!(read(&w.game.join(BACKUP_DIR).join("dxgi.dll")), THEIRS);
        assert!(!w.game.join(BACKUP_DIR).join("dlssnr-amd.ini").exists());
        disable(&w.ctx, "local-game", &w.game, "Game.exe").unwrap();
        assert_eq!(read(&w.game.join("dxgi.dll")), THEIRS);
        assert_eq!(listing(&w.game), vec!["Game.exe", "dxgi.dll"]);
    }

    #[test]
    fn the_persons_ini_survives_a_reinstall() {
        let w = World::new();
        w.enable(Route::ReshadeFeeder);
        write(&w.game.join("dlssnr-amd.ini"), b"mine");
        write(&w.game.join("dxgi.dll"), b"replaced by a game update");
        assert!(matches!(w.ensure(&[]), Ensured::Reinstalled(_)));
        assert_eq!(read(&w.game.join("dlssnr-amd.ini")), b"mine");
        assert_eq!(read(&w.game.join("dxgi.dll")), b"reshade dxgi");
    }

    const OPTI_INI: &str = "optiscaler/release/OptiScaler.ini";

    #[test]
    fn an_update_keeps_what_was_changed_in_optiscaler_ini() {
        let w = World::new();
        let old = "; 1\r\n[Upscalers]\r\nDx11Upscaler=auto\r\nDx12Upscaler=auto\r\n\
                   [Menu]\r\nLightTheme=auto\r\nScale=auto\r\nShortcutKey=auto\r\n\
                   FGShortcutKey=auto\r\n[Plugins]\r\nLoadAsiPlugins=auto\r\n";
        w.pin("0.0.9", &[(OPTI_INI, old)]);
        w.enable(Route::Optiscaler);
        let ini = w.game.join(OPTISCALER_INI);
        // As OptiScaler's own menu saves it.
        let theirs = "; 1\r\n[Upscalers]\r\nDx11Upscaler = auto\r\nDx12Upscaler = ffx\r\n\
                      [Menu]\r\nLightTheme = true\r\nScale = auto\r\nShortcutKey = 0x2D\r\n\
                      FGShortcutKey = 0x23\r\n[Plugins]\r\nLoadAsiPlugins = false\r\n";
        write(&ini, theirs.as_bytes());

        let new = "; 2\r\n[Upscalers]\r\nDx12Upscaler=auto\r\nDx11Upscaler=fsr31\r\n\
                   [Menu]\r\nTheme=auto\r\nScale=1.5\r\nShortcutKey=auto\r\n\
                   FGShortcutKey=auto\r\n[Plugins]\r\nLoadAsiPlugins=auto\r\n";
        w.pin("0.0.9.1", &[(OPTI_INI, new)]);
        w.update();
        assert_eq!(w.entry().unwrap().package, "0.0.9.1");
        let merged = "; 2\r\n[Upscalers]\r\nDx12Upscaler=ffx\r\nDx11Upscaler=fsr31\r\n\
                      [Menu]\r\nLightTheme=true\r\nTheme=auto\r\nScale=1.5\r\nShortcutKey=0x2D\r\n\
                      FGShortcutKey=0x23\r\n[Plugins]\r\nLoadAsiPlugins=true\r\n";
        assert_eq!(String::from_utf8(read(&ini)).unwrap(), merged);

        assert!(matches!(w.ensure(&[]), Ensured::Present(_)));
        assert_eq!(listing(&w.game.join(BACKUP_DIR)), vec![BACKUP_MANIFEST]);
        disable(&w.ctx, "local-game", &w.game, "Game.exe").unwrap();
        assert_eq!(listing(&w.game), vec!["Game.exe"]);
    }

    #[test]
    fn only_changed_values_go_into_a_newer_ini() {
        // The new package has x=new; the install has set y.
        let merged = |theirs: &str| {
            with_their_values(
                "[A]\nx=new\ny=set\n;x=c\n[B]\nx=auto\n",
                theirs,
                "[A]\nx=auto\ny=auto\nz=auto\n[B]\nx=auto\n",
            )
        };
        let ini = |a: &str, b: &str| format!("[A]\nx={a}\ny=set\n;x=c\n[B]\nx={b}\n");
        assert_eq!(merged("[A]\nx=auto\n[B]\nx=auto\n"), ini("new", "auto"));
        assert_eq!(merged("[B]\nx=2\n"), ini("new", "2"));
        assert_eq!(merged("[A]\nx=2\nx=3\n"), ini("3", "auto"));
        assert_eq!(
            merged("\u{feff}[a]\r\n X = 2 = 3 \r\n"),
            ini("2 = 3", "auto")
        );
        // As the install set it, unchanged, only a comment, in no section.
        assert_eq!(
            merged("w=2\n[A]\ny=set\nz=auto\n;x=2\n#x=2\n"),
            ini("new", "auto")
        );
        // Another value than the install's is theirs, but for the one the mod
        // needs.
        assert_eq!(merged("[A]\ny=2\n"), ini("new", "auto").replace("set", "2"));
        let needed = "[Plugins]\nLoadAsiPlugins=true\n";
        assert_eq!(
            with_their_values(needed, "[plugins]\nloadasiplugins=false\n", ""),
            needed
        );
    }

    #[test]
    fn values_the_newer_ini_does_not_list_are_kept() {
        let merged =
            |fresh: &str, theirs: &str| with_their_values(fresh, theirs, "[A]\nold=auto\nsame=1\n");
        // OptiScaler's old name of a setting, settings only its menu writes
        // (one never touched, one set twice), and a section of the person's.
        let theirs = "[a]\nOld = 2\nsame = 1\nTab = true\nCards = AUTO\nNew=1\nNew=2\n\
                      [My upscaler]\nUpscalerIndex = 3\n";
        assert_eq!(
            merged("; top\n[A]\nx=auto\n[B]\n[A]\n", theirs),
            "; top\n[A]\nNew=2\nOld=2\nTab=true\nx=auto\n[B]\n[A]\n\
             [My upscaler]\nUpscalerIndex=3\n"
        );
        // The file's line endings, also after a last line that has none.
        assert_eq!(
            merged("[B]\r\nx=1\r\n[A]", "[A]\nold=2\n[C]\ny=3"),
            "[B]\r\nx=1\r\n[A]\r\nold=2\r\n[C]\r\ny=3\r\n"
        );
        assert_eq!(merged("[B]\nx=1", "[C]\ny=3"), "[B]\nx=1\n[C]\ny=3\n");
        // Once in, they stay as they are at the next update.
        let once = merged("[A]\nx=auto\n", "[A]\nold=2\n");
        assert_eq!(
            with_their_values("[A]\nx=auto\n", &once, "[A]\nx=auto\n"),
            once
        );
    }

    #[test]
    fn a_damaged_ini_gives_way_to_the_packages() {
        let fresh = "[Menu]\nShortcutKey=0x24\nScale=auto\n";
        for damaged in [
            &b""[..],
            &[0; 64],
            b"[Menu]\nScale=\0\n",
            b"\xff\xfe[\0",
            b"[Me",
        ] {
            let w = World::new();
            w.pin("0.0.9", &[(OPTI_INI, fresh)]);
            w.enable(Route::Optiscaler);
            write(&w.game.join(OPTISCALER_INI), damaged);
            w.pin("0.0.9.1", &[(OPTI_INI, fresh)]);
            w.update();
            assert_eq!(read(&w.game.join(OPTISCALER_INI)), fresh.as_bytes());
            let old = w.game.join(KEPT_DIR).join("OptiScaler.ini.old");
            assert_eq!(read(&old), damaged);
            let log = w.log();
            assert!(log.contains("ferestre: OptiScaler.ini is"), "{log}");
            assert!(log.contains(&old.display().to_string()), "{log}");
            assert!(matches!(w.ensure(&[]), Ensured::Present(_)));
        }
    }

    #[test]
    fn an_update_keeps_reshades_files_that_were_changed() {
        const INI: &str = "reshade/ReShade.ini";
        const PRESET: &str = "reshade/ReShadePreset.ini";
        const DX9_PRESET: &str = "vulkan/ReShadePreset-d3d9.ini";
        for route in [Route::ReshadeFeeder, Route::ReshadeFeederDx9] {
            let w = World::new();
            let (ini, preset) = (w.game.join("ReShade.ini"), w.game.join("ReShadePreset.ini"));
            write(&ini, b"from before");
            w.pin(
                "0.0.9",
                &[
                    (INI, "a=1\n"),
                    (PRESET, "p=1\n"),
                    (DX9_PRESET, "p=1\n;dx9\n"),
                ],
            );
            w.enable(route);
            write(&ini, b"a=1\nmine=1\n");
            w.pin(
                "0.0.9.1",
                &[(INI, "a=2\n"), (PRESET, "p=2\n"), (DX9_PRESET, "p=2\n")],
            );
            w.update();
            assert_eq!(read(&ini), b"a=1\nmine=1\n", "{route}");
            assert_eq!(read(&preset), b"p=2\n", "{route}");

            // And from one update to the next.
            write(&preset, b"p=mine\n");
            w.pin(
                "0.0.9.2",
                &[(INI, "a=3\n"), (PRESET, "p=3\n"), (DX9_PRESET, "p=3\n")],
            );
            w.update();
            assert_eq!(read(&ini), b"a=1\nmine=1\n", "{route}");
            assert_eq!(read(&preset), b"p=mine\n", "{route}");
            disable(&w.ctx, "local-game", &w.game, "Game.exe").unwrap();
            assert_eq!(read(&ini), b"from before", "{route}");
            assert_eq!(listing(&w.game), vec!["Game.exe", "ReShade.ini"], "{route}");
        }
    }

    #[test]
    fn settings_outlast_an_install_that_failed_or_was_cut_off() {
        let w = World::new();
        w.enable(Route::ReshadeFeeder);
        let ini = w.game.join("ReShade.ini");
        write(&ini, b"mine=1\n");
        w.pin("0.0.9.1", &[("fail-with", "1")]);
        for _ in 0..2 {
            assert!(matches!(w.ensure(&[]), Ensured::Skipped(_)));
            assert!(!ini.exists());
        }
        w.pin("0.0.9.1", &[]);
        w.update();
        assert_eq!(read(&ini), b"mine=1\n");

        // Ferestre was killed, and its install.sh ran to the end alone.
        write(&waiting(&w.game, "ReShade.ini"), b"mine=2\n");
        write(&waiting(&w.game, INI), b"mine");
        w.update();
        assert_eq!(read(&ini), b"mine=2\n");
        assert_eq!(read(&w.game.join(INI)), b"mine");
        assert!(matches!(w.ensure(&[]), Ensured::Present(_)));
    }

    /// The names in a folder of the kept files, or none when it is not there.
    fn kept_in(w: &World, folder: &str) -> Vec<String> {
        let dir = w.game.join(KEPT_DIR).join(folder);
        if dir.is_dir() {
            listing(&dir)
        } else {
            Vec::new()
        }
    }

    #[test]
    fn an_update_keeps_a_persons_own_shaders() {
        let w = World::new();
        let shaders = w.game.join("reshade-shaders");
        // One from before the mod, which a first install leaves in place.
        write(&shaders.join("Shaders/Before.fx"), b"before");
        w.pin(
            "0.0.9",
            &[
                ("reshade/reshade-shaders/gone.fx", "old"),
                ("int4/dlssnr-amd/int4/net", "1"),
            ],
        );
        w.enable(Route::ReshadeFeeder);
        // The real install.sh copies this one too.
        write(&w.game.join("dlssnr-amd/int4/net"), b"1");
        write(&shaders.join("Shaders/Mine.fx"), b"mine");
        write(&w.game.join("dlssnr-amd/lang/Deutsch.txt"), b"deutsch");
        write(&w.game.join("elsewhere/a.png"), b"a");
        std::os::unix::fs::symlink("../elsewhere", shaders.join("Textures")).unwrap();
        // Made on this machine: a new package makes its own.
        write(&w.game.join("dlssnr-amd/optimized/pipeline.cache"), b"c");
        write(&w.game.join("dlssnr-amd/int4/pipeline-binaries/1"), b"c");
        write(&w.game.join("dlssnr-amd/CC_SMALL_FP8.bin"), b"c");

        for version in ["0.0.9.1", "0.0.9.2"] {
            w.pin(version, &[("reshade/reshade-shaders/x.fx", version)]);
            w.update();
            assert_eq!(listing(&shaders), vec!["Shaders", "Textures", "x.fx"]);
            assert_eq!(read(&shaders.join("x.fx")), version.as_bytes());
            assert_eq!(read(&shaders.join("Shaders/Mine.fx")), b"mine");
            assert_eq!(read(&shaders.join("Shaders/Before.fx")), b"before");
            let link = std::fs::read_link(shaders.join("Textures")).unwrap();
            assert_eq!(link, Path::new("../elsewhere"));
            assert_eq!(read(&w.game.join("elsewhere/a.png")), b"a");
            let lang = w.game.join("dlssnr-amd/lang/Deutsch.txt");
            assert_eq!(read(&lang), b"deutsch");
            assert!(!w.game.join("dlssnr-amd/optimized").exists());
            assert!(!w.game.join("dlssnr-amd/int4").exists());
            assert_eq!(kept_in(&w, ADDED), Vec::<String>::new());
            assert_eq!(kept_in(&w, ADDED_OLD), Vec::<String>::new());
            assert!(!w.log().contains("ferestre:"), "{}", w.log());
            assert!(matches!(w.ensure(&[]), Ensured::Present(_)));
        }
        disable(&w.ctx, "local-game", &w.game, "Game.exe").unwrap();
        assert_eq!(
            listing(&w.game),
            vec!["Game.exe", "elsewhere", "reshade-shaders"]
        );
        assert_eq!(listing(&shaders), vec!["Shaders"]);
        assert_eq!(listing(&shaders.join("Shaders")), vec!["Before.fx"]);
    }

    #[test]
    fn an_update_keeps_custom_upscalers_and_plugins() {
        const README: &str = "optiscaler/release/OptiScaler/custom/README.txt";
        const LIBRARY: &str = "optiscaler/release/OptiScaler/lib.dll";
        const PLUGIN: &str = "optiscaler/asi/dlssnr-amd.asi";
        const PROBE: &str = "optiscaler/asi/nr_present_probe.exe";
        const LICENCE: &str = "optiscaler/OptiScaler_LICENSE.txt";
        const OTHER_LICENCE: &str = "optiscaler/release/Licenses/a.md";
        let w = World::new();
        w.pin(
            "0.0.9",
            &[
                (LIBRARY, "1"),
                (PLUGIN, "1"),
                (PROBE, "1"),
                (LICENCE, "1"),
                (OTHER_LICENCE, "1"),
            ],
        );
        w.enable(Route::Optiscaler);
        let folder = w.game.join("OptiScaler");
        // What the real install.sh copies there too.
        write(&folder.join("plugins/dlssnr-amd.asi"), b"1");
        write(&folder.join("Licenses/OptiScaler_LICENSE.txt"), b"1");
        write(&folder.join("Licenses/a.md"), b"1");
        write(&w.game.join("dlssnr-amd/nr_present_probe.exe"), b"1");
        write(&folder.join("Custom/mine/ffx/x.dll"), b"mine");
        write(&folder.join("Custom/readme.txt"), b"my notes");
        write(&folder.join("plugins/other.asi"), b"other");
        write(&folder.join("lib.dll"), b"swapped");

        w.pin("0.0.9.1", &[(LIBRARY, "2"), (README, "how"), (PLUGIN, "2")]);
        w.update();
        // The new package's folder, whatever its case.
        assert_eq!(listing(&folder), vec!["custom", "lib.dll", "plugins", "x"]);
        assert_eq!(read(&folder.join("custom/mine/ffx/x.dll")), b"mine");
        assert_eq!(listing(&folder.join("plugins")), vec!["other.asi"]);
        assert_eq!(listing(&w.game.join("dlssnr-amd")).len(), 3);
        // Where the package has a file of the name, it wins, and the log says
        // where the person's is.
        assert_eq!(read(&folder.join("lib.dll")), b"2");
        assert_eq!(read(&folder.join("custom/README.txt")), b"how");
        let old = w.game.join(KEPT_DIR).join("added.old/OptiScaler");
        assert_eq!(read(&old.join("lib.dll")), b"swapped");
        assert_eq!(read(&old.join("Custom/readme.txt")), b"my notes");
        let log = w.log();
        assert_eq!(log.matches("ferestre:").count(), 2, "{log}");
        for name in ["lib.dll", "Custom/readme.txt"] {
            assert!(log.contains(&old.join(name).display().to_string()), "{log}");
        }
        assert!(matches!(w.ensure(&[]), Ensured::Present(_)));

        // The next one does not write over what is kept already.
        write(&folder.join("lib.dll"), b"swapped again");
        w.pin("0.0.9.2", &[(LIBRARY, "3")]);
        w.update();
        assert_eq!(read(&old.join("lib.dll")), b"swapped");
        let again = w.game.join(KEPT_DIR).join("added.old.1/OptiScaler");
        assert_eq!(read(&again.join("lib.dll")), b"swapped again");
        assert_eq!(read(&folder.join("custom/mine/ffx/x.dll")), b"mine");
    }

    #[test]
    fn added_files_outlast_an_install_that_failed_or_was_cut_off() {
        let w = World::new();
        w.enable(Route::ReshadeFeeder);
        let shaders = w.game.join("reshade-shaders");
        write(&shaders.join("Mine.fx"), b"1");
        w.pin("0.0.9.1", &[("fail-with", "1")]);
        for _ in 0..2 {
            assert!(matches!(w.ensure(&[]), Ensured::Skipped(_)));
            assert_eq!(listing(&w.game), vec![KEPT_DIR, "Game.exe"]);
        }
        let new = "reshade/reshade-shaders/new.fx";
        w.pin("0.0.9.1", &[(new, "new")]);
        w.update();
        assert_eq!(listing(&shaders), vec!["Mine.fx", "new.fx", "x.fx"]);
        assert_eq!(read(&shaders.join("Mine.fx")), b"1");
        assert!(!w.game.join(KEPT_DIR).exists());

        // Killed after its install.sh ran: the new package's files are there,
        // one of them half.
        let waiting = w.game.join(KEPT_DIR).join("added/reshade-shaders");
        write(&waiting.join("Mine.fx"), b"2");
        write(&shaders.join("new2.fx"), b"ne");
        w.pin(
            "0.0.9.2",
            &[(new, "new"), (&new.replace("w.", "w2."), "new2")],
        );
        w.update();
        assert_eq!(
            listing(&shaders),
            vec!["Mine.fx", "Mine.fx.1", "new.fx", "new2.fx", "x.fx"]
        );
        for (name, contents) in [("Mine.fx", "2"), ("Mine.fx.1", "1"), ("new2.fx", "new2")] {
            assert_eq!(read(&shaders.join(name)), contents.as_bytes());
        }
        assert!(!w.game.join(KEPT_DIR).exists());
        assert!(!w.log().contains("ferestre:"), "{}", w.log());
        assert!(matches!(w.ensure(&[]), Ensured::Present(_)));
    }

    #[test]
    fn settings_that_cannot_be_read_stop_neither_an_update_nor_a_pause() {
        for pause in [false, true] {
            let w = World::new();
            w.enable(Route::ReshadeFeeder);
            let ini = w.game.join("ReShade.ini");
            std::fs::remove_file(&ini).unwrap();
            write(&ini.join("mine"), b"mine");
            if pause {
                gpu_card(&w.ctx.drm, "0x10de", "0x2684");
                assert!(matches!(w.ensure(&[]), Ensured::Paused(_)));
                rdna4_card(&w.ctx.drm);
            }
            w.pin("0.0.9.1", &[]);
            w.update();
            assert_eq!(read(&ini), b"package ini");
            let old = w.game.join(KEPT_DIR).join("ReShade.ini.old");
            assert_eq!(read(&old.join("mine")), b"mine");
            assert!(w.log().contains(&old.display().to_string()));
        }
    }

    #[test]
    fn added_files_that_cannot_be_kept_stop_the_update() {
        let w = World::new();
        w.enable(Route::ReshadeFeeder);
        let mine = w.game.join("reshade-shaders/Mine.fx");
        write(&mine, b"mine");
        // A file where the folder they wait in would be.
        write(&w.game.join(KEPT_DIR).join(ADDED), b"");
        w.pin("0.0.9.1", &[]);
        match w.ensure(&[]) {
            Ensured::Skipped(why) => assert!(why.contains("reshade-shaders"), "{why}"),
            other => panic!("{other:?}"),
        }
        assert_eq!(read(&mine), b"mine");
    }

    #[test]
    fn files_beside_a_package_that_is_gone_are_only_put_aside() {
        let w = World::new();
        w.pin("0.0.9", &[("reshade/reshade-shaders/gone.fx", "old")]);
        w.enable(Route::ReshadeFeeder);
        let shaders = w.game.join("reshade-shaders");
        write(&shaders.join("Mine.fx"), b"mine");
        write(&shaders.join("x.fx"), b"mine");
        std::fs::remove_dir_all(w.package_dir()).unwrap();
        w.pin("0.0.9.1", &[("reshade/reshade-shaders/x.fx", "new")]);
        w.update();
        // Which of them are the old package's, nobody can tell.
        assert_eq!(listing(&shaders), vec!["x.fx"]);
        assert_eq!(
            kept_in(&w, "added.old/reshade-shaders"),
            vec!["Mine.fx", "gone.fx", "x.fx"]
        );
        assert_eq!(
            read(&w.game.join(KEPT_DIR).join("added.old/reshade-shaders/x.fx")),
            b"mine"
        );
        assert!(w.log().contains("put back the ones you added or changed"));
        assert!(matches!(w.ensure(&[]), Ensured::Present(_)));
    }

    #[test]
    fn another_route_starts_with_the_packages_settings() {
        let w = World::new();
        w.enable(Route::ReshadeFeeder);
        let ini = w.game.join("ReShade.ini");
        write(&ini, b"mine=1\n");
        // A failed update, so that the settings wait.
        w.pin("0.0.9.1", &[("fail-with", "1")]);
        assert!(matches!(w.ensure(&[]), Ensured::Skipped(_)));
        w.pin("0.0.9.1", &[]);
        disable(&w.ctx, "local-game", &w.game, "Game.exe").unwrap();
        w.enable(Route::ReshadeFeederVulkan);
        assert_eq!(read(&ini), b"package ini");
        assert!(!w.log().contains("ferestre:"));
    }

    #[test]
    fn settings_from_a_package_that_is_gone_are_only_put_aside() {
        let w = World::new();
        w.enable(Route::ReshadeFeeder);
        write(&w.game.join("ReShade.ini"), b"mine=1\n");
        std::fs::remove_dir_all(w.package_dir()).unwrap();
        w.pin("0.0.9.1", &[]);
        w.update();
        assert_eq!(read(&w.game.join("ReShade.ini")), b"package ini");
        let old = w.game.join(KEPT_DIR).join("ReShade.ini.old");
        assert_eq!(read(&old), b"mine=1\n");
        let log = w.log();
        assert!(
            log.contains("the package that installed it is gone"),
            "{log}"
        );
        assert!(matches!(w.ensure(&[]), Ensured::Present(_)));
    }

    #[test]
    fn a_present_install_is_left_alone() {
        let w = World::new();
        w.enable(Route::ReshadeFeeder);
        let lines = w.log_lines();
        assert!(lines > 0);
        assert!(matches!(w.ensure(&[]), Ensured::Present(_)));
        assert!(matches!(w.ensure(&[]), Ensured::Present(_)));
        assert_eq!(w.log_lines(), lines, "install.sh did not run again");
    }

    #[test]
    fn nothing_enabled_is_not_enabled() {
        let w = World::new();
        assert!(matches!(w.ensure(&[]), Ensured::NotEnabled));
        assert_eq!(preview(&w.ctx, "local-game", &w.game, "Game.exe"), None);
    }

    #[test]
    fn a_launch_never_installs_past_a_new_kernel_anti_cheat() {
        let w = World::new();
        w.enable(Route::ReshadeFeeder);
        run_remove(&w.package_dir(), &w.game, &w.tmp.path().join("log")).unwrap();
        std::fs::remove_dir_all(w.game.join(BACKUP_DIR)).unwrap();
        let lines = w.log_lines();
        assert!(matches!(
            w.ensure(&[det("Ricochet", true, false)]),
            Ensured::Skipped(_)
        ));
        assert!(!w.game.join(INSTALL_MANIFEST).exists());
        assert_eq!(w.log_lines(), lines);
    }

    #[test]
    fn a_new_anti_cheat_takes_an_intact_install_out() {
        for found in [det("Ricochet", true, false), det("BattlEye", true, true)] {
            let w = World::new();
            write(&w.game.join("dxgi.dll"), THEIRS);
            w.enable(Route::ReshadeFeeder);
            assert!(preview(&w.ctx, "local-game", &w.game, "Game.exe").is_some());
            match w.ensure(std::slice::from_ref(&found)) {
                Ensured::TakenOut(reason) => assert!(reason.contains(found.name), "{reason}"),
                other => panic!("{other:?}"),
            }
            assert!(!w.game.join(INSTALL_MANIFEST).exists());
            assert_eq!(read(&w.game.join("dxgi.dll")), THEIRS);
            assert_eq!(w.entry(), None);
        }
    }

    #[test]
    fn an_anti_cheat_that_cannot_be_taken_out_blocks_the_launch() {
        let w = World::new();
        w.enable(Route::ReshadeFeeder);
        std::fs::remove_dir_all(w.package_dir()).unwrap();
        match w.ensure(&[det("Ricochet", true, false)]) {
            Ensured::Blocked(reason) => assert!(reason.contains("Ricochet"), "{reason}"),
            other => panic!("{other:?}"),
        }
        assert!(w.entry().is_some());
    }

    #[test]
    fn intel_nvidia_and_older_radeons_are_refused_without_changes() {
        for (vendor, device, named) in [
            ("0x10de", "0x2684", "an NVIDIA GPU"),
            ("0x8086", "0xa7a0", "an Intel GPU"),
            ("0x1002", "0x744c", "older than RX 9000"),
        ] {
            let w = World::new();
            gpu_card(&w.ctx.drm, vendor, device);
            write(&w.game.join("dxgi.dll"), THEIRS);
            let before = listing(&w.game);
            let err = enable_with(&w.ctx, &w.req(Some(Route::ReshadeFeeder), true), &[])
                .unwrap_err()
                .to_string();
            assert!(
                err.contains("RX 9000 (RDNA4)") && err.contains(named),
                "{err}"
            );
            assert_eq!(listing(&w.game), before);
            assert_eq!(read(&w.game.join("dxgi.dll")), THEIRS);
            assert_eq!(w.entry(), None);
            assert_eq!(w.log_lines(), 0, "install.sh never ran");
        }
    }

    #[test]
    fn a_launch_without_the_rdna4_card_pauses_and_comes_back() {
        let w = World::new();
        write(&w.game.join("dxgi.dll"), THEIRS);
        w.enable(Route::ReshadeFeeder);
        gpu_card(&w.ctx.drm, "0x10de", "0x2684");
        assert_eq!(preview(&w.ctx, "local-game", &w.game, "Game.exe"), None);
        match w.ensure(&[]) {
            Ensured::Paused(reason) => assert!(reason.contains("NVIDIA"), "{reason}"),
            other => panic!("{other:?}"),
        }
        assert_eq!(read(&w.game.join("dxgi.dll")), THEIRS);
        assert!(!w.game.join(INSTALL_MANIFEST).exists());
        assert!(!w.game.join(BACKUP_DIR).exists());
        assert!(
            w.entry().unwrap().enabled,
            "kept for the next supported launch"
        );
        // Paused again: nothing of the mod left to take out.
        assert!(matches!(w.ensure(&[]), Ensured::Paused(_)));

        rdna4_card(&w.ctx.drm);
        assert!(matches!(w.ensure(&[]), Ensured::Reinstalled(_)));
        assert_eq!(read(&w.game.join("dxgi.dll")), b"reshade dxgi");
        assert!(preview(&w.ctx, "local-game", &w.game, "Game.exe").is_some());
        disable(&w.ctx, "local-game", &w.game, "Game.exe").unwrap();
        assert_eq!(read(&w.game.join("dxgi.dll")), THEIRS);
    }

    #[test]
    fn a_mod_that_cannot_be_paused_on_another_gpu_blocks_the_launch() {
        let w = World::new();
        w.enable(Route::ReshadeFeeder);
        std::fs::remove_dir_all(w.package_dir()).unwrap();
        gpu_card(&w.ctx.drm, "0x8086", "0xa7a0");
        match w.ensure(&[]) {
            Ensured::Blocked(reason) => assert!(reason.contains("Intel"), "{reason}"),
            other => panic!("{other:?}"),
        }
        assert!(w.game.join(INSTALL_MANIFEST).exists());
        assert!(w.entry().unwrap().enabled);
    }

    /// What a person can make their own in an install: the settings of the mod
    /// and of what loads it, and files in the mod's folders.
    const MINE: [(Route, [(&str, &str); 4]); 2] = [
        (
            Route::ReshadeFeeder,
            [
                (INI, "mine=1\n"),
                ("ReShade.ini", "mine=2\n"),
                ("reshade-shaders/Shaders/Mine.fx", "mine"),
                ("dlssnr-amd/lang/Deutsch.txt", "mine"),
            ],
        ),
        (
            Route::Optiscaler,
            [
                (INI, "mine=1\n"),
                (OPTISCALER_INI, "[Menu]\nScale=2\n"),
                ("OptiScaler/custom/mine.dll", "mine"),
                ("dlssnr-amd/lang/Deutsch.txt", "mine"),
            ],
        ),
    ];

    /// A game with a `dxgi.dll` from before, the mod, and what is [`MINE`].
    fn personal(route: Route, mine: &[(&str, &str)]) -> World {
        let w = World::new();
        w.pin("0.0.9", &[(OPTI_INI, "[Menu]\nScale=auto\n")]);
        write(&w.game.join("dxgi.dll"), THEIRS);
        w.enable(route);
        for (name, text) in mine {
            write(&w.game.join(name), text.as_bytes());
        }
        w
    }

    fn assert_mine(dir: &Path, mine: &[(&str, &str)]) {
        for (name, text) in mine {
            assert_eq!(String::from_utf8_lossy(&read(&dir.join(name))), *text);
        }
    }

    #[test]
    fn a_pause_costs_nothing_a_person_changed_or_added() {
        for (route, mine) in MINE {
            let w = personal(route, &mine);
            gpu_card(&w.ctx.drm, "0x10de", "0x2684");
            for _ in 0..2 {
                assert!(matches!(w.ensure(&[]), Ensured::Paused(_)));
                assert_eq!(read(&w.game.join("dxgi.dll")), THEIRS);
                assert!(!w.game.join(INSTALL_MANIFEST).exists());
                for (name, _) in mine {
                    assert!(!w.game.join(name).exists(), "{name}");
                }
            }
            rdna4_card(&w.ctx.drm);
            w.update();
            assert_mine(&w.game, &mine);
            assert!(matches!(w.ensure(&[]), Ensured::Present(_)));
            disable(&w.ctx, "local-game", &w.game, "Game.exe").unwrap();
            assert_eq!(listing(&w.game), vec!["Game.exe", "dxgi.dll"]);
            assert_eq!(read(&w.game.join("dxgi.dll")), THEIRS);
        }
    }

    #[test]
    fn another_dll_name_costs_nothing_a_person_changed_or_added() {
        let (route, mine) = MINE[1];
        let w = personal(route, &mine);
        for name in ["winmm", "dxgi"] {
            state::set_proxy(&w.ctx.config_dir, "local-game", Some(name)).unwrap();
            w.update();
            assert_mine(&w.game, &mine);
            assert!(w.game.join(format!("{name}.dll")).is_file());
            assert!(!w.game.join(KEPT_DIR).exists());
            assert_eq!(read(&w.game.join(BACKUP_DIR).join("dxgi.dll")), THEIRS);
            assert!(matches!(w.ensure(&[]), Ensured::Present(_)));
        }
    }

    #[test]
    fn a_moved_executable_costs_nothing_a_person_changed_or_added() {
        for (route, mine) in MINE {
            let w = personal(route, &mine);
            let bin = w.game.join("Bin");
            write(&bin.join("Game.exe"), &read(&w.game.join("Game.exe")));
            let moved = || ensure_with(&w.ctx, "local-game", &w.game, "Bin/Game.exe", &[]);
            assert!(matches!(moved(), Ensured::Reinstalled(_)));
            assert_mine(&bin, &mine);
            assert_eq!(listing(&w.game), vec!["Bin", "Game.exe", "dxgi.dll"]);
            assert_eq!(read(&w.game.join("dxgi.dll")), THEIRS);
            assert!(matches!(moved(), Ensured::Present(_)));
        }
    }

    /// [`MINE`] where it waits in `kept`.
    fn assert_kept(kept: &Path, mine: &[(&str, &str)]) {
        for (name, text) in mine {
            let path = match name.contains('/') {
                true => kept.join(ADDED).join(name),
                false => kept.join(format!("{name}.user")),
            };
            assert_eq!(String::from_utf8_lossy(&read(&path)), *text);
        }
    }

    #[test]
    fn a_new_anti_cheat_costs_nothing_a_person_changed_or_added() {
        let eac = det("Easy Anti-Cheat", true, true);
        let battleye = det("BattlEye", true, true);
        for (route, mine) in MINE {
            for paused in [false, true] {
                let w = personal(route, &mine);
                if paused {
                    gpu_card(&w.ctx.drm, "0x10de", "0x2684");
                    assert!(matches!(w.ensure(&[]), Ensured::Paused(_)));
                    rdna4_card(&w.ctx.drm);
                }
                let out = |found: &[Detection], place: &str| {
                    let place = w.ctx.root.join("kept").join(place);
                    match w.ensure(found) {
                        Ensured::TakenOut(why) => {
                            assert!(why.ends_with(&format!(" {}", place.display())), "{why}")
                        }
                        other => panic!("{other:?}"),
                    }
                    assert_eq!(listing(&w.game), vec!["Game.exe", "dxgi.dll"]);
                    assert_eq!(read(&w.game.join("dxgi.dll")), THEIRS);
                    assert_eq!(w.entry(), None);
                    place
                };
                let first = out(std::slice::from_ref(&eac), "LOCAL-GAME");
                assert_kept(&first, &mine);
                // On again, by hand: the package's settings, and another place
                // for what is changed from now on.
                enable_with(
                    &w.ctx,
                    &w.req(Some(route), true),
                    std::slice::from_ref(&eac),
                )
                .unwrap();
                assert_eq!(read(&w.game.join(INI)), b"default\n");
                write(&w.game.join(INI), b"again");
                let second = out(&[eac.clone(), battleye.clone()], "LOCAL-GAME.1");
                assert_eq!(read(&second.join("dlssnr-amd.ini.user")), b"again");
                assert_kept(&first, &mine);
                assert_eq!(kept(&w.ctx, "local-game", None), vec![first, second]);
                assert_eq!(kept(&w.ctx, "local", None), Vec::<PathBuf>::new());
            }
        }
    }

    #[test]
    fn kept_files_that_cannot_leave_the_game_do_not_stop_it() {
        let (route, mine) = MINE[0];
        let found = [det("BattlEye", true, true)];
        let w = personal(route, &mine);
        let place = w.ctx.root.join("kept");
        write(&place, b"");
        for _ in 0..2 {
            match w.ensure(&found) {
                Ensured::Skipped(why) => assert!(why.contains("tries again"), "{why}"),
                other => panic!("{other:?}"),
            }
            assert_eq!(listing(&w.game), vec![KEPT_DIR, "Game.exe", "dxgi.dll"]);
            assert_kept(&w.game.join(KEPT_DIR), &mine);
        }
        std::fs::remove_file(&place).unwrap();
        assert!(matches!(w.ensure(&found), Ensured::TakenOut(_)));
        assert_kept(&place.join("LOCAL-GAME"), &mine);
        assert_eq!(listing(&w.game), vec!["Game.exe", "dxgi.dll"]);
    }

    #[test]
    fn kept_files_go_to_another_drive_whole_or_not_at_all() {
        use std::os::unix::fs::PermissionsExt;
        let (route, mine) = MINE[0];
        let found = [det("BattlEye", true, true)];
        let Ok(drive) = tempfile::tempdir_in("/dev/shm") else {
            return;
        };
        let mut w = personal(route, &mine);
        copy_tree(&w.ctx.root, &drive.path().join("dlssnr")).unwrap();
        w.ctx.root = drive.path().join("dlssnr");
        let shader = w.game.join("reshade-shaders/Shaders/Mine.fx");
        let mode = |path: &Path, mode| {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap()
        };
        mode(&shader, 0o000);
        // Root reads it all the same.
        if std::fs::read(&shader).is_err() {
            assert!(matches!(w.ensure(&found), Ensured::Skipped(_)));
            assert_eq!(listing(&w.ctx.root.join("kept")), Vec::<String>::new());
            mode(
                &w.game
                    .join(KEPT_DIR)
                    .join("added/reshade-shaders/Shaders/Mine.fx"),
                0o600,
            );
        }
        assert!(matches!(w.ensure(&found), Ensured::TakenOut(_)));
        assert_eq!(listing(&w.game), vec!["Game.exe", "dxgi.dll"]);
        mode(
            &w.ctx
                .root
                .join("kept/LOCAL-GAME/added/reshade-shaders/Shaders/Mine.fx"),
            0o600,
        );
        assert_kept(&w.ctx.root.join("kept/LOCAL-GAME"), &mine);
    }

    #[test]
    fn a_paused_game_refuses_another_route_and_takes_another_folder() {
        let (route, mine) = MINE[0];
        let w = personal(route, &mine);
        gpu_card(&w.ctx.drm, "0x10de", "0x2684");
        assert!(matches!(w.ensure(&[]), Ensured::Paused(_)));
        rdna4_card(&w.ctx.drm);
        let error = enable_with(&w.ctx, &w.req(Some(Route::Optiscaler), false), &[])
            .unwrap_err()
            .to_string();
        assert!(error.contains("deletes what you changed"), "{error}");
        assert_kept(&w.game.join(KEPT_DIR), &mine);

        let bin = w.game.join("Bin");
        write(&bin.join("Game.exe"), &read(&w.game.join("Game.exe")));
        let req = EnableRequest {
            executable: "Bin/Game.exe",
            ..w.req(Some(route), false)
        };
        // After a failure too, the entry says where everything is.
        w.pin("0.0.9.1", &[("fail-with", "1")]);
        enable_with(&w.ctx, &req, &[]).unwrap_err();
        assert_eq!(listing(&bin), vec![KEPT_DIR, "Game.exe"]);
        assert_kept(&bin.join(KEPT_DIR), &mine);
        assert_eq!(w.entry().unwrap().install_dir, bin);
        w.pin("0.0.9.1", &[]);
        enable_with(&w.ctx, &req, &[]).unwrap();
        assert_mine(&bin, &mine);
        assert_eq!(listing(&w.game), vec!["Bin", "Game.exe", "dxgi.dll"]);
        disable(&w.ctx, "local-game", &w.game, "Bin/Game.exe").unwrap();
        assert_eq!(listing(&bin), vec!["Game.exe"]);
    }

    #[test]
    fn an_install_that_fails_leaves_the_games_own_files() {
        let (route, mine) = MINE[0];
        let w = personal(route, &mine);
        w.pin("0.0.9.1", &[("fail-with", "1")]);
        for by_hand in [false, false, true] {
            if by_hand {
                enable_with(&w.ctx, &w.req(Some(route), false), &[]).unwrap_err();
            } else {
                assert!(matches!(w.ensure(&[]), Ensured::Skipped(_)));
            }
            assert_eq!(listing(&w.game), vec![KEPT_DIR, "Game.exe", "dxgi.dll"]);
            assert_eq!(read(&w.game.join("dxgi.dll")), THEIRS);
            assert_kept(&w.game.join(KEPT_DIR), &mine);
        }
        // One that fails after they went back in, too.
        w.pin("0.0.9.1", &[]);
        let settings = w.ctx.config_dir.join("settings.toml");
        write(&settings, b"[dlssnr");
        enable_with(&w.ctx, &w.req(Some(route), false), &[]).unwrap_err();
        assert_eq!(listing(&w.game), vec![KEPT_DIR, "Game.exe", "dxgi.dll"]);
        assert_eq!(read(&waiting(&w.game, INI)), b"mine=1\n");
        std::fs::remove_file(&settings).unwrap();
        w.update();
        assert_mine(&w.game, &mine);
    }

    #[test]
    fn a_copy_of_the_game_keeps_its_own_changes() {
        let (route, mine) = MINE[0];
        let w = personal(route, &mine);
        let copy = w.tmp.path().join("games/Copy");
        copy_tree(&w.game, &copy).unwrap();
        write(&copy.join(INI), b"the copy's");
        let ensure =
            |found: &[Detection]| ensure_with(&w.ctx, "local-game", &copy, "Game.exe", found);
        assert!(matches!(ensure(&[]), Ensured::Reinstalled(_)));
        assert!(matches!(ensure(&[]), Ensured::Present(_)));
        assert_eq!(read(&copy.join(INI)), b"the copy's");
        assert_kept(&w.game.join(KEPT_DIR), &mine);
        let stays = w.game.join(KEPT_DIR).display().to_string();
        assert!(w.log().contains(&stays), "{}", w.log());
    }

    #[test]
    fn a_game_that_was_moved_with_the_mod_is_rid_of_it() {
        let (route, mine) = MINE[0];
        for by_hand in [false, true] {
            let w = personal(route, &mine);
            let moved = w.tmp.path().join("games/Moved");
            std::fs::rename(&w.game, &moved).unwrap();
            if by_hand {
                disable(&w.ctx, "local-game", &moved, "Game.exe").unwrap();
            } else {
                let found = [det("BattlEye", true, true)];
                let taken = ensure_with(&w.ctx, "local-game", &moved, "Game.exe", &found);
                assert!(matches!(taken, Ensured::TakenOut(_)), "{taken:?}");
                assert_kept(&w.ctx.root.join("kept/LOCAL-GAME"), &mine);
            }
            assert_eq!(listing(&moved), vec!["Game.exe", "dxgi.dll"]);
            assert_eq!(read(&moved.join("dxgi.dll")), THEIRS);
            assert_eq!(w.entry(), None);
        }
    }

    #[test]
    fn without_its_recipe_only_the_games_own_folder_is_touched() {
        let w = World::new();
        w.enable(Route::ReshadeFeeder);
        // As the command does it, with the entry's folder and no executable.
        let above = w.game.parent().unwrap().join(KEPT_DIR).join("other");
        write(&above, b"another game's");
        disable(&w.ctx, "local-game", &w.game, "").unwrap();
        assert_eq!(listing(&w.game), vec!["Game.exe"]);
        assert_eq!(read(&above), b"another game's");
    }

    #[test]
    fn a_mod_file_the_person_replaced_is_kept() {
        for (route, pause) in [
            (Route::ReshadeFeeder, false),
            (Route::ReshadeFeeder, true),
            (Route::Optiscaler, false),
            (Route::Optiscaler, true),
        ] {
            let w = personal(route, &[]);
            write(&w.game.join("dxgi.dll"), b"newer build");
            if pause {
                gpu_card(&w.ctx.drm, "0x10de", "0x2684");
                assert!(matches!(w.ensure(&[]), Ensured::Paused(_)));
                assert_eq!(read(&w.game.join("dxgi.dll")), THEIRS);
                rdna4_card(&w.ctx.drm);
            }
            w.update();
            let old = w.game.join(KEPT_DIR).join("added.old/dxgi.dll");
            assert_eq!(read(&old), b"newer build");
            assert!(w.log().contains(&old.display().to_string()));
            assert_eq!(read(&w.game.join(BACKUP_DIR).join("dxgi.dll")), THEIRS);
            assert!(matches!(w.ensure(&[]), Ensured::Present(_)));
        }
    }

    #[test]
    fn without_the_install_list_everything_is_still_kept() {
        for (route, mine) in MINE {
            for pause in [false, true] {
                let w = personal(route, &mine);
                std::fs::remove_file(w.game.join(INSTALL_MANIFEST)).unwrap();
                write(&w.game.join("dxgi.dll"), b"newer build");
                if pause {
                    gpu_card(&w.ctx.drm, "0x10de", "0x2684");
                    assert!(matches!(w.ensure(&[]), Ensured::Paused(_)));
                    assert_eq!(listing(&w.game), vec![KEPT_DIR, "Game.exe", "dxgi.dll"]);
                    rdna4_card(&w.ctx.drm);
                }
                w.update();
                assert_mine(&w.game, &mine);
                let old = w.game.join(KEPT_DIR).join("added.old/dxgi.dll");
                assert_eq!(read(&old), b"newer build");
                disable(&w.ctx, "local-game", &w.game, "Game.exe").unwrap();
                assert_eq!(listing(&w.game), vec!["Game.exe", "dxgi.dll"]);
                assert_eq!(read(&w.game.join("dxgi.dll")), THEIRS);
            }
        }
    }

    #[test]
    fn a_take_out_that_was_cut_off_goes_on() {
        let (route, mine) = MINE[0];
        for card in [false, true] {
            // Cut off after the first file went back, or at the very end.
            for end in [false, true] {
                let w = World::new();
                write(&w.game.join("dxgi.dll"), THEIRS);
                write(&w.game.join("reshade-shaders/Before.fx"), b"before");
                w.enable(route);
                for (name, text) in mine {
                    write(&w.game.join(name), text.as_bytes());
                }
                let backup = w.game.join(BACKUP_DIR);
                let manifest = read(&backup.join(BACKUP_MANIFEST));
                gpu_card(&w.ctx.drm, "0x10de", "0x2684");
                assert!(matches!(w.ensure(&[]), Ensured::Paused(_)));
                if end {
                    write(&backup.join(".manifest.json.1-0.tmp"), b"{");
                } else {
                    write(&backup.join(BACKUP_MANIFEST), &manifest);
                }
                if card {
                    rdna4_card(&w.ctx.drm);
                    w.update();
                    assert_mine(&w.game, &mine);
                    assert_eq!(read(&backup.join("dxgi.dll")), THEIRS);
                } else {
                    assert!(matches!(w.ensure(&[]), Ensured::Paused(_)));
                    assert_kept(&w.game.join(KEPT_DIR), &mine);
                    assert_eq!(read(&w.game.join("dxgi.dll")), THEIRS);
                }
                disable(&w.ctx, "local-game", &w.game, "Game.exe").unwrap();
                assert_eq!(read(&w.game.join("dxgi.dll")), THEIRS);
                assert_eq!(listing(&w.game.join("reshade-shaders")), vec!["Before.fx"]);
            }
        }
    }

    #[test]
    fn what_an_install_that_was_cut_off_left_is_the_mods() {
        for (route, _) in MINE {
            let w = World::new();
            w.enable(route);
            // Killed while it copied the first file, which it lists after that.
            std::fs::remove_file(w.game.join(INSTALL_MANIFEST)).unwrap();
            let whole = read(&w.game.join("dxgi.dll"));
            write(&w.game.join("dxgi.dll"), &whole[..whole.len() / 2]);
            w.update();
            assert_eq!(read(&w.game.join("dxgi.dll")), whole);
            disable(&w.ctx, "local-game", &w.game, "Game.exe").unwrap();
            assert_eq!(listing(&w.game), vec!["Game.exe"]);
        }
    }

    #[test]
    fn a_linked_shader_folder_keeps_its_files() {
        let (route, mine) = MINE[0];
        for (case, listed) in [(0, true), (1, true), (2, true), (1, false)] {
            let w = personal(route, &mine[..1]);
            let collection = w.tmp.path().join("collection");
            write(&collection.join("x.fx"), b"theirs");
            let shaders = w.game.join("reshade-shaders");
            std::fs::remove_dir_all(&shaders).unwrap();
            std::os::unix::fs::symlink(&collection, &shaders).unwrap();
            if !listed {
                std::fs::remove_file(w.game.join(INSTALL_MANIFEST)).unwrap();
            }
            match case {
                0 => disable(&w.ctx, "local-game", &w.game, "Game.exe").unwrap(),
                1 => {
                    w.pin("0.0.9.1", &[]);
                    w.update();
                    assert_eq!(listing(&shaders), vec!["x.fx"]);
                    let old = w.game.join(KEPT_DIR).join("added.old/reshade-shaders");
                    assert_eq!(std::fs::read_link(old).unwrap(), collection);
                }
                _ => {
                    gpu_card(&w.ctx.drm, "0x10de", "0x2684");
                    assert!(matches!(w.ensure(&[]), Ensured::Paused(_)));
                }
            }
            assert_eq!(read(&collection.join("x.fx")), b"theirs");
        }
    }

    #[test]
    fn a_linked_ini_is_read_through_its_link() {
        let w = World::new();
        w.enable(Route::ReshadeFeeder);
        let ini = w.game.join("ReShade.ini");
        write(&w.game.join("../shared.ini"), b"mine=1\n");
        std::fs::remove_file(&ini).unwrap();
        std::os::unix::fs::symlink("../shared.ini", &ini).unwrap();
        w.pin("0.0.9.1", &[]);
        w.update();
        assert_eq!(read(&ini), b"mine=1\n");
        assert_eq!(read(&w.game.join("../shared.ini")), b"mine=1\n");
    }

    #[test]
    fn a_newer_ini_than_the_one_that_waits_is_kept_too() {
        let w = World::new();
        w.enable(Route::ReshadeFeeder);
        write(&waiting(&w.game, "ReShade.ini"), b"a=older\n");
        write(&w.game.join("ReShade.ini"), b"a=newer\n");
        w.update();
        assert_eq!(read(&w.game.join("ReShade.ini")), b"a=older\n");
        let old = w.game.join(KEPT_DIR).join("ReShade.ini.old");
        assert_eq!(read(&old), b"a=newer\n");
    }

    #[test]
    fn what_an_earlier_ferestre_kept_in_the_backup_outlasts_a_pause() {
        let w = World::new();
        w.enable(Route::ReshadeFeeder);
        let old = Path::new("added.old/reshade-shaders/Mine.fx");
        write(&w.game.join(BACKUP_DIR).join(old), b"mine");
        gpu_card(&w.ctx.drm, "0x10de", "0x2684");
        assert!(matches!(w.ensure(&[]), Ensured::Paused(_)));
        assert!(!w.game.join(BACKUP_DIR).exists());
        rdna4_card(&w.ctx.drm);
        w.update();
        assert_eq!(read(&w.game.join(KEPT_DIR).join(old)), b"mine");
        disable(&w.ctx, "local-game", &w.game, "Game.exe").unwrap();
        assert_eq!(listing(&w.game), vec!["Game.exe"]);
    }

    #[test]
    fn a_dxgi_dll_beside_optiscaler_under_another_name_is_kept() {
        for pause in [false, true] {
            let w = World::new();
            state::set_proxy(&w.ctx.config_dir, "local-game", Some("winmm")).unwrap();
            w.enable(Route::Optiscaler);
            write(&w.game.join("dxgi.dll"), b"another mod's");
            assert!(matches!(w.ensure(&[]), Ensured::Present(_)));
            if pause {
                gpu_card(&w.ctx.drm, "0x10de", "0x2684");
                assert!(matches!(w.ensure(&[]), Ensured::Paused(_)));
                rdna4_card(&w.ctx.drm);
            }
            w.pin("0.0.9.1", &[]);
            w.update();
            let old = w.game.join(KEPT_DIR).join("added.old/dxgi.dll");
            assert_eq!(read(&old), b"another mod's");
            assert!(w.log().contains(&old.display().to_string()));
            assert!(matches!(w.ensure(&[]), Ensured::Present(_)));
        }
        // Cut off before OptiScaler got its name, half of it written.
        let w = World::new();
        state::set_proxy(&w.ctx.config_dir, "local-game", Some("winmm")).unwrap();
        w.enable(Route::Optiscaler);
        std::fs::remove_file(w.game.join(INSTALL_MANIFEST)).unwrap();
        std::fs::remove_file(w.game.join("winmm.dll")).unwrap();
        write(&w.game.join("dxgi.dll"), b"op");
        w.update();
        assert!(!w.game.join(KEPT_DIR).exists());
    }

    #[test]
    fn a_backup_cut_off_after_a_take_out_that_was_costs_the_game_nothing() {
        let w = World::new();
        let shaders = w.game.join("reshade-shaders");
        write(&shaders.join("One.fx"), b"game one");
        write(&shaders.join("Two.fx"), b"game two");
        w.enable(Route::ReshadeFeeder);
        let saved = read(&w.game.join(BACKUP_DIR).join(BACKUP_MANIFEST));
        gpu_card(&w.ctx.drm, "0x10de", "0x2684");
        assert!(matches!(w.ensure(&[]), Ensured::Paused(_)));
        // Cut off before the manifest went, and then the backup of the next
        // launch cannot read the second file.
        write(&w.game.join(BACKUP_DIR).join(BACKUP_MANIFEST), &saved);
        let two = shaders.join("Two.fx");
        std::fs::remove_file(&two).unwrap();
        let socket = std::os::unix::net::UnixListener::bind(&two).unwrap();
        let files = package::route_files(&w.package_dir(), Route::ReshadeFeeder).unwrap();
        backup(&w.game, &files, "0.0.9", Route::ReshadeFeeder).unwrap_err();
        drop(socket);
        std::fs::remove_file(&two).unwrap();
        write(&two, b"game two");

        disable(&w.ctx, "local-game", &w.game, "Game.exe").unwrap();
        assert_eq!(listing(&w.game), vec!["Game.exe", "reshade-shaders"]);
        assert_eq!(read(&shaders.join("One.fx")), b"game one");
        assert_eq!(read(&two), b"game two");
    }

    #[test]
    fn a_backup_of_another_route_than_the_entrys_comes_out() {
        for by_hand in [false, true] {
            let w = World::new();
            w.enable(Route::Optiscaler);
            gpu_card(&w.ctx.drm, "0x10de", "0x2684");
            assert!(matches!(w.ensure(&[]), Ensured::Paused(_)));
            // What is left of an Enable with another route that was cut off.
            let files = package::route_files(&w.package_dir(), Route::ReshadeFeeder).unwrap();
            backup(&w.game, &files, "0.0.9", Route::ReshadeFeeder).unwrap();
            if by_hand {
                disable(&w.ctx, "local-game", &w.game, "Game.exe").unwrap();
            } else {
                let taken = w.ensure(&[det("BattlEye", true, true)]);
                assert!(matches!(taken, Ensured::TakenOut(_)), "{taken:?}");
            }
            assert_eq!(listing(&w.game), vec!["Game.exe"]);
            assert_eq!(w.entry(), None);
        }
    }

    #[test]
    fn a_moved_game_takes_the_mod_and_what_waits_along() {
        let (route, mine) = MINE[0];
        for (paused, case) in [false, true]
            .into_iter()
            .flat_map(|p| (0..4).map(move |c| (p, c)))
        {
            let mut w = personal(route, &mine);
            if paused {
                gpu_card(&w.ctx.drm, "0x10de", "0x2684");
                assert!(matches!(w.ensure(&[]), Ensured::Paused(_)));
                rdna4_card(&w.ctx.drm);
            }
            let moved = w.tmp.path().join("games/Moved");
            std::fs::rename(&w.game, &moved).unwrap();
            w.game = moved;
            // An update put the executable in another folder as well.
            let bin = w.game.join("Bin");
            write(&bin.join("Game.exe"), &read(&w.game.join("Game.exe")));
            let ensure = |found: &[Detection]| {
                ensure_with(&w.ctx, "local-game", &w.game, "Bin/Game.exe", found)
            };
            match case {
                0 => {
                    let taken = ensure(&[det("BattlEye", true, true)]);
                    assert!(matches!(taken, Ensured::TakenOut(_)), "{taken:?}");
                    assert_kept(&w.ctx.root.join("kept/LOCAL-GAME"), &mine);
                }
                1 => disable(&w.ctx, "local-game", &w.game, "Bin/Game.exe").unwrap(),
                2 => {
                    assert!(matches!(ensure(&[]), Ensured::Reinstalled(_)));
                    assert_mine(&bin, &mine);
                }
                _ => {
                    let req = EnableRequest {
                        executable: "Bin/Game.exe",
                        ..w.req(Some(Route::Optiscaler), false)
                    };
                    enable_with(&w.ctx, &req, &[]).unwrap_err();
                    let dir = w.entry().unwrap().install_dir;
                    assert_eq!(dir.display().to_string(), w.game.display().to_string());
                    continue;
                }
            }
            assert_eq!(listing(&w.game), vec!["Bin", "Game.exe", "dxgi.dll"]);
            assert_eq!(read(&w.game.join("dxgi.dll")), THEIRS);
            if case < 2 {
                assert_eq!(listing(&bin), vec!["Game.exe"]);
                assert_eq!(w.entry(), None);
            }
        }
    }

    #[test]
    fn a_first_enable_that_fails_after_one_that_was_cut_off_is_undone() {
        let (route, mine) = MINE[0];
        // While install.sh runs, or once the person's settings are back.
        for late in [false, true] {
            let w = personal(route, &mine);
            // Cut off before it was recorded.
            state::forget(&w.ctx.config_dir, "local-game").unwrap();
            if late {
                write(&w.ctx.config_dir.join("settings.toml"), b"[dlssnr");
            } else {
                w.pin("0.0.9.1", &[("fail-with", "1")]);
            }
            let error = enable_with(&w.ctx, &w.req(Some(route), false), &[]).unwrap_err();
            assert!(!format!("{error:#}").contains("next launch"), "{error:#}");
            assert_eq!(listing(&w.game), vec![KEPT_DIR, "Game.exe", "dxgi.dll"]);
            assert_eq!(read(&w.game.join("dxgi.dll")), THEIRS);
            assert_kept(&w.game.join(KEPT_DIR), &mine);
            assert_eq!(w.entry(), None);
        }
    }

    #[test]
    fn a_second_ini_that_is_put_aside_leaves_the_first() {
        let w = World::new();
        w.enable(Route::ReshadeFeeder);
        let old = w.game.join(KEPT_DIR).join("ReShade.ini.old");
        for text in ["1", "2"] {
            write(&w.game.join("ReShade.ini"), text.as_bytes());
            // Without the package before, an ini is only put aside.
            std::fs::remove_dir_all(w.ctx.root.join("packages")).unwrap();
            w.pin(&format!("0.0.9.{text}"), &[]);
            w.update();
        }
        assert_eq!(read(&old), b"1");
        assert_eq!(read(&old.with_extension("old.1")), b"2");
    }

    #[test]
    fn a_replaced_file_that_the_mod_no_longer_has_stays_out_of_the_way() {
        let own = "reshade/extra.dll";
        let w = World::new();
        w.pin("0.0.9", &[(own, "extra")]);
        w.enable(Route::ReshadeFeeder);
        write(&w.game.join("extra.dll"), b"mine");
        w.pin("0.0.9.1", &[]);
        w.update();
        assert!(!w.game.join("extra.dll").exists());
        let old = w.game.join(KEPT_DIR).join("added.old/extra.dll");
        assert_eq!(read(&old), b"mine");
        assert!(w.log().contains(&old.display().to_string()));
    }

    #[test]
    fn a_copy_of_the_game_comes_out_by_its_own_backup() {
        let w = World::new();
        w.enable(Route::ReshadeFeeder);
        let copy = w.tmp.path().join("games/Copy");
        copy_tree(&w.game, &copy).unwrap();
        // The game itself has a newer package, and the older one is what the
        // copy has.
        w.pin("0.0.9.1", &[]);
        w.update();
        std::fs::remove_dir_all(w.ctx.root.join("packages/0.0.9.1-x86_64")).unwrap();
        gpu_card(&w.ctx.drm, "0x10de", "0x2684");
        let entry = w.entry().unwrap();
        take_out_all(
            &w.ctx,
            "local-game",
            std::slice::from_ref(&copy),
            Some(&entry),
            true,
        )
        .unwrap();
        assert!(!holds_ours(&copy));
    }

    #[test]
    fn the_persons_overrides_win_and_are_reported() {
        assert_eq!(
            merge_dll_overrides(Some("dxgi=b;d3d11=n"), dll_overrides(Route::ReshadeFeeder)),
            ("dxgi=b;d3d11=n".to_string(), vec!["dxgi".to_string()])
        );
        assert_eq!(
            merge_dll_overrides(None, dll_overrides(Route::ReshadeFeederVulkan)),
            ("winevulkan=n,b;vulkan-1=n,b".to_string(), vec![])
        );
        assert_eq!(
            merge_dll_overrides(Some("d3d11,DXGI.dll=n"), &[("dxgi", "n,b")]).1,
            vec!["dxgi".to_string()]
        );
        assert_eq!(
            merge_dll_overrides(Some("d3d11=n"), &[("dxgi", "n,b")]).0,
            "d3d11=n;dxgi=n,b"
        );

        let entry = Entry {
            enabled: true,
            route: Route::ReshadeFeeder,
            model: Network::SmallFp8,
            package: "0.0.9".into(),
            arch: Arch::X86_64,
            install_dir: PathBuf::from("/g"),
            proxy: None,
        };
        let env = launch_env(&entry, Path::new("/g"), &|k| {
            (k == "WINEDLLOVERRIDES").then(|| "dxgi=b".to_string())
        });
        assert_eq!(
            env.set,
            vec![("WINEDLLOVERRIDES".to_string(), "dxgi=b".to_string())]
        );
        assert_eq!(
            env.notes,
            vec![
                "-- neural rendering: your WINEDLLOVERRIDES sets dxgi itself, so DLSSNR-AMD may not load"
                    .to_string()
            ]
        );
    }

    #[test]
    fn the_int4_layer_is_added_only_for_reshade_routes_starting_optimized() {
        let dir = tempfile::tempdir().unwrap();
        write(
            &dir.path()
                .join("dlssnr-amd/CC_SILVER_AARDWOLD_OPTIMIZED_INT4.bin"),
            b"int4",
        );
        let mut entry = Entry {
            enabled: true,
            route: Route::Optiscaler,
            model: Network::SilverAardwoldOptimized,
            package: "0.0.9".into(),
            arch: Arch::X86_64,
            install_dir: dir.path().to_path_buf(),
            proxy: None,
        };
        let none = |_: &str| None;
        let keys = |env: &LaunchEnv| env.set.iter().map(|(k, _)| k.clone()).collect::<Vec<_>>();
        assert_eq!(
            keys(&launch_env(&entry, dir.path(), &none)),
            vec!["WINEDLLOVERRIDES"]
        );

        entry.route = Route::ReshadeFeeder;
        let current = |k: &str| (k == "VK_ADD_LAYER_PATH").then(|| "/x".to_string());
        let env = launch_env(&entry, dir.path(), &current);
        let get = |k: &str| {
            env.set
                .iter()
                .find(|(key, _)| key == k)
                .map(|(_, v)| v.clone())
        };
        let layer = dir
            .path()
            .join("dlssnr-amd/int4/layer")
            .display()
            .to_string();
        assert_eq!(get("VK_ADD_LAYER_PATH"), Some(format!("/x:{layer}")));
        assert!(get("VK_ADD_LAYER_PATH")
            .unwrap()
            .ends_with("dlssnr-amd/int4/layer"));
        assert_eq!(
            get("VK_INSTANCE_LAYERS"),
            Some("VK_LAYER_DLSSNR_int4".into())
        );

        // Already there: not added twice.
        let again = |k: &str| match k {
            "VK_ADD_LAYER_PATH" => Some(layer.clone()),
            "VK_INSTANCE_LAYERS" => Some("A:VK_LAYER_DLSSNR_int4".to_string()),
            _ => None,
        };
        let env = launch_env(&entry, dir.path(), &again);
        let get = |k: &str| {
            env.set
                .iter()
                .find(|(key, _)| key == k)
                .map(|(_, v)| v.clone())
        };
        assert_eq!(get("VK_ADD_LAYER_PATH"), Some(layer.clone()));
        assert_eq!(
            get("VK_INSTANCE_LAYERS"),
            Some("A:VK_LAYER_DLSSNR_int4".into())
        );

        // Without the int4 file, or with another network: nothing.
        entry.model = Network::SilverAardwold;
        assert_eq!(
            keys(&launch_env(&entry, dir.path(), &none)),
            vec!["WINEDLLOVERRIDES"]
        );
        entry.model = Network::SilverAardwoldOptimized;
        std::fs::remove_file(
            dir.path()
                .join("dlssnr-amd/CC_SILVER_AARDWOLD_OPTIMIZED_INT4.bin"),
        )
        .unwrap();
        assert_eq!(
            keys(&launch_env(&entry, dir.path(), &none)),
            vec!["WINEDLLOVERRIDES"]
        );
    }

    #[test]
    fn an_enabled_game_with_the_optimized_network_installs_its_int4_file() {
        let w = World::new();
        let req = EnableRequest {
            model: Some(Network::SilverAardwoldOptimized),
            ..w.req(Some(Route::ReshadeFeeder), false)
        };
        let enabled = enable_with(&w.ctx, &req, &[]).unwrap();
        let env = launch_env(&enabled.entry, &w.game, &|_| None);
        assert!(env.set.iter().any(|(k, _)| k == "VK_INSTANCE_LAYERS"));
    }

    #[test]
    fn the_overview_reads_without_writing() {
        let w = World::new();
        let home = w.tmp.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let paths = crate::paths::Paths::resolve(&crate::paths::Env::from_map([(
            "HOME",
            home.display().to_string(),
        )]))
        .unwrap();
        let o = overview(&w.ctx, &paths, "local-game", &w.game, "Game.exe");
        assert_eq!(o.entry, None);
        assert_eq!(o.detected.route, Some(Route::ReshadeFeeder));
        assert_eq!(o.gate, Gate::Allowed);
        assert_eq!(o.installed, None);
        assert_eq!(o.models.len(), 2);
        assert!(!o.package_ready);
        assert!(!o.dll_url_configured);
        assert!(!w.ctx.root.join("packages").exists());

        w.enable(Route::ReshadeFeeder);
        let o = overview(&w.ctx, &paths, "local-game", &w.game, "Game.exe");
        assert!(o.entry.is_some());
        assert_eq!(o.installed, Some(Ok(())));
        assert!(o.package_ready);
    }
}
