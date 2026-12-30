//! The titles played last: the sidebar's "Recently played", and the same list
//! in the in-game bar.
//!
//! Which titles are on it, their order and what each one's line says is
//! decided here, by [`choose`] and [`State::of`]. The window asks with the rows
//! it has. The bar has none, so [`recent`] reads what Ferestre has saved.

use crate::access::{AccessIndex, Ownership};
use crate::catalog::{Cache, Product};
use crate::install;
use crate::paths::Paths;
use crate::recipe::{Recipe, TitleState};
use crate::suspend::Games;
use crate::transfers::{Queue, Status};
use crate::{accounts, gamepass, library, local, running, updates};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// How many titles the list shows. More only when more than that run or are
/// suspended.
pub const LIMIT: usize = 10;

/// One title of the list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Recent {
    /// Upper case.
    pub product_id: String,
    pub name: String,
    /// A picture on disk, nearly always a portrait one.
    pub artwork: Option<PathBuf>,
    pub state: State,
}

/// What a title's line says.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum State {
    /// Nothing to say: it can be played.
    Ready,
    Starting,
    Running,
    Stopping,
    Suspended,
    /// The percentage, where that is known.
    Downloading(Option<u32>),
    Paused,
    Queued,
    Update,
    /// The Store account cannot play it.
    Unavailable,
    Issues,
    NotPlayable,
}

/// What is known about a title, for [`State::of`].
#[derive(Debug, Clone, Copy, Default)]
pub struct Known {
    /// How far a launch of it is, for whoever follows that.
    pub launch: Option<State>,
    /// What a download of it does.
    pub transfer: Option<State>,
    pub update: bool,
    pub running: bool,
    pub suspended: bool,
    pub unavailable: bool,
    /// How well it is known to run.
    pub tested: Option<TitleState>,
}

impl State {
    /// The most urgent thing there is to say.
    pub fn of(known: Known) -> State {
        if let Some(state) = known.launch.or(known.transfer) {
            return state;
        }
        match known.tested {
            _ if known.suspended => State::Suspended,
            _ if known.update => State::Update,
            _ if known.running => State::Running,
            _ if known.unavailable => State::Unavailable,
            Some(TitleState::PlayableWithIssues) => State::Issues,
            Some(TitleState::Menus | TitleState::Broken) => State::NotPlayable,
            _ => State::Ready,
        }
    }

    /// The words for it. None when there is nothing to say.
    pub fn label(self) -> Option<String> {
        let words = match self {
            State::Ready => return None,
            State::Downloading(Some(percent)) => return Some(format!("Downloading {percent}%")),
            State::Downloading(None) => "Downloading",
            State::Starting => "Starting",
            State::Running => "Running",
            State::Stopping => "Stopping",
            State::Suspended => "Suspended",
            State::Paused => "Paused",
            State::Queued => "Queued",
            // Not the cards' "Update available" badge: one name, one badge.
            State::Update => "Update ready",
            State::Unavailable => "Unavailable to this account",
            State::Issues => "Playable with issues",
            State::NotPlayable => "Not playable",
        };
        Some(words.into())
    }
}

/// A title's place in the list: a pinned one first, then the one played last,
/// then by name. A suspended one is always on the list, but at its usual place.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Place {
    pinned: Reverse<bool>,
    played: Reverse<Option<SystemTime>>,
    name: String,
    suspended: bool,
}

impl Place {
    /// None for a title that is not on the list: never played, and neither
    /// pinned nor suspended.
    pub fn new(
        pinned: bool,
        suspended: bool,
        played: Option<SystemTime>,
        name: &str,
    ) -> Option<Place> {
        (pinned || suspended || played.is_some()).then(|| Place {
            pinned: Reverse(pinned),
            played: Reverse(played),
            name: name.to_lowercase(),
            suspended,
        })
    }

    fn stays(&self) -> bool {
        self.pinned.0 || self.suspended
    }
}

/// The titles to show, in order. A pinned or a suspended one is never left out:
/// another one makes room for it.
pub fn choose<T>(mut titles: Vec<(Place, T)>, limit: usize) -> Vec<T> {
    titles.sort_by(|(a, _), (b, _)| a.cmp(b));
    let staying = titles.iter().filter(|(place, _)| place.stays()).count();
    let mut room = limit.saturating_sub(staying);
    titles.retain(|(place, _)| {
        let fits = place.stays() || room > 0;
        if !place.stays() {
            room = room.saturating_sub(1);
        }
        fits
    });
    titles.into_iter().map(|(_, title)| title).collect()
}

fn launches(state_dir: &Path) -> PathBuf {
    state_dir.join("launches")
}

/// When the title last wrote its launch log: when it was last played.
pub fn last_played(state_dir: &Path, product_id: &str) -> Option<SystemTime> {
    let log = launches(state_dir).join(format!("{}.stderr", product_id.to_ascii_uppercase()));
    std::fs::metadata(log).ok()?.modified().ok()
}

/// Every title with a launch log.
fn played(state_dir: &Path) -> Result<BTreeSet<String>> {
    let dir = launches(state_dir);
    let entries = match std::fs::read_dir(&dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeSet::new()),
        entries => entries.with_context(|| format!("reading {}", dir.display()))?,
    };
    Ok(entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            Some(name.strip_suffix(".stderr")?.to_ascii_uppercase())
        })
        .collect())
}

/// The list as the sidebar has it, from the files Ferestre keeps, with the
/// titles that run pinned and every suspended one. `running` are the product ids of launches the caller
/// knows of. Whatever else runs in a title's prefix is found here, except in
/// the real-path image view's namespaces.
///
/// It reads some hundreds of small files, so not for a thread that draws, and
/// asks nothing of the network. What only an open window knows is missing: the
/// percentage of a download, and a licence refused since the window opened.
pub fn recent(paths: &Paths, running: &[String], limit: usize) -> Result<Vec<Recent>> {
    let state_dir = paths.state_dir();
    let mut ids = played(state_dir)?;
    let running: BTreeSet<String> = running.iter().map(|id| id.to_ascii_uppercase()).collect();
    ids.extend(running.iter().cloned());
    // By id, with the name each was started under.
    let suspended: BTreeMap<String, String> = Games::of(paths)
        .suspended()
        .into_iter()
        .map(|game| {
            let id = game.record.product_id.to_ascii_uppercase();
            (id, game.record.name)
        })
        .collect();
    ids.extend(suspended.keys().cloned());
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let in_use = running::prefixes_in_use(Path::new("/proc"), running::own_uid());
    let files = Files::load(paths);
    let titles = ids
        .into_iter()
        .filter_map(|id| {
            let recipe = files.recipe(&id);
            let runs =
                running.contains(&id) || recipe.is_some_and(|r| runs_in_one_of(paths, r, &in_use));
            let own_name = suspended.get(&id);
            if !runs && own_name.is_none() && !files.is_installed(&id, recipe) {
                return None;
            }
            let mut name = files.name(&id, recipe);
            if let Some(own_name) = own_name.filter(|_| name == id) {
                name = own_name.clone();
            }
            let played = last_played(state_dir, &id);
            let place = Place::new(runs, own_name.is_some(), played, &name)?;
            Some((place, (id, name, runs)))
        })
        .collect();
    let chosen = choose(titles, limit);
    if chosen.is_empty() {
        return Ok(Vec::new());
    }
    let shared = Shared::load(&files, &chosen);
    Ok(chosen
        .into_iter()
        .map(|(id, name, runs)| Recent {
            artwork: files.artwork(&id),
            state: State::of(Known {
                launch: runs.then_some(State::Running),
                transfer: shared.transfer(&id),
                update: files.has_update(&id, &shared.private_state),
                running: runs,
                suspended: suspended.contains_key(&id),
                unavailable: shared.no_access.contains(&id),
                tested: files.tested(&id),
            }),
            name,
            product_id: id,
        })
        .collect())
}

/// Whether something runs in one of the title's prefixes, whoever's saves it
/// has.
fn runs_in_one_of(paths: &Paths, recipe: &Recipe, in_use: &[PathBuf]) -> bool {
    !in_use.is_empty()
        && paths.prefix_dir(recipe).is_ok_and(|base| {
            accounts::title_prefixes(&base)
                .iter()
                .map(|prefix| prefix.join("pfx"))
                .any(|pfx| in_use.iter().any(|used| running::same_dir(used, &pfx)))
        })
}

/// What says which titles there are.
struct Files<'a> {
    paths: &'a Paths,
    /// The packaged ones alone, and with the player's own on top.
    packaged: Vec<Recipe>,
    recipes: Vec<Recipe>,
    /// Finished installs by the id their package names.
    products: BTreeMap<String, PathBuf>,
    cache: Cache,
}

impl<'a> Files<'a> {
    fn load(paths: &'a Paths) -> Self {
        let recipes = |dirs: &[PathBuf]| Recipe::load_layered_report(dirs).0;
        Files {
            paths,
            packaged: paths
                .titles_dir()
                .map(|dir| recipes(&[dir.to_path_buf()]))
                .unwrap_or_default(),
            recipes: recipes(&paths.title_dirs()),
            products: install::products_in(paths.games_dir()),
            cache: paths.catalog_cache(),
        }
    }

    fn recipe(&self, id: &str) -> Option<&Recipe> {
        find(&self.recipes, id)
    }

    fn is_installed(&self, id: &str, recipe: Option<&Recipe>) -> bool {
        match recipe {
            Some(recipe) if recipe.is_local() => local::is_present(recipe),
            Some(recipe) => self
                .paths
                .install_dir(recipe)
                .is_ok_and(|dir| install::is_complete(&dir)),
            // A package this runtime cannot open is not listed as installed.
            None => {
                self.is_in_games(id)
                    && self.cache.get(id).and_then(|p| p.is_runnable_here()) != Some(false)
            }
        }
    }

    /// Whether the title is where the client puts it, or its package is in the
    /// games folder under another name.
    fn is_in_games(&self, id: &str) -> bool {
        self.products.contains_key(id)
            || install::is_complete(&self.paths.games_dir().join(id.to_ascii_lowercase()))
    }

    /// The Store's name for it, but for a local game, whose own is its recipe's.
    fn name(&self, id: &str, recipe: Option<&Recipe>) -> String {
        let own = recipe.map(|r| r.title.name.clone());
        match recipe {
            Some(recipe) if recipe.is_local() => own,
            _ => self.cache.get(id).map(|p| p.name).or(own),
        }
        .unwrap_or_else(|| id.to_string())
    }

    fn artwork(&self, id: &str) -> Option<PathBuf> {
        if local::is_local_id(id) {
            return local::artwork(self.paths, id).cover().cloned();
        }
        self.cache.cover_path(id).filter(|path| path.is_file())
    }

    fn has_update(&self, id: &str, private_state: &Path) -> bool {
        // Only a described title is offered one.
        if self.recipe(id).is_none_or(Recipe::is_local) {
            return false;
        }
        install::load(self.paths.state_dir(), id).is_some_and(|record| {
            let available = updates::available(private_state, [&record]);
            record.update_available(available.get(id).map(String::as_str)) == Some(true)
        })
    }

    /// An edited copy of a recipe keeps the state it was copied with, so the
    /// packaged one comes first.
    fn tested(&self, id: &str) -> Option<TitleState> {
        [&self.packaged, &self.recipes]
            .into_iter()
            .filter_map(|recipes| find(recipes, id))
            .map(|recipe| recipe.status.state)
            .find(|state| *state != TitleState::Untested)
    }
}

fn find<'a>(recipes: &'a [Recipe], id: &str) -> Option<&'a Recipe> {
    recipes
        .iter()
        .find(|r| r.title.product_id.eq_ignore_ascii_case(id))
}

/// A title's id, its name and whether it runs.
type Chosen = (String, String, bool);

/// What is looked up once for the titles that were chosen.
struct Shared {
    /// The selected Store account's part of the state folder.
    private_state: PathBuf,
    queue: Queue,
    /// Those of them that the Store account cannot play.
    no_access: BTreeSet<String>,
}

impl Shared {
    fn load(files: &Files, chosen: &[Chosen]) -> Self {
        let state_dir = files.paths.state_dir();
        let roles = accounts::load(files.paths.config_dir());
        let selection = roles.as_ref().ok().and_then(Option::as_ref);
        let private_state = accounts::private_state(state_dir, selection);
        // While the roles cannot be read, nobody knows whose library it is.
        let owned = roles
            .is_ok()
            .then(|| library::load_cache(&private_state))
            .flatten();
        Shared {
            queue: Queue::read(state_dir).unwrap_or_default(),
            no_access: owned
                .map(|owned| no_access(files, chosen, owned))
                .unwrap_or_default(),
            private_state,
        }
    }

    fn transfer(&self, id: &str) -> Option<State> {
        let job = self.queue.jobs.iter().find(|job| job.product_id == id)?;
        Some(transfer(job.status, || {
            running::window_is_open(Path::new("/proc"), running::own_uid())
        }))
    }
}

/// What a saved job says. Only a window downloads: one that ended without
/// stopping its download leaves that marked as running.
fn transfer(status: Status, window_is_open: impl FnOnce() -> bool) -> State {
    match status {
        Status::Running if window_is_open() => State::Downloading(None),
        _ => State::Queued,
    }
}

/// The Game Pass titles in the games folder that `owned` does not cover.
fn no_access(files: &Files, chosen: &[Chosen], owned: Vec<library::Entry>) -> BTreeSet<String> {
    let state_dir = files.paths.state_dir();
    let market = files.paths.market().0;
    let Some(listing) = gamepass::load_cache(state_dir, &market) else {
        return BTreeSet::new();
    };
    let listed = gamepass::complete_listing(&listing.product_ids, &listing.tiers);
    let held = gamepass::active(&owned);
    // A bundle among any of these may be what grants a title.
    let ids: Vec<String> = owned
        .iter()
        .filter(|entry| entry.is_title())
        .map(|entry| entry.product_id.clone())
        .chain(files.recipes.iter().map(|r| r.title.product_id.clone()))
        .chain(install::all(state_dir).into_iter().map(|r| r.product_id))
        .chain(listed.iter().cloned())
        .collect();
    let catalog: BTreeMap<String, Product> = files
        .cache
        .split(&ids)
        .0
        .into_iter()
        .map(|product| (product.product_id.to_ascii_uppercase(), product))
        .collect();
    let owned = Ownership::Known(owned);
    let access = AccessIndex::new(&owned, &catalog, &listed);
    chosen
        .iter()
        .map(|(id, ..)| id)
        .filter(|id| {
            let source = access.source(id, &listing.tiers, &held);
            access.gap(id, source, &listing.tiers, &held).is_some() && files.is_in_games(id)
        })
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::Env;
    use std::time::Duration;

    const MINUTE: Duration = Duration::from_secs(60);

    struct Home {
        root: tempfile::TempDir,
        paths: Paths,
    }

    impl Home {
        fn new() -> Home {
            let root = tempfile::tempdir().unwrap();
            let dir = |name: &str| root.path().join(name).display().to_string();
            let env = Env::from_map([
                ("HOME", dir("home")),
                ("XODUS_GAMES_DIR", dir("games")),
                ("FERESTRE_TITLES", dir("titles")),
                ("XDG_STATE_HOME", dir("state")),
                ("XDG_CONFIG_HOME", dir("config")),
                ("XDG_CACHE_HOME", dir("cache")),
            ]);
            std::fs::create_dir_all(root.path().join("titles")).unwrap();
            let paths = Paths::resolve(&env).unwrap();
            Home { root, paths }
        }

        fn write(&self, path: impl AsRef<Path>, text: &str) -> PathBuf {
            let path = self.root.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, text).unwrap();
            path
        }

        fn state(&self, name: &str, text: &str) -> PathBuf {
            self.write(self.paths.state_dir().join(name), text)
        }

        /// A recipe and a finished install for it.
        fn install(&self, id: &str, name: &str, tested: &str) {
            let slug = id.to_ascii_lowercase();
            self.write(
                format!("titles/{id}.toml"),
                &format!(
                    "schema = 1\n[title]\nproduct-id = \"{id}\"\nname = \"{name}\"\n\
                     slug = \"{slug}\"\n[launch]\nexecutable = \"Game.exe\"\n\
                     [install]\ndir = \"{slug}\"\n\
                     [status]\nstate = \"{tested}\"\nsummary = \"s\"\n"
                ),
            );
            self.write(format!("games/{slug}/appxmanifest.xml"), "<Package/>");
        }

        fn played(&self, id: &str, ago: Duration) {
            let log = self.state(&format!("launches/{id}.stderr"), "");
            std::fs::File::options()
                .write(true)
                .open(log)
                .unwrap()
                .set_modified(SystemTime::now() - ago)
                .unwrap();
        }

        fn recent(&self, running: &[&str]) -> Vec<(String, State)> {
            let running: Vec<String> = running.iter().map(|id| id.to_string()).collect();
            recent(&self.paths, &running, LIMIT)
                .unwrap()
                .into_iter()
                .map(|title| (title.name, title.state))
                .collect()
        }
    }

    fn list(titles: &[(&str, State)]) -> Vec<(String, State)> {
        titles.iter().map(|(n, s)| (n.to_string(), *s)).collect()
    }

    #[test]
    fn the_pinned_come_first_then_the_last_played_and_none_that_runs_is_left_out() {
        let now = SystemTime::now();
        let title = |pinned, ago: Option<u32>, name: &'static str| {
            let played = ago.map(|ago| now - MINUTE * ago);
            Place::new(pinned, false, played, name).map(|place| (place, name))
        };
        let titles = || {
            [
                title(false, Some(3), "older"),
                title(false, Some(1), "Newer"),
                title(false, Some(3), "Also older"),
                title(false, None, "never played"),
                title(true, None, "runs, from Steam"),
                title(true, Some(9), "runs"),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
        };
        let all = ["runs", "runs, from Steam", "Newer", "Also older", "older"];
        assert_eq!(choose(titles(), 10), all);
        assert_eq!(choose(titles(), 3), all[..3]);
        assert_eq!(choose(titles(), 1), all[..2]);
    }

    #[test]
    fn a_suspended_title_is_never_left_out_and_keeps_its_place() {
        let now = SystemTime::now();
        let title = |suspended, ago: Option<u32>, name: &'static str| {
            let played = ago.map(|ago| now - MINUTE * ago);
            (Place::new(false, suspended, played, name).unwrap(), name)
        };
        let titles = || {
            vec![
                title(true, None, "never logged"),
                title(true, Some(8), "long ago"),
                title(false, Some(3), "third"),
                title(true, Some(2), "second"),
                title(false, Some(1), "first"),
            ]
        };
        let all = ["first", "second", "third", "long ago", "never logged"];
        assert_eq!(choose(titles(), 5), all);
        let without_third = ["first", "second", "long ago", "never logged"];
        assert_eq!(choose(titles(), 4), without_third);
        assert_eq!(choose(titles(), 1), without_third[1..]);
    }

    #[test]
    fn a_line_says_the_most_urgent_thing() {
        let everything = Known {
            launch: Some(State::Stopping),
            transfer: Some(State::Downloading(Some(40))),
            update: true,
            running: true,
            suspended: true,
            unavailable: true,
            tested: Some(TitleState::Broken),
        };
        let mut known = everything;
        let mut said = Vec::new();
        for less in [
            |k: &mut Known| k.launch = None,
            |k: &mut Known| k.transfer = None,
            |k: &mut Known| k.suspended = false,
            |k: &mut Known| k.update = false,
            |k: &mut Known| k.running = false,
            |k: &mut Known| k.unavailable = false,
            |k: &mut Known| k.tested = Some(TitleState::PlayableWithIssues),
            |k: &mut Known| k.tested = Some(TitleState::Untested),
        ] {
            said.push(State::of(known).label().unwrap());
            less(&mut known);
        }
        assert_eq!(
            said,
            [
                "Stopping",
                "Downloading 40%",
                "Suspended",
                "Update ready",
                "Running",
                "Unavailable to this account",
                "Not playable",
                "Playable with issues"
            ]
        );
        assert_eq!(State::of(known).label(), None);
    }

    #[test]
    fn nothing_played_is_an_empty_list() {
        let home = Home::new();
        assert_eq!(home.recent(&[]), []);
        home.install("9ZZRECENT001", "Never Played", "playable");
        assert_eq!(home.recent(&[]), []);
        // Played, and then uninstalled.
        home.played("9ZZRECENT002", MINUTE);
        assert_eq!(home.recent(&[]), []);
    }

    #[test]
    fn the_installed_titles_that_were_played_are_listed() {
        let home = Home::new();
        home.install("9ZZRECENT001", "First", "playable");
        home.install("9ZZRECENT002", "Second", "playable-with-issues");
        home.install("9ZZRECENT003", "Third", "menus");
        home.played("9ZZRECENT001", MINUTE * 3);
        home.played("9ZZRECENT002", MINUTE * 2);
        home.played("9ZZRECENT003", MINUTE);
        let ready = list(&[
            ("Third", State::NotPlayable),
            ("Second", State::Issues),
            ("First", State::Ready),
        ]);
        assert_eq!(home.recent(&[]), ready);
        assert_eq!(
            home.recent(&["9zzrecent001"]),
            list(&[
                ("First", State::Running),
                ("Third", State::NotPlayable),
                ("Second", State::Issues),
            ])
        );
        // An interrupted download is not a title to play.
        home.write(
            format!("games/9zzrecent003/{}", install::PARTIAL_CONTAINER),
            "",
        );
        assert_eq!(home.recent(&[]), ready[1..]);
        assert_eq!(recent(&home.paths, &[], 1).unwrap().len(), 1);
    }

    #[test]
    fn an_update_a_download_and_artwork_are_found_in_the_saved_files() {
        let home = Home::new();
        let id = "9ZZRECENT001";
        home.install(id, "Recipe Name", "playable");
        home.played(id, MINUTE);
        let only = || recent(&home.paths, &[], LIMIT).unwrap().remove(0);
        assert_eq!(only().artwork, None);
        let cache = home.paths.catalog_cache();
        let cover = cache.cover_path(id).unwrap();
        home.write(&cover, "png");
        let product = serde_json::json!({
            "product_id": id, "name": "Store Name", "has_packages": true,
            "has_pc_package": true, "package_format": "MSIXVC",
        });
        let product: Product = serde_json::from_value(product).unwrap();
        cache.put(&product).unwrap();
        assert_eq!(
            only(),
            Recent {
                product_id: id.into(),
                name: "Store Name".into(),
                artwork: Some(cover),
                state: State::Ready,
            }
        );

        let record = install::Record {
            product_id: id.into(),
            dir: home.root.path().join("games/9zzrecent001"),
            content_ids: Vec::new(),
            installed_at: None,
            package_version: Some("1".into()),
        };
        install::save(home.paths.state_dir(), &record).unwrap();
        updates::save(home.paths.state_dir(), &record, Some("2".into())).unwrap();
        assert_eq!(only().state, State::Update);

        let mut job = crate::transfers::Job::new(id, "Store Name", None, true);
        job.status = Status::Paused;
        let mut queue = Queue::default();
        queue.enqueue(job).unwrap();
        queue.save(home.paths.state_dir()).unwrap();
        assert_eq!(only().state, State::Queued);
    }

    #[test]
    fn a_title_downloads_only_while_a_window_is_open() {
        let running = |open| transfer(Status::Running, || open);
        assert_eq!(running(true), State::Downloading(None));
        assert_eq!(running(false), State::Queued);
        for waits in [Status::Pending, Status::Paused, Status::Failed] {
            assert_eq!(transfer(waits, || true), State::Queued);
        }
    }

    #[test]
    fn a_local_game_has_its_own_name_and_picture() {
        let home = Home::new();
        let exe = home.write("elsewhere/Game.exe", "");
        let recipe = local::add(
            &home.paths,
            &local::AddRequest {
                exe,
                name: Some("My Own Game".into()),
                ..Default::default()
            },
        )
        .unwrap();
        let id = recipe.title.product_id.to_ascii_uppercase();
        let art = home.paths.local_art_dir(&id).unwrap();
        let icon = home.write(art.join("icon.png"), "png");
        home.played(&id, MINUTE);
        let title = recent(&home.paths, &[], LIMIT).unwrap().remove(0);
        assert_eq!(title.name, "My Own Game");
        assert_eq!(title.artwork, Some(icon));
    }

    #[test]
    fn a_game_pass_title_without_the_subscription_says_so() {
        let home = Home::new();
        let id = "9ZZRECENT001";
        home.install(id, "On Game Pass", "playable");
        home.played(id, MINUTE);
        let state_dir = home.paths.state_dir();
        let market = home.paths.market().0;
        let tiers = gamepass::Tiers::default();
        gamepass::save_cache(state_dir, &market, &[id.into()], &tiers, None).unwrap();
        // Nobody asked the account yet, which says nothing about it.
        assert_eq!(home.recent(&[])[0].1, State::Ready);
        home.state("library.json", r#"{"items":[]}"#);
        assert_eq!(home.recent(&[])[0].1, State::Unavailable);
        let own = format!(
            r#"{{"items":[{{"productId":"{id}","productType":"Game","status":"Active"}}]}}"#
        );
        home.state("library.json", &own);
        assert_eq!(home.recent(&[])[0].1, State::Ready);
    }
}
