//! Games the Epic Games Launcher installed, played through that launcher.
//!
//! Epic's native Linux launcher (`com.epicgames.eglv2`, an alpha in 2026)
//! installs Windows games under a folder of the user's choosing and runs each
//! in a Wine prefix of its own, with a GE-Proton it downloads. Fortnite and
//! other games need its sign-in and its anti-cheat, so Ferestre never starts
//! the program itself: such a game is a local game whose recipe has
//! `[launch] epic-app`, and Play opens
//! `com.epicgames.launcher://apps/<namespace>:<item>:<app>?action=launch`,
//! the link the launcher's own desktop shortcuts use.
//!
//! What is installed comes from `installations.jsonl` in the launcher's data
//! folder: a header line, then one JSON line per change to an installation.
//! The last line for an `installationId` is its state, and one with
//! `"deleted": true` means it was uninstalled. Names come from the
//! launcher's catalog cache, and artwork from the image URLs in it. Nothing
//! in the launcher's folder is written.
//!
//! The format belongs to an alpha and may change. Lines this cannot read are
//! skipped, so a change shows up as games not being found, never as an error
//! that blocks the rest of the library.

use crate::local;
use crate::paths::Paths;
use crate::recipe::{Recipe, TitleKind};
use crate::steam::ArtworkFiles;
use crate::steam_import::{Candidate, ImportStatus, RuntimeFound};
use anyhow::{Context, Result};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Overrides where the launcher's data folder is looked for. For tests, and
/// for a launcher run with another `XDG_DATA_HOME`.
pub const DIR_ENV: &str = "FERESTRE_EPIC_DIR";

const SUMMARY: &str = "Installed by the Epic Games Launcher; Play starts it through the launcher";

/// The launcher's data folder: `$FERESTRE_EPIC_DIR`, else
/// `$XDG_DATA_HOME/com.epicgames.eglv2` (default `~/.local/share`).
pub fn data_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os(DIR_ENV).filter(|d| !d.is_empty()) {
        return Some(dir.into());
    }
    let data = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|h| !h.is_empty())
                .map(|h| PathBuf::from(h).join(".local/share"))
        })?;
    Some(data.join("com.epicgames.eglv2"))
}

/// One installed game.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct App {
    pub namespace: String,
    pub item_id: String,
    /// Epic's app name ("Fortnite", "Sugar" for Rocket League).
    pub app_name: String,
    /// The catalog's title, or the app name when the catalog has none.
    pub name: String,
    pub dir: PathBuf,
    /// The program the launcher starts, relative to `dir` with `/`.
    pub launch_executable: String,
    /// `compat/compatdata/<app name>`: the launcher's Wine prefix for it, once
    /// the game has been started.
    pub compatdata: PathBuf,
}

impl App {
    /// `<namespace>:<item>:<app name>`, as `[launch] epic-app` holds it.
    pub fn epic_app(&self) -> String {
        format!("{}:{}:{}", self.namespace, self.item_id, self.app_name)
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Line {
    installation_id: Option<String>,
    #[serde(default)]
    deleted: bool,
    #[serde(default)]
    complete: bool,
    dir: Option<PathBuf>,
    platform: Option<String>,
    namespace: Option<String>,
    item_id: Option<String>,
    artifact_id: Option<String>,
    launch_executable: Option<String>,
}

/// Every complete Windows installation the launcher lists, by name. A game
/// whose folder is gone (a drive not mounted) is left out.
pub fn installed(data_dir: &Path) -> Vec<App> {
    let Ok(text) = std::fs::read_to_string(data_dir.join("installations.jsonl")) else {
        return Vec::new();
    };
    let mut latest: BTreeMap<String, Line> = BTreeMap::new();
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let Ok(line) = serde_json::from_str::<Line>(line) else {
            continue;
        };
        // The header has no installation id.
        let Some(id) = line.installation_id.clone() else {
            continue;
        };
        if line.deleted {
            latest.remove(&id);
        } else {
            latest.insert(id, line);
        }
    }
    let titles = catalog_titles(data_dir);
    let mut apps: Vec<App> = latest
        .into_values()
        .filter(|l| l.complete)
        .filter(|l| l.platform.as_deref().is_none_or(|p| p == "Windows"))
        .filter_map(|l| {
            let namespace = l.namespace?;
            let item_id = l.item_id?;
            let app_name = l.artifact_id?;
            let dir = l.dir.filter(|d| d.is_absolute() && d.is_dir())?;
            let launch_executable = l
                .launch_executable
                .filter(|e| !e.is_empty())?
                .replace('\\', "/");
            let app = App {
                name: titles
                    .get(&item_id)
                    .cloned()
                    .unwrap_or_else(|| app_name.clone()),
                compatdata: data_dir.join("compat/compatdata").join(&app_name),
                namespace,
                item_id,
                app_name,
                dir,
                launch_executable,
            };
            crate::recipe::is_epic_app(&app.epic_app()).then_some(app)
        })
        .collect();
    apps.sort_by(|a, b| a.name.cmp(&b.name));
    apps.dedup_by(|a, b| a.epic_app() == b.epic_app());
    apps
}

/// The catalog cache's titles, by catalog item id.
fn catalog_titles(data_dir: &Path) -> BTreeMap<String, String> {
    catalog_items(data_dir)
        .into_iter()
        .filter_map(|(id, item)| Some((id, item.title?)))
        .collect()
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CatalogItem {
    title: Option<String>,
    #[serde(default)]
    key_images: Vec<KeyImage>,
}

#[derive(Debug, Deserialize)]
struct KeyImage {
    #[serde(rename = "type")]
    kind: String,
    url: String,
}

fn catalog_items(data_dir: &Path) -> BTreeMap<String, CatalogItem> {
    #[derive(Deserialize)]
    struct Cache {
        #[serde(default)]
        items: BTreeMap<String, Entry>,
    }
    #[derive(Deserialize)]
    struct Entry {
        item: Option<CatalogItem>,
    }
    let path = data_dir.join("cache/prod/catalog-cache.json");
    std::fs::read(&path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Cache>(&bytes).ok())
        .map(|cache| {
            cache
                .items
                .into_iter()
                .filter_map(|(id, e)| Some((id, e.item?)))
                .collect()
        })
        .unwrap_or_default()
}

/// The link that asks the launcher to start `epic_app`.
pub fn launch_url(epic_app: &str) -> String {
    format!("com.epicgames.launcher://apps/{epic_app}?action=launch")
}

/// The program and arguments that ask the launcher to start a game: the
/// desktop opens the link with whichever launcher registered it, the AUR
/// package's or the AppImage's.
pub fn launch_command(epic_app: &str) -> (String, Vec<String>) {
    ("xdg-open".into(), vec![launch_url(epic_app)])
}

/// The id of a game the Epic Games Launcher installed: `LOCAL-EPIC-` and its
/// app name, uppercased, with anything but letters and digits as `-`.
pub fn local_id(app_name: &str) -> String {
    let mut slug: String = app_name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_uppercase()
            } else {
                '-'
            }
        })
        .collect();
    slug.truncate(64 - local::ID_PREFIX.len() - "EPIC-".len());
    format!("{}EPIC-{}", local::ID_PREFIX, slug.trim_matches('-'))
}

/// What importing the launcher's games would do, as the Steam import
/// describes it, so the same apply step and dialogs take both. Artwork is
/// downloaded into Ferestre's cache here; a picture that fails is left out.
pub fn plan(paths: &Paths, data_dir: &Path) -> Result<Vec<Candidate>> {
    let user_titles = paths.user_titles_dir();
    let images = catalog_items(data_dir);
    let mut candidates = Vec::new();
    for app in installed(data_dir) {
        let id = local_id(&app.app_name);
        let mut candidate = Candidate {
            id: id.clone(),
            app_id: 0,
            name: app.name.clone(),
            user: String::new(),
            status: ImportStatus::New,
            recipe: None,
            runtime: RuntimeFound::Unset,
            artwork: ArtworkFiles::default(),
            anticheat: Vec::new(),
            warnings: Vec::new(),
        };
        if !local::is_local_id(&id) {
            candidate.status = ImportStatus::Skipped(format!("no usable id for {}", app.app_name));
            candidates.push(candidate);
            continue;
        }
        // Where neural rendering would go: the program that renders, which
        // for Unreal games is not the bootstrapper the launcher starts.
        let executable = crate::steam_games::main_executable(&app.dir)
            .unwrap_or_else(|| app.launch_executable.clone());
        let mut recipe = Recipe::blank(&id, &app.name);
        recipe.title.kind = TitleKind::Local;
        recipe.title.slug = id.to_ascii_lowercase();
        recipe.install.dir = Some(app.dir.display().to_string());
        recipe.install.prefix = Some(app.compatdata.display().to_string());
        recipe.launch.executable = executable.clone();
        recipe.launch.epic_app = Some(app.epic_app());
        recipe.status.summary = SUMMARY.into();
        if let Err(e) = recipe.to_toml().and_then(|text| Recipe::parse(&text)) {
            candidate.status = ImportStatus::Skipped(format!("{e}"));
            candidates.push(candidate);
            continue;
        }
        if user_titles.join(format!("{id}.toml")).exists() {
            candidate.status = ImportStatus::Kept;
        } else if let Some(item) = images.get(&app.item_id) {
            candidate.artwork = download_artwork(paths, &id, item);
        }
        // No anti-cheat caution: the launcher starts the game with the
        // anti-cheat support Epic ships for it, which is the point of
        // starting it there.
        candidate.recipe = Some(recipe);
        candidates.push(candidate);
    }
    Ok(candidates)
}

/// The catalog's pictures, fetched into `<cache>/epic-art/<id>/`.
fn download_artwork(paths: &Paths, id: &str, item: &CatalogItem) -> ArtworkFiles {
    let dir = paths.cache_dir().join("epic-art").join(id);
    let url = |kinds: &[&str]| {
        kinds.iter().find_map(|kind| {
            item.key_images
                .iter()
                .find(|i| i.kind == *kind && i.url.starts_with("https://"))
                .map(|i| i.url.clone())
        })
    };
    let fetch = |slot: &str, kinds: &[&str]| -> Option<PathBuf> {
        let url = url(kinds)?;
        fetch_image(&url, &dir, slot).ok()
    };
    ArtworkFiles {
        portrait: fetch("portrait", &["DieselGameBoxTall", "OfferImageTall"]),
        landscape: fetch("landscape", &["DieselGameBox", "OfferImageWide"]),
        hero: fetch("hero", &["DieselGameBox", "OfferImageWide"]),
        logo: fetch("logo", &["DieselGameBoxLogo"]),
        icon: fetch("icon", &["AndroidIcon", "Thumbnail"]),
    }
}

/// Download `url` as `<dir>/<slot>.png` or `.jpg`, by what the bytes are.
fn fetch_image(url: &str, dir: &Path, slot: &str) -> Result<PathBuf> {
    for ext in ["png", "jpg"] {
        let done = dir.join(format!("{slot}.{ext}"));
        if done.is_file() {
            return Ok(done);
        }
    }
    let part = dir.join(format!("{slot}.download"));
    crate::http::download(url, &part).with_context(|| format!("downloading {url}"))?;
    let head = std::fs::read(&part).map(|b| b.into_iter().take(8).collect::<Vec<u8>>())?;
    let ext = if head.starts_with(b"\x89PNG") {
        "png"
    } else if head.starts_with(&[0xff, 0xd8, 0xff]) {
        "jpg"
    } else {
        let _ = std::fs::remove_file(&part);
        anyhow::bail!("{url} is not a PNG or JPEG");
    };
    let done = dir.join(format!("{slot}.{ext}"));
    std::fs::rename(&part, &done)?;
    Ok(done)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FORTNITE: &str = "fn:4fe75bbc5a674f4f9b356b5c90567da5:Fortnite";

    /// A launcher data folder with Rocket League installed, Fortnite
    /// reinstalled under a new installation id, VALORANT uninstalled and an
    /// install still downloading.
    fn launcher(root: &Path) -> PathBuf {
        let data = root.join("com.epicgames.eglv2");
        let games = root.join("Games");
        for game in ["rocketleague", "Fortnite", "VALORANT", "Half"] {
            std::fs::create_dir_all(games.join(game)).unwrap();
        }
        let line = |id: &str,
                    complete: bool,
                    dir: &str,
                    ns: &str,
                    item: &str,
                    app: &str,
                    exe: &str| {
            format!(
                "{{\"installationId\":\"{id}\",\"complete\":{complete},\"dir\":\"{}\",\"platform\":\"Windows\",\
                 \"namespace\":\"{ns}\",\"itemId\":\"{item}\",\"artifactId\":\"{app}\",\"tags\":[\"\"],\
                 \"launchCommand\":\"\",\"launchExecutable\":\"{exe}\",\"writtenAt\":\"2026-12-15T21:06:13Z\"}}\n",
                games.join(dir).display()
            )
        };
        let mut text =
            String::from("{\"version\":1,\"writtenAt\":\"2026-12-12T11:51:11Z\",\"entries\":3}\n");
        text += &line(
            "E2E1", false, "VALORANT", "cbd5", "d1ae", "602eb4", "Live.exe",
        );
        text += &line(
            "E2E1", true, "VALORANT", "cbd5", "d1ae", "602eb4", "Live.exe",
        );
        text += "{\"installationId\":\"E2E1\",\"deleted\":true,\"writtenAt\":\"2026-12-12T12:00:00Z\"}\n";
        text += &line(
            "3671",
            true,
            "rocketleague",
            "9773aa1aa54f4f7b80e44bef04986cea",
            "530145df28a24424923f5828cc9031a1",
            "Sugar",
            "Binaries/Win64/Launcher.exe",
        );
        text += &line(
            "4D60",
            true,
            "Fortnite",
            "fn",
            "4fe75bbc5a674f4f9b356b5c90567da5",
            "Fortnite",
            "FortniteGame/Binaries/Win64/FortniteBootstrapper.exe",
        );
        text += "{\"installationId\":\"4D60\",\"deleted\":true}\n";
        text += &line(
            "1E63",
            true,
            "Fortnite",
            "fn",
            "4fe75bbc5a674f4f9b356b5c90567da5",
            "Fortnite",
            "FortniteGame/Binaries/Win64/FortniteBootstrapper.exe",
        );
        text += &line("HALF", false, "Half", "ns", "item", "Half", "Half.exe");
        text += "not json at all\n";
        std::fs::create_dir_all(data.join("cache/prod")).unwrap();
        std::fs::write(data.join("installations.jsonl"), text).unwrap();
        std::fs::write(
            data.join("cache/prod/catalog-cache.json"),
            r#"{"schemaVersion":1,"locale":"en-US","items":{
                "530145df28a24424923f5828cc9031a1":{"item":{"title":"Rocket League®","keyImages":[]},"cachedAt":0},
                "4fe75bbc5a674f4f9b356b5c90567da5":{"item":{"title":"Fortnite","keyImages":[{"type":"DieselGameBoxTall","url":"http://insecure.example/x.png"}]}}}}"#,
        )
        .unwrap();
        data
    }

    #[test]
    fn the_last_line_of_each_installation_wins_and_deleted_ones_go() {
        let root = tempfile::tempdir().unwrap();
        let data = launcher(root.path());
        let apps = installed(&data);
        let names: Vec<_> = apps.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["Fortnite", "Rocket League®"]);
        let fortnite = &apps[0];
        assert_eq!(fortnite.epic_app(), FORTNITE);
        assert_eq!(
            fortnite.launch_executable,
            "FortniteGame/Binaries/Win64/FortniteBootstrapper.exe"
        );
        assert_eq!(fortnite.compatdata, data.join("compat/compatdata/Fortnite"));
        assert_eq!(apps[1].app_name, "Sugar");
    }

    #[test]
    fn a_missing_or_foreign_launcher_folder_finds_nothing() {
        let root = tempfile::tempdir().unwrap();
        assert!(installed(root.path()).is_empty());
        std::fs::write(root.path().join("installations.jsonl"), "garbage\n{}\n").unwrap();
        assert!(installed(root.path()).is_empty());
    }

    #[test]
    fn a_game_whose_folder_is_gone_is_left_out() {
        let root = tempfile::tempdir().unwrap();
        let data = launcher(root.path());
        std::fs::remove_dir_all(root.path().join("Games/rocketleague")).unwrap();
        let names: Vec<_> = installed(&data).into_iter().map(|a| a.app_name).collect();
        assert_eq!(names, ["Fortnite"]);
    }

    #[test]
    fn ids_and_links() {
        assert_eq!(local_id("Fortnite"), "LOCAL-EPIC-FORTNITE");
        assert_eq!(
            local_id("602eb4abc8764c87b7f2607a1ef8c18e"),
            "LOCAL-EPIC-602EB4ABC8764C87B7F2607A1EF8C18E"
        );
        assert_eq!(local_id("Some_Game.v2"), "LOCAL-EPIC-SOME-GAME-V2");
        assert!(local::is_local_id(&local_id(&"x".repeat(200))));
        assert_eq!(
            launch_command(FORTNITE),
            (
                "xdg-open".to_string(),
                vec![format!(
                    "com.epicgames.launcher://apps/{FORTNITE}?action=launch"
                )]
            )
        );
    }

    #[test]
    fn plan_writes_recipes_epic_starts_and_apply_keeps_them() {
        let root = tempfile::tempdir().unwrap();
        let data = launcher(root.path());
        let rl = root.path().join("Games/rocketleague/Binaries/Win64");
        std::fs::create_dir_all(&rl).unwrap();
        std::fs::write(rl.join("Launcher.exe"), b"MZ").unwrap();
        std::fs::write(rl.join("RocketLeague.exe"), vec![0u8; 4096]).unwrap();
        let home = root.path().join("home");
        let paths = crate::paths::Paths::resolve(&crate::paths::Env::from_map([(
            "HOME",
            home.to_str().unwrap(),
        )]))
        .unwrap();

        let candidates = plan(&paths, &data).unwrap();
        assert_eq!(candidates.len(), 2);
        let rocket = candidates
            .iter()
            .find(|c| c.id == "LOCAL-EPIC-SUGAR")
            .unwrap();
        assert_eq!(rocket.status, ImportStatus::New);
        let recipe = rocket.recipe.as_ref().unwrap();
        assert_eq!(
            recipe.launch.epic_app.as_deref(),
            Some("9773aa1aa54f4f7b80e44bef04986cea:530145df28a24424923f5828cc9031a1:Sugar")
        );
        // Neural rendering goes beside the program that renders, not the launcher stub.
        assert_eq!(recipe.launch.executable, "Binaries/Win64/RocketLeague.exe");
        assert_eq!(recipe.title.name, "Rocket League®");
        // An http:// picture is never fetched.
        let fortnite = candidates
            .iter()
            .find(|c| c.id == "LOCAL-EPIC-FORTNITE")
            .unwrap();
        assert!(fortnite.artwork.portrait.is_none());

        let report = crate::steam_import::apply(&paths, &candidates).unwrap();
        assert_eq!(report.added.len(), 2);
        let again = plan(&paths, &data).unwrap();
        assert!(again.iter().all(|c| c.status == ImportStatus::Kept));
        let saved =
            std::fs::read_to_string(paths.user_titles_dir().join("LOCAL-EPIC-FORTNITE.toml"))
                .unwrap();
        assert!(
            saved.contains(&format!("epic-app = \"{FORTNITE}\"")),
            "{saved}"
        );
        Recipe::parse(&saved).unwrap();
    }
}
