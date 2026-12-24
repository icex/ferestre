//! Finding the installed patched Proton, and what it can be trusted to provide.
//!
//! Every runtime gap looks the same from outside: the title does not start.
//! Proton closing the inherited fds is exit code 1 with an empty log; a missing
//! Wine patch is "Critical Failure: GameInput Runtime could not be loaded" in a
//! log nobody thought to open. So the check happens before the launch: compare
//! what the recipe asks for against what the runtime provides, and refuse with
//! the name of the capability and the symptom its absence would have caused.
//!
//! A runtime build is expected to publish its own list -- `titles/SCHEMA.md`,
//! "a runtime build is expected to ship the list of what it provides". None
//! does yet, so there is a fallback that probes the two things visible from
//! outside a build: the `xgameruntime.dll` it installs, and the
//! `close_fds=False` change in the `proton` script. That fallback is a floor,
//! not an inventory. [`CapabilitySource`] says which kind of answer you got and
//! the explanation says so in words, because "missing" from a probe means
//! "could not be seen", not "known absent".

use crate::capability::{self, Capability, Match};
use crate::paths::Paths;
use crate::recipe::Recipe;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

/// Where a runtime build publishes what it provides, relative to the
/// compatibility tool's root.
pub const MANIFEST_PATH: &str = "files/share/ferestre/capabilities.json";

/// The plain-text form `titles/SCHEMA.md` documents and `titles/validate.py
/// --runtime` already reads: one name per line, `#` comments. Accepted as well
/// as the JSON so a runtime build only has to write one of them. This is the
/// file [`Paths::runtime_capabilities_file`] names.
pub const LIST_PATH: &str = "ferestre-capabilities.txt";

/// The GDK implementation itself.
pub const XGAMERUNTIME_DLL: &str = "files/lib/wine/x86_64-windows/xgameruntime.dll";

/// The whole of `xgameruntime.dll` comes from one patch
/// (`https://github.com/icex/xgameruntime/commit/d0450c0216f11207012d1381300d17ad2c839381`),
/// so the file carries all five of these or is not our build at all. That is
/// why the probe can turn one file into five names without guessing per
/// function. It cannot tell a stale build from a current one, which is the
/// reason a published manifest is preferred over a probe.
const XGAMERUNTIME_CAPABILITIES: [&str; 5] = [
    capability::XGAMERUNTIME_GAMESAVE,
    capability::XGAMERUNTIME_NETWORKING,
    capability::XGAMERUNTIME_PACKAGE,
    capability::XGAMERUNTIME_TASKQUEUE,
    capability::XGAMERUNTIME_USER,
];

/// Proton's `run_proc()` closes inherited fds. The decrypted main image lives
/// in one, so without this change every GDK title exits 1.
const CLOSE_FDS_MARKER: &[u8] = b"close_fds=False";

/// What that change is half of. The other half is the Wine patch that maps the
/// image from `WINE_DLL_FILE_MAP`, and nothing on disk shows whether the Wine
/// build carries it -- so the probe reports this on the evidence of the Proton
/// half alone. It is the closest honest answer a probe has.
const MEMFD_CAPABILITY: &str = capability::MEMFD_MAIN_IMAGE;

/// How we learned what a runtime provides. It qualifies every answer derived
/// from it, so it travels with the answer rather than being logged and lost.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapabilitySource {
    /// The runtime's own JSON manifest.
    Manifest,
    /// The runtime's own plain-text list.
    List,
    /// The runtime published nothing; the set was probed from files on disk.
    Probed,
}

impl CapabilitySource {
    /// Whether the runtime told us, rather than us inferring it.
    pub fn is_published(self) -> bool {
        !matches!(self, CapabilitySource::Probed)
    }
}

/// A patched Proton on this machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledRuntime {
    /// The compatibility tool's root -- the directory holding `proton`.
    pub path: PathBuf,
    /// From the `version` file, if it has one. Informational: nothing decides
    /// anything on a version, which is the point of capabilities.
    pub version: Option<String>,
    pub provides: BTreeSet<Capability>,
    pub source: CapabilitySource,
}

impl InstalledRuntime {
    /// Examine a specific directory. Fails if it is not a compatibility tool,
    /// naming it, because a wrong `XODUS_PROTON_DIR` should not read as "no
    /// runtime installed".
    pub fn at(dir: &Path) -> anyhow::Result<Self> {
        if !dir.is_dir() {
            anyhow::bail!("{}: no such runtime directory", dir.display());
        }
        if !dir.join("proton").is_file() {
            anyhow::bail!(
                "{}: not a Proton compatibility tool (no `proton` script)",
                dir.display()
            );
        }
        let (provides, source) = read_capabilities(dir)?;
        Ok(InstalledRuntime {
            path: dir.to_path_buf(),
            version: read_version(dir),
            provides,
            source,
        })
    }

    /// The runtime a launch would use when nothing more specific was chosen.
    ///
    /// A directory that came from `XODUS_PROTON_DIR` is used as given, so a
    /// wrong override is an error naming it rather than a silent fall-through
    /// to some other install the user did not choose. Otherwise it is the
    /// newest of [`all`]: the managed downloads in the state directory as well
    /// as the legacy Steam compatibility tool. An AppImage brings no runtime of
    /// its own, so looking only at the legacy places reported "no runtime" on
    /// exactly the machines `ferestre install-runtime` had set up.
    pub fn discover(paths: &Paths) -> anyhow::Result<Self> {
        if let Some(dir) = paths.runtime_override() {
            return Self::at(dir);
        }
        if let Some(runtime) = all(paths).into_iter().next() {
            return Ok(runtime);
        }
        if let Some(dir) = paths.runtime_dir() {
            // Found by probing but not usable: say what is wrong with it.
            return Self::at(dir);
        }
        anyhow::bail!(
            "no patched Proton runtime found. Install one (ferestre install-runtime), \
             or set XODUS_PROTON_DIR to an existing compatibility tool"
        )
    }

    pub fn provides(&self, capability: &str) -> bool {
        self.provides.contains(capability)
    }

    /// How to name this runtime in a message.
    pub fn label(&self) -> String {
        match &self.version {
            Some(v) => format!("{v} ({})", self.path.display()),
            None => format!("unversioned ({})", self.path.display()),
        }
    }
}

/// A published runtime archive, found from the normal GitHub release feed.
///
/// Everything here has been checked to be safe to use as a path component:
/// [`Release::version`] names the runtime's directory and
/// [`Release::asset_name`] the cached archive, so neither may climb out of
/// the directory it is joined to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub tag: String,
    /// The tag without its `runtime-` prefix ([`release_version`]).
    pub version: String,
    /// Always exactly [`archive_name`] of the version.
    pub asset_name: String,
    pub url: String,
    /// The minisign signature published beside the archive
    /// (`<asset>.minisig`), if the release has one. A caller must not install
    /// an archive that has none; see [`crate::signing`] and
    /// [`crate::http::download_signed`].
    pub signature_url: Option<String>,
}

impl Release {
    /// What the archive's signature has to have been made for.
    pub fn artefact(&self) -> crate::signing::Artefact<'_> {
        crate::signing::Artefact::new(&self.asset_name, &self.version)
    }
}

#[derive(Deserialize)]
struct GithubRelease {
    tag_name: String,
    assets: Vec<GithubAsset>,
}

#[derive(Deserialize)]
struct GithubAsset {
    name: String,
    browser_download_url: String,
}

/// Whether `name` is one ordinary path component: joined to a directory, it
/// names something directly inside it and nothing else.
fn one_component(name: &str) -> bool {
    let mut components = Path::new(name).components();
    matches!(
        (components.next(), components.next()),
        (Some(std::path::Component::Normal(only)), None) if only == std::ffi::OsStr::new(name)
    )
}

/// The version a runtime release tag names: `runtime-11.0.20261018` is
/// `11.0.20261018`. It becomes a directory name, so it must start with a
/// letter or digit and hold only letters, digits, `.`, `-` and `_`.
pub fn release_version(tag: &str) -> anyhow::Result<&str> {
    tag.strip_prefix("runtime-")
        .filter(|version| {
            version.starts_with(|c: char| c.is_ascii_alphanumeric())
                && version
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
                && one_component(version)
        })
        .ok_or_else(|| anyhow::anyhow!("runtime release has an unsafe version: {tag}"))
}

/// The one archive name a runtime release of `version` may publish.
pub fn archive_name(version: &str) -> String {
    format!("ferestre-runtime-{version}.tar.xz")
}

/// Select the newest runtime release in GitHub's reverse-chronological release
/// feed. It deliberately ignores launcher releases and checksum files.
///
/// The archive is taken only under its exact name,
/// `ferestre-runtime-<version>.tar.xz` for the tag `runtime-<version>`, and
/// its signature only as that name plus `.minisig`. The newest runtime release
/// that publishes some other archive-like name, or whose tag is not a usable
/// version, is an error rather than a reason to fall back to an older one.
pub fn latest_release(json: &str) -> anyhow::Result<Release> {
    find_release(json)?
        .ok_or_else(|| anyhow::anyhow!("no runtime archive was published in the Ferestre releases"))
}

/// [`latest_release`] for one page of the feed: `None` when the page holds
/// no runtime release at all, so the caller can look at the next page, and
/// an error when the newest one it holds cannot be used.
pub fn find_release(json: &str) -> anyhow::Result<Option<Release>> {
    let releases: Vec<GithubRelease> = serde_json::from_str(json)?;
    for release in releases {
        if !release.tag_name.starts_with("runtime-") {
            continue;
        }
        let looks_like_archive =
            |name: &str| name.starts_with("ferestre-runtime-") && name.ends_with(".tar.xz");
        if !release
            .assets
            .iter()
            .any(|asset| looks_like_archive(&asset.name))
        {
            continue;
        }
        let version = release_version(&release.tag_name)?;
        let expected = archive_name(version);
        let Some(asset) = release.assets.iter().find(|asset| asset.name == expected) else {
            let published: Vec<&str> = release
                .assets
                .iter()
                .map(|asset| asset.name.as_str())
                .filter(|name| looks_like_archive(name))
                .collect();
            anyhow::bail!(
                "runtime release {} publishes {} instead of {expected}; it was not used",
                release.tag_name,
                published.join(", ")
            );
        };
        if !one_component(&asset.name) {
            anyhow::bail!(
                "runtime release {} has an unsafe archive name",
                release.tag_name
            );
        }
        let signature = format!("{}{}", asset.name, crate::signing::SIGNATURE_SUFFIX);
        let signature_url = release
            .assets
            .iter()
            .find(|other| other.name == signature)
            .map(|other| other.browser_download_url.clone());
        return Ok(Some(Release {
            tag: release.tag_name.clone(),
            version: version.to_string(),
            asset_name: asset.name.clone(),
            url: asset.browser_download_url.clone(),
            signature_url,
        }));
    }
    Ok(None)
}

/// The exit status of `ferestre install-runtime` when it refused to replace
/// a newer installed runtime with an older release. The window asks, and runs
/// it again with `--allow-downgrade` if the person agrees.
pub const EXIT_DOWNGRADE_REFUSED: u8 = 3;

/// The numbers in a version, in order, for comparing releases: `11.0.10`
/// is newer than `11.0.9`, and `11.0.1-2` than `11.0.1`.
fn version_numbers(version: &str) -> Vec<u64> {
    version
        .split(|c: char| !c.is_ascii_digit())
        .filter(|part| !part.is_empty())
        .map(|part| part.parse().unwrap_or(u64::MAX))
        .collect()
}

/// Compare two release versions by their numbers.
pub fn compare_versions(a: &str, b: &str) -> std::cmp::Ordering {
    version_numbers(a).cmp(&version_numbers(b))
}

/// The newest runtime `install-runtime` put in `runtimes_dir` that is newer
/// than `version`, by the release version it was installed as (its
/// directory's name). `None` when installing `version` is not a downgrade.
pub fn newer_installed(runtimes_dir: &Path, version: &str) -> Option<String> {
    std::fs::read_dir(runtimes_dir)
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            (!name.starts_with('.') && InstalledRuntime::at(&entry.path()).is_ok()).then_some(name)
        })
        .filter(|name| compare_versions(name, version).is_gt())
        .max_by(|a, b| compare_versions(a, b).then_with(|| a.cmp(b)))
}

/// Every valid runtime in a directory of versioned runtime installs. Invalid
/// entries are ignored: an interrupted download must not make all older,
/// working runtimes disappear from the selector.
pub fn installed(dir: &Path) -> Vec<InstalledRuntime> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut runtimes: Vec<_> = entries
        .flatten()
        .filter_map(|entry| InstalledRuntime::at(&entry.path()).ok())
        .collect();
    runtimes.sort_by(|a, b| runtime_order(a, b, dir));
    runtimes
}

/// Compare the numeric release, independent of the tool's branding. A newer
/// `ferestre-11.0.20261017.1` must precede `xodus-...20261013.3`, and build 10
/// must precede build 9. Keep the full name/path as deterministic tie breakers.
fn runtime_order(a: &InstalledRuntime, b: &InstalledRuntime, managed: &Path) -> std::cmp::Ordering {
    let numbers = |runtime: &InstalledRuntime| {
        version_numbers(
            installed_version(runtime, managed)
                .as_deref()
                .unwrap_or_default(),
        )
    };
    numbers(b)
        .cmp(&numbers(a))
        .then_with(|| b.version.cmp(&a.version))
        .then_with(|| a.path.cmp(&b.path))
}

/// A managed install is identified by its release directory. Proton's own
/// version file can retain an older upstream build identifier across releases.
/// Legacy and explicitly configured tools retain their reported versions.
pub fn installed_version(runtime: &InstalledRuntime, managed: &Path) -> Option<String> {
    if runtime.path.parent() == Some(managed) {
        if let Some(name) = runtime.path.file_name().and_then(|s| s.to_str()) {
            let parts: Vec<_> = name.split('.').collect();
            if (3..=5).contains(&parts.len())
                && parts.iter().all(|p| {
                    !p.is_empty()
                        && p.bytes().all(|b| b.is_ascii_digit())
                        && p.parse::<u64>().is_ok()
                })
            {
                return Some(name.to_owned());
            }
        }
    }
    runtime.version.clone()
}

/// All usable runtimes known on this machine. A legacy configured runtime
/// remains visible alongside managed releases, which makes adopting Ferestre
/// non-destructive for an existing Steam compatibility-tool installation.
pub fn all(paths: &Paths) -> Vec<InstalledRuntime> {
    let mut runtimes = installed(&paths.runtimes_dir());
    if let Some(path) = paths.runtime_dir() {
        if let Ok(runtime) = InstalledRuntime::at(path) {
            if !runtimes.iter().any(|known| known.path == runtime.path) {
                runtimes.push(runtime);
            }
        }
    }
    runtimes.sort_by(|a, b| runtime_order(a, b, &paths.runtimes_dir()));
    runtimes
}

/// A compatibility tool Steam knows: a custom one in `compatibilitytools.d`
/// (GE-Proton and friends) or one of Valve's Protons in a library. Offered to
/// local games only; a Store title needs Ferestre's patched runtime.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SteamTool {
    /// The name Steam stores in `CompatToolMapping`.
    pub name: String,
    /// The directory holding its `proton` script.
    pub dir: PathBuf,
}

/// Every compatibility tool of every Steam install on this machine. Reads
/// only.
pub fn steam_tools(paths: &Paths) -> Vec<SteamTool> {
    let mut tools: Vec<SteamTool> = Vec::new();
    let mut push = |tool: SteamTool| {
        if !tools.iter().any(|known| known.name == tool.name) {
            tools.push(tool);
        }
    };
    for root in paths.steam_roots() {
        for dir in sorted_children(&root.join("compatibilitytools.d")) {
            let named = std::fs::read_to_string(dir.join("compatibilitytool.vdf"))
                .ok()
                .and_then(|text| crate::vdf::parse(&text).ok())
                .and_then(|doc| {
                    doc.get("compatibilitytools")
                        .and_then(|v| v.get("compat_tools"))
                        .and_then(|v| v.as_map())
                        .map(<[_]>::to_vec)
                });
            match named {
                Some(entries) => {
                    for (name, entry) in entries {
                        let install = entry
                            .get("install_path")
                            .and_then(crate::steam::Value::as_str)
                            .unwrap_or(".");
                        // `"."` is the usual value: the tool's own folder,
                        // named without a trailing `/.` in settings and output.
                        let tool_dir = match install.trim_end_matches('/') {
                            "" | "." => dir.clone(),
                            other => dir.join(other),
                        };
                        if tool_dir.join("proton").is_file() {
                            push(SteamTool {
                                name,
                                dir: tool_dir,
                            });
                        }
                    }
                }
                None => {
                    if dir.join("proton").is_file() {
                        if let Some(name) = dir.file_name().and_then(|n| n.to_str()) {
                            push(SteamTool {
                                name: name.to_owned(),
                                dir: dir.clone(),
                            });
                        }
                    }
                }
            }
        }
        for library in crate::steam::libraries(&root) {
            for dir in sorted_children(&library.join("steamapps").join("common")) {
                if !(dir.join("proton").is_file() && dir.join("toolmanifest.vdf").is_file()) {
                    continue;
                }
                if let Some(name) = dir
                    .file_name()
                    .and_then(|n| n.to_str())
                    .and_then(steam_proton_name)
                {
                    push(SteamTool { name, dir });
                }
            }
        }
    }
    tools
}

/// The subdirectories of `dir`, sorted, so the first tool of a name found is
/// the same one on every run.
fn sorted_children(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut children: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    children.sort();
    children
}

/// The name Steam gives one of Valve's Protons in `CompatToolMapping`, from
/// its folder under `steamapps/common`. `None` for a folder that is not a
/// Proton build (the anti-cheat runtimes live there too).
fn steam_proton_name(dir_name: &str) -> Option<String> {
    let rest = dir_name.strip_prefix("Proton")?;
    match rest.trim() {
        "- Experimental" => return Some("proton_experimental".into()),
        "Hotfix" => return Some("proton_hotfix".into()),
        _ => {}
    }
    let version = rest.strip_prefix(' ')?;
    let (major, tail) = version.split_once('.')?;
    let minor: String = tail.chars().take_while(char::is_ascii_digit).collect();
    if major.is_empty() || !major.bytes().all(|b| b.is_ascii_digit()) || minor.is_empty() {
        return None;
    }
    let major_n: u32 = major.parse().ok()?;
    let minor_n: u32 = minor.parse().ok()?;
    Some(if major_n >= 7 || minor_n == 0 {
        format!("proton_{major}")
    } else {
        format!("proton_{major}{minor}")
    })
}

/// The tool Steam calls `name`: the exact name first, then one that differs
/// only in ASCII case.
pub fn steam_tool<'a>(tools: &'a [SteamTool], name: &str) -> Option<&'a SteamTool> {
    tools
        .iter()
        .find(|t| t.name == name)
        .or_else(|| tools.iter().find(|t| t.name.eq_ignore_ascii_case(name)))
}

/// Steam's tools as runtimes, leaving out any that [`all`] already lists (the
/// legacy `compatibilitytools.d/xodus` is one of both), each once, sorted by
/// path.
pub fn external(paths: &Paths) -> Vec<InstalledRuntime> {
    let known = all(paths);
    let mut runtimes: Vec<InstalledRuntime> = Vec::new();
    for tool in steam_tools(paths) {
        let Ok(runtime) = InstalledRuntime::at(&tool.dir) else {
            continue;
        };
        if known.iter().any(|k| same_path(&k.path, &runtime.path))
            || runtimes.iter().any(|r| same_path(&r.path, &runtime.path))
        {
            continue;
        }
        runtimes.push(runtime);
    }
    runtimes.sort_by(|a, b| a.path.cmp(&b.path));
    runtimes
}

/// The runtimes a title may be started with: [`all`] for a Store title, and
/// for a local game Steam's own tools after them.
pub fn for_recipe(paths: &Paths, recipe: &Recipe) -> Vec<InstalledRuntime> {
    let mut runtimes = all(paths);
    if recipe.is_local() {
        runtimes.extend(external(paths));
    }
    runtimes
}

/// Per-title runtime choices kept outside shipped recipes. A release can update
/// the compatibility matrix without overwriting the runtime a person chose.
///
/// Unknown keys are tolerated: a file a newer build wrote must still give this
/// one the choices it can read, rather than read as no choices at all.
#[derive(Debug, Default, Deserialize, Serialize)]
struct Selections {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    default: Option<PathBuf>,
    #[serde(default)]
    titles: BTreeMap<String, PathBuf>,
}

fn selections_file(config_dir: &Path) -> PathBuf {
    config_dir.join("runtime-selections.toml")
}

/// The saved choices. `Ok(default)` when there is no file; an error naming
/// the file when there is one that cannot be read.
fn read_selections(config_dir: &Path) -> anyhow::Result<Selections> {
    let file = selections_file(config_dir);
    let text = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Selections::default()),
        Err(e) => anyhow::bail!("{}: {e}", file.display()),
    };
    toml::from_str(&text).map_err(|e| {
        anyhow::anyhow!(
            "{}: {e}\nfix the file, or move it aside to forget every saved runtime choice",
            file.display()
        )
    })
}

/// Read a local runtime choice for a Store product id.
///
/// A file that cannot be read is said on stderr and treated as no choice, so
/// a launch still happens -- with the automatic runtime, which the message
/// says.
pub fn selected(config_dir: &Path, product_id: &str) -> Option<PathBuf> {
    match read_selections(config_dir) {
        Ok(selections) => selections
            .titles
            .get(&product_id.to_ascii_uppercase())
            .cloned(),
        Err(e) => {
            eprintln!("-- ignoring the saved runtime choices: {e}");
            None
        }
    }
}

/// The default for games without an override. Invalid choices are refused at
/// launch rather than silently changing the runtime the user selected.
pub fn default_selected(config_dir: &Path) -> Option<PathBuf> {
    match read_selections(config_dir) {
        Ok(selections) => selections.default,
        Err(e) => {
            eprintln!("-- ignoring the saved runtime choices: {e}");
            None
        }
    }
}

/// Change the global default without discarding any per-game overrides.
pub fn set_default(config_dir: &Path, path: Option<&Path>) -> anyhow::Result<()> {
    let mut selections = read_selections(config_dir)?;
    selections.default = path.map(Path::to_path_buf);
    crate::cache::write(
        &selections_file(config_dir),
        toml::to_string_pretty(&selections)?.as_bytes(),
    )
}

/// Persist a local runtime choice. Passing `None` inherits the global default.
///
/// A file that is there and cannot be read is an error, not a blank slate:
/// rewriting it with only this one choice would silently throw away every
/// other title's.
pub fn set_selected(
    config_dir: &Path,
    product_id: &str,
    path: Option<&Path>,
) -> anyhow::Result<()> {
    let file = selections_file(config_dir);
    let mut selections = read_selections(config_dir)?;
    match path {
        Some(path) => {
            selections
                .titles
                .insert(product_id.to_ascii_uppercase(), path.to_path_buf());
        }
        None => {
            selections.titles.remove(&product_id.to_ascii_uppercase());
        }
    }
    crate::cache::write(&file, toml::to_string_pretty(&selections)?.as_bytes())
}

/// The runtime a person asked for, for one title: their choice for that title
/// if they made one, otherwise the Settings default, then `XODUS_PROTON_DIR`.
///
/// `XODUS_PROTON_DIR` is a choice too, made for every title at once, so it is
/// the requested runtime rather than one more candidate that a newer managed
/// download would quietly outrank. A value that is not a runtime is an error
/// naming it, as [`InstalledRuntime::discover`] has always made it.
pub fn requested(paths: &Paths, product_id: &str) -> anyhow::Result<Option<PathBuf>> {
    if let Some(chosen) = selected(paths.config_dir(), product_id) {
        return Ok(Some(chosen));
    }
    if let Some(chosen) = default_selected(paths.config_dir()) {
        return Ok(Some(chosen));
    }
    match paths.runtime_override() {
        Some(dir) => InstalledRuntime::at(dir).map(|runtime| Some(runtime.path)),
        None => Ok(None),
    }
}

/// Pick the requested runtime, or the newest compatible installed runtime.
/// A path is only accepted when it names one of the discovered installs; this
/// prevents a stale title override from silently running an arbitrary Proton.
///
/// Refuses before anything else can look at the answer, which leaves a caller
/// no way to launch anyway or to explain the refusal. [`choose`] is the one to
/// use before a launch.
pub fn select<'a>(
    recipe: &Recipe,
    runtimes: &'a [InstalledRuntime],
    requested: Option<&Path>,
    registry: Option<&Registry>,
) -> anyhow::Result<&'a InstalledRuntime> {
    let mut candidates = runtimes
        .iter()
        .filter(|rt| assess(recipe, rt, registry).is_satisfied());
    if let Some(path) = requested {
        return candidates
            .find(|rt| same_path(&rt.path, path))
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "{}: selected runtime is unavailable or incompatible",
                    path.display()
                )
            });
    }
    candidates
        .next()
        .ok_or_else(|| anyhow::anyhow!("no installed runtime satisfies {}", recipe.title.name))
}

/// The runtime a launch would use, and what it is missing.
#[derive(Debug, Clone)]
pub struct Choice<'a> {
    pub runtime: &'a InstalledRuntime,
    /// Whether the runtime satisfies the recipe, with the words for why not.
    /// The decision whether to launch is the caller's: a probed runtime that
    /// "could not be seen" to have something may well have it, and `--force`
    /// exists for a person who knows better than the recipe.
    pub assessment: Assessment,
}

/// Pick the runtime for a launch without refusing on the recipe's behalf.
///
/// The requested runtime when there is one, whatever it is missing -- someone
/// chose it -- and an error only when it is not installed. Otherwise the
/// newest runtime that satisfies the recipe, and failing that the newest
/// runtime, so the caller can show what is missing, suggest an update, and
/// honour `--force`. An error only when there is no runtime at all.
pub fn choose<'a>(
    recipe: &Recipe,
    runtimes: &'a [InstalledRuntime],
    requested: Option<&Path>,
    registry: Option<&Registry>,
) -> anyhow::Result<Choice<'a>> {
    let choice = |runtime: &'a InstalledRuntime| Choice {
        runtime,
        assessment: assess(recipe, runtime, registry),
    };
    if let Some(path) = requested {
        return runtimes
            .iter()
            .find(|rt| same_path(&rt.path, path))
            .map(choice)
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "{}: the runtime chosen for {} is not installed; choose another, or \
                     clear the choice to use the newest",
                    path.display(),
                    recipe.title.name
                )
            });
    }
    let mut assessed = runtimes.iter().map(choice);
    let first = assessed.next().ok_or_else(|| {
        anyhow::anyhow!(
            "no patched Proton runtime is installed. Install one (ferestre install-runtime), \
             or set XODUS_PROTON_DIR to an existing compatibility tool"
        )
    })?;
    if first.assessment.is_satisfied() {
        return Ok(first);
    }
    Ok(assessed
        .find(|candidate| candidate.assessment.is_satisfied())
        .unwrap_or(first))
}

/// Two names for the same runtime: a choice saved through a symlink, or with
/// a trailing slash, still names the install it meant.
fn same_path(a: &Path, b: &Path) -> bool {
    a == b
        || a.canonicalize()
            .ok()
            .is_some_and(|a| b.canonicalize().ok().is_some_and(|b| a == b))
}

fn read_capabilities(dir: &Path) -> anyhow::Result<(BTreeSet<Capability>, CapabilitySource)> {
    let manifest = dir.join(MANIFEST_PATH);
    if manifest.is_file() {
        let text = std::fs::read_to_string(&manifest)
            .map_err(|e| anyhow::anyhow!("{}: {e}", manifest.display()))?;
        let names =
            parse_manifest(&text).map_err(|e| anyhow::anyhow!("{}: {e}", manifest.display()))?;
        return Ok((names, CapabilitySource::Manifest));
    }
    let list = dir.join(LIST_PATH);
    if list.is_file() {
        let text = std::fs::read_to_string(&list)
            .map_err(|e| anyhow::anyhow!("{}: {e}", list.display()))?;
        return Ok((parse_list(&text), CapabilitySource::List));
    }
    Ok((probe(dir), CapabilitySource::Probed))
}

/// A runtime's capability manifest: an array of names, an array of entries with
/// a `name`, an object mapping names to true/false, or any of those under a
/// `capabilities` (or `provides`) key.
///
/// A manifest that exists but does not parse is an error rather than a silent
/// fall back to probing: it is a bug in the runtime build, and hiding it would
/// produce exactly the mystery this module exists to prevent.
pub fn parse_manifest(text: &str) -> anyhow::Result<BTreeSet<Capability>> {
    let value: serde_json::Value = serde_json::from_str(text)?;
    names_from(&value, true)
}

fn names_from(value: &serde_json::Value, unwrap: bool) -> anyhow::Result<BTreeSet<Capability>> {
    use serde_json::Value;
    let mut out = BTreeSet::new();
    let mut add = |name: &str| -> anyhow::Result<()> {
        let name = name.trim();
        if name.is_empty() {
            anyhow::bail!("empty capability name");
        }
        out.insert(name.to_string());
        Ok(())
    };
    match value {
        Value::Array(items) => {
            for item in items {
                match item {
                    Value::String(s) => add(s)?,
                    Value::Object(entry) => {
                        let name = entry
                            .get("name")
                            .and_then(Value::as_str)
                            .ok_or_else(|| anyhow::anyhow!("an entry has no \"name\""))?;
                        add(name)?;
                    }
                    other => anyhow::bail!("expected a capability name, found {other}"),
                }
            }
        }
        Value::Object(map) => {
            if unwrap {
                for key in ["capabilities", "provides"] {
                    if let Some(inner) = map.get(key) {
                        return names_from(inner, false);
                    }
                }
            }
            // Otherwise the object is itself the list: {"gameinput.v2": true}.
            // false and null mean the build deliberately does not provide it,
            // which is worth honouring rather than reading only the keys.
            for (name, provided) in map {
                match provided {
                    Value::Bool(true) => add(name)?,
                    Value::Bool(false) | Value::Null => {}
                    other => anyhow::bail!("{name}: expected true or false, found {other}"),
                }
            }
        }
        other => anyhow::bail!("expected an array or object of capability names, found {other}"),
    }
    Ok(out)
}

/// One name per line, `#` comments -- the same reading as
/// `titles/validate.py --runtime`.
pub fn parse_list(text: &str) -> BTreeSet<Capability> {
    text.lines()
        .map(|line| line.split('#').next().unwrap_or("").trim())
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect()
}

/// What can be established about a runtime that publishes nothing.
///
/// Deliberately short. The rest of the registry -- the appmodel, gameinput,
/// winrt and winhttp patches -- lives inside a Wine build with no marker on
/// disk, and a probe that guessed at them would be worse than one that says it
/// does not know.
fn probe(dir: &Path) -> BTreeSet<Capability> {
    let mut out = BTreeSet::new();
    if proton_keeps_inherited_fds(dir) {
        out.insert(MEMFD_CAPABILITY.to_string());
    }
    if dir.join(XGAMERUNTIME_DLL).is_file() {
        out.extend(XGAMERUNTIME_CAPABILITIES.iter().map(|s| s.to_string()));
    }
    out
}

fn proton_keeps_inherited_fds(dir: &Path) -> bool {
    // Bytes, not text: the script is Python and only has to contain a marker,
    // so there is no reason to require it to be valid UTF-8.
    let Ok(bytes) = std::fs::read(dir.join("proton")) else {
        return false;
    };
    bytes
        .windows(CLOSE_FDS_MARKER.len())
        .any(|w| w == CLOSE_FDS_MARKER)
}

fn read_version(dir: &Path) -> Option<String> {
    let text = std::fs::read_to_string(dir.join("version")).ok()?;
    let line = text.lines().next()?.trim();
    if line.is_empty() {
        return None;
    }
    // Proton writes "<build timestamp> <name>"; the name is the half a person
    // can compare against a release.
    let mut parts = line.splitn(2, char::is_whitespace);
    let stamp = parts.next().unwrap_or_default();
    match parts.next() {
        Some(name) if !stamp.is_empty() && stamp.chars().all(|c| c.is_ascii_digit()) => {
            Some(name.trim().to_string())
        }
        _ => Some(line.to_string()),
    }
}

/// One capability as `titles/capabilities.toml` describes it.
///
/// Unknown keys are allowed here, unlike in a recipe: the registry is the
/// runtime's own documentation and may grow a field, and a launcher that only
/// wants the symptom should not refuse to start because of one.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct CapabilityInfo {
    pub name: String,
    #[serde(default)]
    pub summary: Option<String>,
    /// What you see when the runtime does not have it. The field that turns a
    /// capability list into a diagnosis.
    #[serde(default)]
    pub symptom_if_missing: Option<String>,
    #[serde(default)]
    pub provided_by: Vec<String>,
    #[serde(default)]
    pub note: Option<String>,
    /// WinRT runtime classes this capability makes activatable, and the dll
    /// that hosts each. Implementing a class is only half of it: a class the
    /// prefix has never been told about cannot be activated, however complete
    /// the code behind it. See [`crate::winrt`].
    #[serde(default, rename = "winrt-classes")]
    pub winrt_classes: Vec<WinrtClass>,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct WinrtClass {
    pub class: String,
    pub dll: String,
}

#[derive(Debug, Deserialize)]
struct RegistryFile {
    #[serde(default)]
    capability: Vec<CapabilityInfo>,
}

/// `titles/capabilities.toml`, read only to say what a missing capability would
/// have looked like. Optional everywhere: without it the explanation still
/// names what is missing, it just cannot say what it would have cost.
#[derive(Debug, Clone, Default)]
pub struct Registry {
    by_name: BTreeMap<String, CapabilityInfo>,
}

impl Registry {
    pub fn parse(text: &str) -> anyhow::Result<Self> {
        let file: RegistryFile = toml::from_str(text)?;
        Ok(Registry {
            by_name: file
                .capability
                .into_iter()
                .map(|c| (c.name.clone(), c))
                .collect(),
        })
    }

    pub fn load(path: &Path) -> anyhow::Result<Self> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?;
        Self::parse(&text).map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))
    }

    /// Every WinRT class the registry says the runtime can host, whether or not
    /// this build actually provides it. Deliberately not filtered by what the
    /// runtime advertises: registering a class whose dll is absent costs a
    /// registry key nobody reads, and *not* registering one that is present
    /// costs a title that cannot start.
    pub fn winrt_classes(&self) -> Vec<crate::winrt::Class> {
        self.by_name
            .values()
            .flat_map(|capability| capability.winrt_classes.iter())
            .map(|c| crate::winrt::Class::new(&c.class, &c.dll))
            .collect()
    }

    pub fn get(&self, name: &str) -> Option<&CapabilityInfo> {
        self.by_name.get(name)
    }

    pub fn symptom(&self, name: &str) -> Option<&str> {
        self.by_name
            .get(name)
            .and_then(|c| c.symptom_if_missing.as_deref())
    }

    pub fn is_empty(&self) -> bool {
        self.by_name.is_empty()
    }
}

/// The answer to "can this runtime run this title", with the words to say why
/// not.
#[derive(Debug, Clone)]
pub struct Assessment {
    pub matched: Match,
    /// How the runtime's capability set was obtained, so a caller can decide
    /// how much a refusal is worth. A probed miss is not proof of absence.
    pub source: CapabilitySource,
    pub explanation: String,
}

impl Assessment {
    pub fn is_satisfied(&self) -> bool {
        self.matched.is_satisfied()
    }
}

/// Check a recipe against a runtime. `registry` is optional; supply
/// `titles/capabilities.toml` and the explanation gains the symptom each
/// missing capability would have produced.
pub fn assess(
    recipe: &Recipe,
    runtime: &InstalledRuntime,
    registry: Option<&Registry>,
) -> Assessment {
    let matched = capability::check(
        recipe.runtime.requires.iter().map(String::as_str),
        recipe.runtime.wants.iter().map(String::as_str),
        &runtime.provides,
    );
    let explanation = explain(recipe, runtime, &matched, registry);
    Assessment {
        matched,
        source: runtime.source,
        explanation,
    }
}

fn explain(
    recipe: &Recipe,
    runtime: &InstalledRuntime,
    matched: &Match,
    registry: Option<&Registry>,
) -> String {
    let title = &recipe.title.name;
    let required = matched.missing_required.len();
    let wanted = matched.missing_wanted.len();
    let mut out = String::new();

    // A probe cannot see most of the registry, so a miss it reports is "not
    // found", not "not there". Saying "will not start" on that evidence would
    // be the same overclaim in the other direction as launching blind.
    let published = runtime.source.is_published();
    let verb = |n: usize| -> String {
        if published {
            format!("{} missing", plural(n, "is", "are"))
        } else {
            "could not be found".to_string()
        }
    };
    if required > 0 {
        let _ = writeln!(
            out,
            "{title} {} start on this runtime: {required} required {} {}.",
            if published { "will not" } else { "may not" },
            plural(required, "capability", "capabilities"),
            verb(required)
        );
    } else if wanted > 0 {
        let _ = writeln!(
            out,
            "{title} can start on this runtime, but {wanted} optional {} {}.",
            plural(wanted, "capability", "capabilities"),
            verb(wanted)
        );
    } else {
        let _ = writeln!(
            out,
            "{title}: this runtime provides everything the recipe asks for."
        );
    }
    let _ = writeln!(out, "  runtime: {}", runtime.label());

    // The heading agrees with the sentence above it: a probe found nothing,
    // which is not the same claim as the name being absent from the build.
    let word = if published { "missing" } else { "not found" };
    section(
        &mut out,
        &format!("required, {word}"),
        &matched.missing_required,
        registry,
    );
    section(
        &mut out,
        &format!("optional, {word}"),
        &matched.missing_wanted,
        registry,
    );

    if !runtime.source.is_published() {
        if required + wanted > 0 {
            let _ = write!(
                out,
                "\nThis runtime publishes no capability list, so what it provides was probed\n\
                 from the files on disk. A name above can be missing here and present in the\n\
                 build; a runtime should publish {MANIFEST_PATH}.\n"
            );
        } else {
            let _ = writeln!(
                out,
                "  (probed from the files on disk; this runtime publishes no capability list)"
            );
        }
    }
    out
}

fn section(
    out: &mut String,
    heading: &str,
    names: &BTreeSet<Capability>,
    registry: Option<&Registry>,
) {
    if names.is_empty() {
        return;
    }
    let _ = writeln!(out, "\n{heading}:");
    for name in names {
        let _ = writeln!(out, "  {name}");
        if let Some(symptom) = registry.and_then(|r| r.symptom(name)) {
            let _ = writeln!(out, "    symptom: {}", one_line(symptom));
        }
    }
}

/// The registry wraps prose across lines; a diagnosis reads better on one.
fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn plural(n: usize, one: &'static str, many: &'static str) -> &'static str {
    if n == 1 {
        one
    } else {
        many
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::Env;
    use std::sync::atomic::{AtomicU32, Ordering};

    // --- fixtures ------------------------------------------------------------

    const RECIPE: &str = r#"
schema = 1
[title]
product-id = "9NBLGGH2JHXJ"
name = "Example Title"
slug = "example"
[launch]
executable = 'Example.exe'
[runtime]
requires = ["loader.memfd-main-image", "gameinput.v2"]
wants = ["winhttp.websocket-close-timeout"]
[status]
state = "playable"
summary = "Runs."
"#;

    const REGISTRY: &str = r#"
schema = 1

[[capability]]
name = "gameinput.v2"
summary = "gameinput.dll exposes IGameInput_v2 and its dispatcher."
provided-by = ["https://github.com/icex/wine/commit/ec1446d9a595191a52d59fec554ddc7cf64337e9"]
symptom-if-missing = "Critical Failure: GameInput Runtime could not be loaded"

[[capability]]
name = "winhttp.websocket-close-timeout"
summary = "WinHttp websockets accept the close timeout option."
symptom-if-missing = """
a websocket close waits for a peer that never answers, so shutdown or sign-out \
hangs"""
"#;

    static NEXT: AtomicU32 = AtomicU32::new(0);

    /// A directory that removes itself. Small enough not to be worth a
    /// dependency, and this crate has none for it.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> TempDir {
            let mut path = std::env::temp_dir();
            path.push(format!(
                "ferestre-runtime-{}-{tag}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).expect("temp dir");
            TempDir(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }

        fn write(&self, rel: &str, content: &str) {
            let file = self.0.join(rel);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, content).unwrap();
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A compatibility tool as install-xodus-proton.sh leaves one.
    fn fake_runtime(tag: &str, patched: bool, with_dll: bool) -> TempDir {
        let dir = TempDir::new(tag);
        dir.write(
            "proton",
            if patched {
                "#!/usr/bin/env python3\nreturn subprocess.call(args, close_fds=False)\n"
            } else {
                "#!/usr/bin/env python3\nreturn subprocess.call(args)\n"
            },
        );
        dir.write(
            "version",
            "1788593799 xodus-bleeding-edge-11.0-20260803-3-g7c0b4354\n",
        );
        if with_dll {
            dir.write(XGAMERUNTIME_DLL, "MZ not really a dll");
        }
        dir
    }

    fn names(items: &[&str]) -> BTreeSet<Capability> {
        items.iter().map(|s| s.to_string()).collect()
    }

    /// A resolved environment whose runtime is this directory.
    fn paths_pointing_at(dir: &Path) -> Paths {
        Paths::resolve(&Env::from_map([
            ("HOME", "/home/tester"),
            ("XODUS_PROTON_DIR", &dir.display().to_string()),
        ]))
        .expect("should resolve")
    }

    // --- manifests -----------------------------------------------------------

    #[test]
    fn a_manifest_may_be_an_array_of_names() {
        let got = parse_manifest(r#"["loader.memfd-main-image", "gameinput.v2"]"#).unwrap();
        assert_eq!(got, names(&["loader.memfd-main-image", "gameinput.v2"]));
    }

    #[test]
    fn a_manifest_may_carry_entries_with_a_name() {
        // A build will want to publish more than the name eventually; reading
        // only the name means that does not become a breaking change.
        let got = parse_manifest(
            r#"[{"name": "gameinput.v2", "since": "11.0"}, {"name": "xgameruntime.user"}]"#,
        )
        .unwrap();
        assert_eq!(got, names(&["gameinput.v2", "xgameruntime.user"]));
    }

    #[test]
    fn a_manifest_may_be_an_object_and_false_means_not_provided() {
        let got = parse_manifest(r#"{"gameinput.v2": true, "media.real-video": false}"#).unwrap();
        assert_eq!(got, names(&["gameinput.v2"]));
    }

    #[test]
    fn a_manifest_may_wrap_the_list() {
        let got = parse_manifest(r#"{"schema": 1, "capabilities": ["gameinput.v2"]}"#).unwrap();
        assert_eq!(got, names(&["gameinput.v2"]));
    }

    #[test]
    fn a_broken_manifest_is_an_error_not_a_silent_fallback() {
        // Falling back to a probe here would report capabilities the build
        // does have as missing, which is the failure this module prevents.
        assert!(parse_manifest("{").is_err());
        assert!(parse_manifest("[42]").is_err());
        assert!(parse_manifest(r#"{"schema": 1}"#).is_err());
        assert!(parse_manifest(r#"[{"summary": "no name"}]"#).is_err());
    }

    #[test]
    fn a_plain_text_list_reads_like_the_validator_reads_it() {
        let got =
            parse_list("# what this build provides\ngameinput.v2\n\n  media.real-video  # kept\n");
        assert_eq!(got, names(&["gameinput.v2", "media.real-video"]));
    }

    // --- discovery -----------------------------------------------------------

    #[test]
    fn a_published_manifest_is_preferred_over_probing() {
        let dir = fake_runtime("manifest", true, true);
        dir.write(MANIFEST_PATH, r#"["gameinput.v2"]"#);
        let rt = InstalledRuntime::at(dir.path()).unwrap();
        assert_eq!(rt.source, CapabilitySource::Manifest);
        // Not the probe's answer: the build's own word, even where it is smaller.
        assert_eq!(rt.provides, names(&["gameinput.v2"]));
        assert!(!rt.provides("xgameruntime.user"));
    }

    #[test]
    fn a_plain_text_list_is_also_accepted() {
        let dir = fake_runtime("list", true, true);
        dir.write(LIST_PATH, "gameinput.v2\nxgameruntime.taskqueue\n");
        let rt = InstalledRuntime::at(dir.path()).unwrap();
        assert_eq!(rt.source, CapabilitySource::List);
        assert_eq!(
            rt.provides,
            names(&["gameinput.v2", "xgameruntime.taskqueue"])
        );
    }

    #[test]
    fn without_a_manifest_the_two_visible_things_are_probed() {
        let dir = fake_runtime("probe", true, true);
        let rt = InstalledRuntime::at(dir.path()).unwrap();
        assert_eq!(rt.source, CapabilitySource::Probed);
        assert!(
            rt.provides(MEMFD_CAPABILITY),
            "close_fds=False is in the script"
        );
        assert!(rt.provides("xgameruntime.taskqueue"));
        assert!(rt.provides("xgameruntime.gamesave"));
        // Nothing on disk shows these, so the probe must not claim them.
        assert!(!rt.provides("gameinput.v2"));
        assert!(!rt.provides("appmodel.package-identity"));
    }

    #[test]
    fn an_unpatched_proton_does_not_probe_as_keeping_inherited_fds() {
        // The one gap that costs every title: run_proc() closes the fd holding
        // the decrypted image and the title exits 1 with an empty log.
        let dir = fake_runtime("unpatched", false, false);
        let rt = InstalledRuntime::at(dir.path()).unwrap();
        assert!(!rt.provides(MEMFD_CAPABILITY));
        assert!(rt.provides.is_empty());
    }

    #[test]
    fn the_version_file_reads_as_the_build_name() {
        let dir = fake_runtime("version", true, false);
        let rt = InstalledRuntime::at(dir.path()).unwrap();
        assert_eq!(
            rt.version.as_deref(),
            Some("xodus-bleeding-edge-11.0-20260803-3-g7c0b4354")
        );
        assert!(rt.label().contains("xodus-bleeding-edge"));
    }

    #[test]
    fn a_directory_that_is_not_a_compat_tool_is_refused_by_name() {
        let dir = TempDir::new("empty");
        let err = InstalledRuntime::at(dir.path()).unwrap_err().to_string();
        assert!(err.contains("proton"), "should say what is missing: {err}");
        assert!(
            err.contains(&dir.path().display().to_string()),
            "should name the directory: {err}"
        );
    }

    #[test]
    fn discovery_examines_the_runtime_paths_resolved() {
        let dir = fake_runtime("discover", true, true);
        let rt = InstalledRuntime::discover(&paths_pointing_at(dir.path())).unwrap();
        assert_eq!(rt.path, dir.path());
        assert!(rt.provides(MEMFD_CAPABILITY));
    }

    #[test]
    fn a_wrong_runtime_override_is_an_error_naming_it() {
        // XODUS_PROTON_DIR is taken as given, so pointing it at the wrong place
        // must not read as "no runtime installed" -- and must not quietly launch
        // against some other install the user did not choose.
        let wrong = TempDir::new("wrong");
        let err = InstalledRuntime::discover(&paths_pointing_at(wrong.path()))
            .unwrap_err()
            .to_string();
        assert!(err.contains(&wrong.path().display().to_string()), "{err}");
    }

    #[test]
    fn discovery_with_nothing_installed_says_what_to_do() {
        let paths = Paths::resolve(&Env::from_map([("HOME", "/home/tester")])).unwrap();
        assert_eq!(paths.runtime_dir(), None);
        let err = InstalledRuntime::discover(&paths).unwrap_err().to_string();
        assert!(err.contains("XODUS_PROTON_DIR"), "{err}");
        assert!(err.contains("install-runtime"), "{err}");
    }

    #[test]
    fn release_discovery_ignores_launcher_assets_and_finds_the_runtime_archive() {
        let release = latest_release(
            r#"[
              {"tag_name":"v0.1.2","assets":[{"name":"ferestre-0.1.2.AppImage","browser_download_url":"https://example.invalid/gui"}]},
              {"tag_name":"runtime-11.0.20260908","assets":[
                {"name":"SHA256SUMS","browser_download_url":"https://example.invalid/sums"},
                {"name":"ferestre-runtime-11.0.20260908.tar.xz","browser_download_url":"https://example.invalid/runtime"}
              ]}
            ]"#,
        )
        .unwrap();
        assert_eq!(release.tag, "runtime-11.0.20260908");
        assert_eq!(release.url, "https://example.invalid/runtime");
    }

    #[test]
    fn runtime_inventory_keeps_valid_versions_and_skips_partial_downloads() {
        let root = TempDir::new("runtime-inventory");
        let older = root.path().join("11.0.1");
        let newer = root.path().join("11.0.2");
        std::fs::create_dir_all(&older).unwrap();
        std::fs::create_dir_all(&newer).unwrap();
        std::fs::write(older.join("proton"), "#!/bin/sh\nclose_fds=False\n").unwrap();
        std::fs::write(newer.join("proton"), "#!/bin/sh\nclose_fds=False\n").unwrap();
        std::fs::write(
            older.join("version"),
            "0 xodus-bleeding-edge-11.0.20261017.9\n",
        )
        .unwrap();
        std::fs::write(newer.join("version"), "0 ferestre-11.0.20261017.10\n").unwrap();
        std::fs::create_dir_all(root.path().join("partial")).unwrap();

        let found = installed(root.path());
        assert_eq!(found.len(), 2);
        assert_eq!(
            found[0].version.as_deref(),
            Some("ferestre-11.0.20261017.10")
        );
        assert_eq!(
            found[1].version.as_deref(),
            Some("xodus-bleeding-edge-11.0.20261017.9")
        );
    }

    #[test]
    fn a_title_runtime_choice_round_trips_without_touching_the_recipe() {
        let config = TempDir::new("runtime-choice");
        let chosen = Path::new("/opt/ferestre/runtimes/11.0.2");
        set_selected(config.path(), "9nnx1vvr3knq", Some(chosen)).unwrap();
        assert_eq!(
            selected(config.path(), "9NNX1VVR3KNQ").as_deref(),
            Some(chosen)
        );
        set_selected(config.path(), "9NNX1VVR3KNQ", None).unwrap();
        assert_eq!(selected(config.path(), "9NNX1VVR3KNQ"), None);
    }

    #[test]
    fn default_and_game_overrides_preserve_each_other_and_follow_precedence() {
        let root = tempfile::tempdir().unwrap();
        let env_runtime = root.path().join("environment");
        std::fs::create_dir(&env_runtime).unwrap();
        std::fs::write(env_runtime.join("proton"), "#!/bin/sh\n").unwrap();
        let paths = Paths::resolve(&crate::paths::Env::from_map([
            ("HOME", root.path().to_str().unwrap()),
            ("XDG_CONFIG_HOME", root.path().to_str().unwrap()),
            ("XODUS_PROTON_DIR", env_runtime.to_str().unwrap()),
        ]))
        .unwrap();
        let config = paths.config_dir();
        let global = Path::new("/runtime/default");
        let game = Path::new("/runtime/game");
        assert_eq!(
            requested(&paths, "GAME").unwrap(),
            Some(env_runtime.clone())
        );
        set_default(config, Some(global)).unwrap();
        assert_eq!(requested(&paths, "GAME").unwrap().as_deref(), Some(global));
        set_selected(config, "game", Some(game)).unwrap();
        assert_eq!(requested(&paths, "GAME").unwrap().as_deref(), Some(game));
        assert_eq!(requested(&paths, "OTHER").unwrap().as_deref(), Some(global));
        set_default(config, None).unwrap();
        assert_eq!(requested(&paths, "GAME").unwrap().as_deref(), Some(game));
        assert_eq!(
            requested(&paths, "OTHER").unwrap(),
            Some(env_runtime.clone())
        );
        set_default(config, Some(global)).unwrap();
        set_selected(config, "GAME", None).unwrap();
        assert_eq!(requested(&paths, "GAME").unwrap().as_deref(), Some(global));

        // Missing explicit choices remain explicit: the launch gate refuses
        // them instead of silently substituting another runtime.
        assert!(select(&Recipe::parse(RECIPE).unwrap(), &[], Some(global), None).is_err());
        let file = selections_file(config);
        std::fs::write(&file, "broken = [").unwrap();
        assert!(set_default(config, None).is_err());
        assert_eq!(std::fs::read_to_string(file).unwrap(), "broken = [");
    }

    #[test]
    fn selection_prefers_the_newest_compatible_runtime_and_honours_an_override() {
        let old = fake_runtime("select-old", true, false);
        let new = fake_runtime("select-new", true, false);
        old.write("version", "11.0.1\n");
        new.write("version", "11.0.2\n");
        old.write(
            MANIFEST_PATH,
            r#"["loader.memfd-main-image", "gameinput.v2"]"#,
        );
        new.write(
            MANIFEST_PATH,
            r#"["loader.memfd-main-image", "gameinput.v2"]"#,
        );
        let runtimes = vec![
            InstalledRuntime::at(new.path()).unwrap(),
            InstalledRuntime::at(old.path()).unwrap(),
        ];
        let recipe = Recipe::parse(RECIPE).unwrap();
        assert_eq!(
            select(&recipe, &runtimes, None, None).unwrap().path,
            new.path()
        );
        assert_eq!(
            select(&recipe, &runtimes, Some(old.path()), None)
                .unwrap()
                .path,
            old.path()
        );
    }

    #[test]
    fn a_saved_choice_file_that_cannot_be_read_is_not_overwritten() {
        // Rewriting it with only the new choice would throw away every other
        // title's without a word.
        let config = TempDir::new("runtime-choice-corrupt");
        let file = config.path().join("runtime-selections.toml");
        std::fs::write(&file, "[titles\nbroken = ").unwrap();
        let chosen = Path::new("/opt/ferestre/runtimes/11.0.2");
        let err = set_selected(config.path(), "9NNX1VVR3KNQ", Some(chosen))
            .unwrap_err()
            .to_string();
        assert!(err.contains("runtime-selections.toml"), "{err}");
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "[titles\nbroken = "
        );
        assert_eq!(selected(config.path(), "9NNX1VVR3KNQ"), None);

        // A key from a newer build is no reason to lose the choices.
        std::fs::write(
            &file,
            "future = 1\n[titles]\n9NNX1VVR3KNQ = \"/opt/a\"\n9PPT8K6GQHRZ = \"/opt/b\"\n",
        )
        .unwrap();
        assert_eq!(
            selected(config.path(), "9PPT8K6GQHRZ").as_deref(),
            Some(Path::new("/opt/b"))
        );
        set_selected(config.path(), "9NNX1VVR3KNQ", Some(chosen)).unwrap();
        assert_eq!(
            selected(config.path(), "9PPT8K6GQHRZ").as_deref(),
            Some(Path::new("/opt/b"))
        );
        assert_eq!(
            selected(config.path(), "9NNX1VVR3KNQ").as_deref(),
            Some(chosen)
        );
    }

    #[test]
    fn managed_releases_sort_by_release_identity_before_upstream_build_names() {
        let dir = tempfile::tempdir().unwrap();
        for version in ["11.0.20261018.2", "11.0.20261023.1"] {
            let root = dir.path().join(version);
            std::fs::create_dir(&root).unwrap();
            std::fs::write(root.join("proton"), b"#!/bin/sh\n").unwrap();
            std::fs::write(
                root.join("version"),
                b"1792752337 xodus-bleeding-edge-11.0-20260803-3-g7c0b4354\n",
            )
            .unwrap();
        }
        let runtimes = installed(dir.path());
        assert_eq!(runtimes[0].path.file_name().unwrap(), "11.0.20261023.1");
    }

    /// The TEST runtime of a preview (packaging/preview/test-runtime.sh) has a
    /// name without a number, so that it is only ever used where it is chosen.
    #[test]
    fn a_runtime_without_a_number_in_its_name_is_never_the_newest() {
        let dir = tempfile::tempdir().unwrap();
        let provides = br#"["loader.memfd-main-image", "gameinput.v2"]"#;
        for (name, version) in [
            ("11.0.20260907", "1788000000\n"),
            ("TEST-bar-input", "1798017703 TEST-bar-input\n"),
        ] {
            let root = dir.path().join(name);
            let manifest = root.join(MANIFEST_PATH);
            std::fs::create_dir_all(manifest.parent().unwrap()).unwrap();
            std::fs::write(root.join("proton"), b"#!/bin/sh\n").unwrap();
            std::fs::write(root.join("version"), version).unwrap();
            std::fs::write(manifest, provides).unwrap();
        }
        let test = dir.path().join("TEST-bar-input");
        let runtimes = installed(dir.path());
        assert_eq!(runtimes.last().unwrap().path, test);
        let recipe = Recipe::parse(RECIPE).unwrap();
        let choice = choose(&recipe, &runtimes, None, None).unwrap();
        assert_eq!(choice.runtime.path, dir.path().join("11.0.20260907"));
        let choice = choose(&recipe, &runtimes, Some(&test), None).unwrap();
        assert_eq!(choice.runtime.path, test);
        // Nor does it stand in the way of installing a release.
        assert_eq!(newer_installed(dir.path(), "11.0.20260907"), None);
    }

    /// The gate after the choice decides whether to launch; the choice itself
    /// must hand it a runtime and the reasons, not refuse first.
    #[test]
    fn choosing_leaves_the_refusal_to_the_caller() {
        let probed = fake_runtime("choose-probed", true, true);
        probed.write("version", "11.0.3\n");
        let lacking = fake_runtime("choose-lacking", true, false);
        lacking.write("version", "11.0.2\n");
        lacking.write(MANIFEST_PATH, r#"["loader.memfd-main-image"]"#);
        let complete = fake_runtime("choose-complete", true, false);
        complete.write("version", "11.0.1\n");
        complete.write(
            MANIFEST_PATH,
            r#"["loader.memfd-main-image", "gameinput.v2"]"#,
        );
        let recipe = Recipe::parse(RECIPE).unwrap();
        let mut runtimes = vec![
            InstalledRuntime::at(probed.path()).unwrap(),
            InstalledRuntime::at(lacking.path()).unwrap(),
            InstalledRuntime::at(complete.path()).unwrap(),
        ];
        runtimes.sort_by(|a, b| runtime_order(a, b, Path::new("/no-managed-runtimes")));

        // The newest one that satisfies the recipe, even if older.
        let choice = choose(&recipe, &runtimes, None, None).unwrap();
        assert_eq!(choice.runtime.path, complete.path());
        assert!(choice.assessment.is_satisfied());

        // A probed runtime that was asked for is handed over with its doubts,
        // where select() refused it outright.
        assert!(select(&recipe, &runtimes, Some(probed.path()), None).is_err());
        let choice = choose(&recipe, &runtimes, Some(probed.path()), None).unwrap();
        assert_eq!(choice.runtime.path, probed.path());
        assert_eq!(choice.assessment.source, CapabilitySource::Probed);
        assert!(!choice.assessment.is_satisfied());

        // Nothing satisfies it: the newest, with what it is missing, so the
        // caller can explain it and honour --force.
        let only_lacking = vec![InstalledRuntime::at(lacking.path()).unwrap()];
        assert!(select(&recipe, &only_lacking, None, None).is_err());
        let choice = choose(&recipe, &only_lacking, None, None).unwrap();
        assert_eq!(choice.runtime.path, lacking.path());
        assert!(choice
            .assessment
            .matched
            .missing_required
            .contains("gameinput.v2"));

        // A choice that is not installed, and no runtime at all, are errors.
        assert!(choose(&recipe, &runtimes, Some(Path::new("/nonexistent")), None).is_err());
        let err = choose(&recipe, &[], None, None).unwrap_err().to_string();
        assert!(err.contains("install-runtime"), "{err}");
    }

    /// A managed runtime in the state directory, which is all an AppImage
    /// user has.
    fn managed_paths(state: &Path, extra: &[(&str, &str)]) -> Paths {
        let mut vars = vec![
            ("HOME", "/home/tester".to_string()),
            ("XDG_STATE_HOME", state.display().to_string()),
            (
                "XDG_CONFIG_HOME",
                state.join("config").display().to_string(),
            ),
        ];
        vars.extend(extra.iter().map(|(k, v)| (*k, v.to_string())));
        Paths::resolve(&Env::from_map(vars)).unwrap()
    }

    #[test]
    fn discovery_finds_a_runtime_install_runtime_put_in_the_state_directory() {
        let state = TempDir::new("managed-state");
        let managed = state.path().join("ferestre/runtimes/11.0.5");
        std::fs::create_dir_all(&managed).unwrap();
        std::fs::write(managed.join("proton"), "close_fds=False\n").unwrap();
        let paths = managed_paths(state.path(), &[]);
        assert_eq!(paths.runtime_dir(), None);
        let found = InstalledRuntime::discover(&paths).expect("the managed runtime");
        assert_eq!(found.path, managed);
    }

    #[test]
    fn the_runtime_override_is_the_requested_runtime() {
        let state = TempDir::new("override-state");
        let managed = state.path().join("ferestre/runtimes/99.0.0");
        std::fs::create_dir_all(&managed).unwrap();
        std::fs::write(managed.join("proton"), "close_fds=False\n").unwrap();
        std::fs::write(managed.join("version"), "99.0.0\n").unwrap();
        let named = fake_runtime("override-named", true, true);
        named.write("version", "1.0.0\n");
        let paths = managed_paths(
            state.path(),
            &[("XODUS_PROTON_DIR", &named.path().display().to_string())],
        );

        // Newer managed downloads do not outrank the one that was named.
        assert_eq!(
            InstalledRuntime::discover(&paths).unwrap().path,
            named.path()
        );
        assert_eq!(
            requested(&paths, "9NBLGGH2JHXJ").unwrap().as_deref(),
            Some(named.path())
        );
        let runtimes = all(&paths);
        let recipe = Recipe::parse(RECIPE).unwrap();
        let wanted = requested(&paths, "9NBLGGH2JHXJ").unwrap();
        let choice = choose(&recipe, &runtimes, wanted.as_deref(), None).unwrap();
        assert_eq!(choice.runtime.path, named.path());

        // A per-title choice is more specific than the variable.
        let config = paths.config_dir().to_path_buf();
        set_selected(&config, "9NBLGGH2JHXJ", Some(&managed)).unwrap();
        assert_eq!(
            requested(&paths, "9NBLGGH2JHXJ").unwrap().as_deref(),
            Some(managed.as_path())
        );
        std::fs::remove_dir_all(&config).unwrap();

        // A wrong value is an error naming it, not a silent fall back.
        let wrong = TempDir::new("override-wrong");
        let paths = managed_paths(
            state.path(),
            &[("XODUS_PROTON_DIR", &wrong.path().display().to_string())],
        );
        let err = requested(&paths, "9NBLGGH2JHXJ").unwrap_err().to_string();
        assert!(err.contains(&wrong.path().display().to_string()), "{err}");
        assert!(InstalledRuntime::discover(&paths).is_err());
    }

    #[test]
    fn a_runtime_release_carries_its_signature() {
        let release = latest_release(
            r#"[{"tag_name":"runtime-11.0.20261018","assets":[
                {"name":"ferestre-runtime-11.0.20261018.tar.xz","browser_download_url":"https://example.invalid/runtime"},
                {"name":"ferestre-runtime-11.0.20261018.tar.xz.minisig","browser_download_url":"https://example.invalid/runtime.minisig"}
            ]}]"#,
        )
        .unwrap();
        assert_eq!(
            release.signature_url.as_deref(),
            Some("https://example.invalid/runtime.minisig")
        );
        let unsigned = latest_release(
            r#"[{"tag_name":"runtime-1","assets":[
                {"name":"ferestre-runtime-1.tar.xz","browser_download_url":"https://example.invalid/r"}]}]"#,
        )
        .unwrap();
        assert_eq!(unsigned.signature_url, None);
    }

    fn feed(tag: &str, assets: &[&str]) -> String {
        let assets: Vec<serde_json::Value> = assets
            .iter()
            .map(|name| {
                serde_json::json!({
                    "name": name,
                    "browser_download_url": format!("https://example.invalid/{tag}/{name}"),
                })
            })
            .collect();
        serde_json::json!([{ "tag_name": tag, "assets": assets }]).to_string()
    }

    /// The archive's name and the runtime's directory both come from the
    /// feed; each is taken only in the one shape that stays inside the
    /// directory it is joined to.
    #[test]
    fn a_release_is_taken_only_under_its_exact_archive_name() {
        let release = latest_release(&feed(
            "runtime-11.0.5",
            &[
                "ferestre-runtime-11.0.5.tar.xz.minisig",
                "ferestre-runtime-11.0.5.tar.xz",
            ],
        ))
        .unwrap();
        assert_eq!(release.version, "11.0.5");
        assert_eq!(release.asset_name, "ferestre-runtime-11.0.5.tar.xz");
        assert_eq!(
            release.artefact(),
            crate::signing::Artefact::new("ferestre-runtime-11.0.5.tar.xz", "11.0.5")
        );
        assert!(release.signature_url.is_some());

        for (tag, asset) in [
            // Another release's archive under this tag.
            ("runtime-11.0.5", "ferestre-runtime-11.0.4.tar.xz"),
            // Names that would leave the cache directory.
            ("runtime-11.0.5", "ferestre-runtime-11.0.5/../../x.tar.xz"),
            ("runtime-11.0.5", "ferestre-runtime-/../11.0.5.tar.xz"),
            // Versions that would leave the runtimes directory, or hide in it.
            ("runtime-..", "ferestre-runtime-...tar.xz"),
            ("runtime-../11", "ferestre-runtime-../11.tar.xz"),
            ("runtime-.11", "ferestre-runtime-.11.tar.xz"),
            ("runtime-", "ferestre-runtime-.tar.xz"),
            ("runtime-11/0", "ferestre-runtime-11/0.tar.xz"),
        ] {
            let error = latest_release(&feed(tag, &[asset]))
                .unwrap_err()
                .to_string();
            assert!(
                error.contains("not used") || error.contains("unsafe"),
                "{tag} {asset}: {error}"
            );
        }
        // An unusable newest release is an error, not a quiet fall back to
        // the one before it.
        let two = format!(
            "[{},{}]",
            feed("runtime-11.0.6", &["ferestre-runtime-11.0.6-hotfix.tar.xz"])
                .trim_matches(|c| c == '[' || c == ']'),
            feed("runtime-11.0.5", &["ferestre-runtime-11.0.5.tar.xz"])
                .trim_matches(|c| c == '[' || c == ']'),
        );
        assert!(latest_release(&two).is_err());
        // A signature under any other name is not this archive's.
        let release = latest_release(&feed(
            "runtime-11.0.5",
            &[
                "ferestre-runtime-11.0.5.tar.xz",
                "ferestre-runtime-11.0.5.minisig",
            ],
        ))
        .unwrap();
        assert_eq!(release.signature_url, None);
    }

    #[test]
    fn release_versions_compare_by_their_numbers() {
        use std::cmp::Ordering::*;
        assert_eq!(compare_versions("11.0.10", "11.0.9"), Greater);
        assert_eq!(compare_versions("11.0.20261018", "11.0.20261017"), Greater);
        assert_eq!(compare_versions("11.0.1-2", "11.0.1"), Greater);
        assert_eq!(compare_versions("10.9", "11.0"), Less);
        assert_eq!(compare_versions("11.0.1", "11.0.1"), Equal);
    }

    #[test]
    fn a_downgrade_is_found_against_the_installed_release_versions() {
        let root = TempDir::new("runtime-downgrade");
        for version in ["11.0.9", "11.0.10", ".11.0.99.installing-1", "12.0.0"] {
            let dir = root.path().join(version);
            std::fs::create_dir_all(&dir).unwrap();
            if version != "12.0.0" {
                // 12.0.0 is a directory a download left, not a runtime.
                std::fs::write(dir.join("proton"), "#!/bin/sh\n").unwrap();
            }
        }
        assert_eq!(
            newer_installed(root.path(), "11.0.2").as_deref(),
            Some("11.0.10")
        );
        assert_eq!(newer_installed(root.path(), "11.0.10"), None);
        assert_eq!(newer_installed(root.path(), "11.0.11"), None);
        assert_eq!(newer_installed(&root.path().join("none"), "1"), None);
    }

    // --- assessment ----------------------------------------------------------

    #[test]
    fn an_unsatisfiable_recipe_names_the_capability_and_its_symptom() {
        let recipe = Recipe::parse(RECIPE).unwrap();
        let registry = Registry::parse(REGISTRY).unwrap();
        // A runtime that publishes its list, and does not have the GameInput
        // patch: the one case where a refusal is a fact rather than a doubt.
        let dir = fake_runtime("gap", true, true);
        dir.write(MANIFEST_PATH, r#"["loader.memfd-main-image"]"#);
        let rt = InstalledRuntime::at(dir.path()).unwrap();

        let a = assess(&recipe, &rt, Some(&registry));
        assert!(!a.is_satisfied());
        assert_eq!(a.matched.missing_required, names(&["gameinput.v2"]));
        assert!(
            a.explanation.contains("1 required capability is missing"),
            "counted in English: {}",
            a.explanation
        );
        assert!(a.explanation.contains("gameinput.v2"), "{}", a.explanation);
        assert!(
            a.explanation
                .contains("GameInput Runtime could not be loaded"),
            "the symptom is the point of the message: {}",
            a.explanation
        );
        assert!(a.explanation.contains("Example Title"), "{}", a.explanation);
    }

    #[test]
    fn a_missing_optional_capability_is_reported_but_does_not_block() {
        let recipe = Recipe::parse(RECIPE).unwrap();
        let registry = Registry::parse(REGISTRY).unwrap();
        let dir = fake_runtime("optional", true, false);
        dir.write(
            MANIFEST_PATH,
            r#"["loader.memfd-main-image", "gameinput.v2"]"#,
        );
        let rt = InstalledRuntime::at(dir.path()).unwrap();

        let a = assess(&recipe, &rt, Some(&registry));
        assert!(a.is_satisfied());
        assert!(a.explanation.contains("can start"), "{}", a.explanation);
        assert!(
            a.explanation.contains("optional, missing"),
            "{}",
            a.explanation
        );
        assert!(
            a.explanation.contains("winhttp.websocket-close-timeout"),
            "{}",
            a.explanation
        );
        // Wrapped prose in the registry must not arrive as a broken line.
        assert!(
            a.explanation.contains("shutdown or sign-out hangs"),
            "{}",
            a.explanation
        );
    }

    #[test]
    fn a_probed_runtime_says_the_answer_was_probed() {
        // Otherwise a refusal reads as proof the build lacks something, when
        // all it proves is that the build does not say.
        let recipe = Recipe::parse(RECIPE).unwrap();
        let dir = fake_runtime("caveat", true, true);
        let rt = InstalledRuntime::at(dir.path()).unwrap();

        let a = assess(&recipe, &rt, None);
        assert_eq!(a.source, CapabilitySource::Probed);
        assert!(a.explanation.contains("probed"), "{}", a.explanation);
        // "may not", not "will not": the build may well have it and not say so.
        assert!(a.explanation.contains("may not start"), "{}", a.explanation);
        assert!(
            !a.explanation.contains("will not start"),
            "{}",
            a.explanation
        );
        assert!(a.explanation.contains(MANIFEST_PATH), "{}", a.explanation);
        // No registry: still names what is missing, just without the symptom.
        assert!(a.explanation.contains("gameinput.v2"), "{}", a.explanation);
        assert!(!a.explanation.contains("symptom:"), "{}", a.explanation);
    }

    #[test]
    fn a_runtime_that_provides_everything_says_so_plainly() {
        let recipe = Recipe::parse(RECIPE).unwrap();
        let dir = fake_runtime("complete", true, false);
        dir.write(
            MANIFEST_PATH,
            r#"["loader.memfd-main-image", "gameinput.v2", "winhttp.websocket-close-timeout"]"#,
        );
        let rt = InstalledRuntime::at(dir.path()).unwrap();

        let a = assess(&recipe, &rt, None);
        assert!(a.is_satisfied());
        assert!(a.matched.missing_wanted.is_empty());
        assert!(
            a.explanation.contains("provides everything"),
            "{}",
            a.explanation
        );
    }

    #[test]
    fn the_repositorys_capability_registry_parses() {
        // The registry is the vocabulary recipes are written in; if it and this
        // reader drift apart, every explanation silently loses its symptoms.
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../titles/capabilities.toml");
        if !path.exists() {
            return; // packaged crate without the repository around it
        }
        let registry = Registry::load(&path).expect("registry should parse");
        assert!(!registry.is_empty());
        for name in XGAMERUNTIME_CAPABILITIES.iter().chain([&MEMFD_CAPABILITY]) {
            let entry = registry
                .get(name)
                .unwrap_or_else(|| panic!("{name} is probed for but not in capabilities.toml"));
            assert!(
                entry.symptom_if_missing.is_some(),
                "{name} has no symptom-if-missing, so a refusal cannot explain itself"
            );
        }
    }

    // --- Steam's own Protons ---------------------------------------------------

    #[test]
    fn steam_protons_are_named_as_steam_names_them() {
        for (dir, name) in [
            ("Proton 9.0 (Beta)", Some("proton_9")),
            ("Proton 10.0", Some("proton_10")),
            ("Proton 6.3", Some("proton_63")),
            ("Proton 5.13", Some("proton_513")),
            ("Proton 5.0", Some("proton_5")),
            ("Proton - Experimental", Some("proton_experimental")),
            ("Proton Hotfix", Some("proton_hotfix")),
            ("Proton EasyAntiCheat Runtime", None),
        ] {
            assert_eq!(steam_proton_name(dir).as_deref(), name, "{dir}");
        }
    }

    fn local_test_recipe() -> Recipe {
        Recipe::parse(
            "schema = 1\n[title]\nproduct-id = \"LOCAL-T\"\nname = \"T\"\n\
             slug = \"local-t\"\nkind = \"local\"\n[install]\ndir = \"/drive/T\"\n\
             [launch]\nexecutable = \"T.exe\"\n[status]\nstate = \"untested\"\n\
             summary = \"Added by hand\"\n",
        )
        .unwrap()
    }

    #[test]
    fn external_protons_are_offered_to_local_games_only() {
        let home = tempfile::tempdir().unwrap();
        let steam = home.path().join(".local/share/Steam");
        let ge = steam.join("compatibilitytools.d/GE-Proton10-25");
        std::fs::create_dir_all(&ge).unwrap();
        std::fs::write(ge.join("proton"), "#!/usr/bin/env python3\n").unwrap();
        std::fs::write(
            ge.join("compatibilitytool.vdf"),
            "\"compatibilitytools\"\n{\n  \"compat_tools\"\n  {\n    \"GE-Proton10-25\"\n    {\n      \
             \"install_path\" \".\"\n      \"display_name\" \"GE-Proton10-25\"\n      \
             \"from_oslist\" \"windows\"\n      \"to_oslist\" \"linux\"\n    }\n  }\n}\n",
        )
        .unwrap();
        let valve = steam.join("steamapps/common/Proton 9.0");
        std::fs::create_dir_all(&valve).unwrap();
        std::fs::write(valve.join("proton"), "#!/usr/bin/env python3\n").unwrap();
        std::fs::write(valve.join("toolmanifest.vdf"), "\"manifest\" { }\n").unwrap();
        // Not a tool: no toolmanifest.vdf.
        let half = steam.join("steamapps/common/Proton 8.0");
        std::fs::create_dir_all(&half).unwrap();
        std::fs::write(half.join("proton"), "").unwrap();

        let paths =
            Paths::resolve(&Env::from_map([("HOME", home.path().to_str().unwrap())])).unwrap();
        let managed = paths.runtimes_dir().join("11.0.20261122.1");
        std::fs::create_dir_all(&managed).unwrap();
        std::fs::write(managed.join("proton"), "#!/usr/bin/env python3\n").unwrap();

        let tools = steam_tools(&paths);
        let named: Vec<_> = tools.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(named, ["GE-Proton10-25", "proton_9"]);
        assert_eq!(
            steam_tool(&tools, "ge-proton10-25").map(|t| &t.dir),
            Some(&ge)
        );
        assert_eq!(steam_tool(&tools, "proton_9").map(|t| &t.dir), Some(&valve));
        // `install_path "."` names the folder itself, as it is written down.
        assert_eq!(tools[0].dir.to_str(), ge.to_str());
        assert!(steam_tool(&tools, "proton_8").is_none());

        let local = local_test_recipe();
        let xbox = Recipe::parse(RECIPE).unwrap();
        let everything = all(&paths);
        assert_eq!(everything.len(), 1);
        let for_local = for_recipe(&paths, &local);
        let local_paths: Vec<_> = for_local.iter().map(|r| r.path.clone()).collect();
        assert_eq!(local_paths, [managed.clone(), ge.clone(), valve.clone()]);
        let for_xbox = for_recipe(&paths, &xbox);
        assert_eq!(for_xbox, everything);

        assert!(choose(&xbox, &for_recipe(&paths, &xbox), Some(&ge), None).is_err());
        let chosen = choose(&local, &for_local, Some(&ge), None).unwrap();
        assert_eq!(chosen.runtime.path, ge);
    }
}
