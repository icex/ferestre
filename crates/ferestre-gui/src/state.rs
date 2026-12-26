//! What the window has loaded, and how it loads more.
//!
//! Split from the widgets because the two have different lifetimes: a rebuild
//! throws away every row and builds new ones, and none of what was fetched
//! should go with them. Anything that cost a network round trip -- the account,
//! the library, the catalog, the icons -- lives here and survives a redraw.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use ferestre_core::account::Account;
use ferestre_core::accounts::{self, Profiles, Selection};
use ferestre_core::catalog::{self, Cache, Product};
use ferestre_core::gamepass;
use ferestre_core::install::{self, Record};
use ferestre_core::library;
use ferestre_core::paths::Paths;
use ferestre_core::recipe::Recipe;
use ferestre_core::runtime::{self, InstalledRuntime, Registry};

use crate::model::Ownership;

/// Icons are drawn at this size and fetched at it: the CDN resizes, so asking
/// for what will be shown turns a 1 MB download into 17 KB.
/// The gamerpic host serves only certain sizes; `account::supported_avatar_size`
/// is what guarantees this is one of them.
pub const AVATAR_PX: u32 = 64;
/// Which section of the window is showing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    Home,
    Library,
    GamePass,
    Installed,
    /// Installed games that did not come from the Xbox store: Steam and local.
    Elsewhere,
    Updates,
    Runtime,
    Downloads,
    /// Friends and chats of the Player.
    Friends,
}

impl Section {
    /// My Library's tabs.
    pub const LIBRARY_TABS: [Section; 5] = [
        Section::Installed,
        Section::Library,
        Section::Elsewhere,
        Section::Updates,
        Section::Downloads,
    ];

    /// The sidebar's row for it. My Library's tabs share one.
    pub fn nav(self) -> Section {
        match self {
            Section::Installed | Section::Elsewhere | Section::Updates | Section::Downloads => {
                Section::Library
            }
            section => section,
        }
    }

    /// What the sidebar's row for it opens: My Library starts on Installed.
    pub fn landing(self) -> Section {
        match self {
            Section::Library => Section::Installed,
            section => section,
        }
    }

    pub const NAV: [Section; 4] = [
        Section::Home,
        Section::GamePass,
        Section::Library,
        Section::Friends,
    ];

    pub const fn title(self) -> &'static str {
        match self {
            Section::Home => "Home",
            Section::Library => "My Library",
            Section::GamePass => "Game Pass",
            Section::Installed => "Installed",
            Section::Elsewhere => "Beyond Xbox",
            Section::Updates => "Updates",
            Section::Runtime => "Runtime",
            Section::Downloads => "Downloads",
            Section::Friends => "Friends",
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            Section::Home => "go-home-symbolic",
            Section::Library => "my-library-symbolic",
            Section::GamePass => "game-pass-symbolic",
            Section::Installed => "drive-harddisk-symbolic",
            Section::Elsewhere => "applications-games-symbolic",
            Section::Updates => "software-update-available-symbolic",
            Section::Runtime => "applications-engineering-symbolic",
            Section::Downloads => "folder-download-symbolic",
            Section::Friends => "system-users-symbolic",
        }
    }
}

pub struct Model {
    pub roles: Option<Selection>,
    /// Why `account-roles.json` could not be read, while it cannot. The rest
    /// of the window still works; what belongs to an account waits until the
    /// file is reset, because without it the window cannot tell whose it is.
    pub roles_error: Option<String>,
    pub profiles: Option<Profiles>,
    /// Titles whose licence the selected Store account was refused at launch
    /// this session, as uppercase product ids. Stronger than anything the
    /// collections listing implies, and cleared when the Store account changes.
    pub refused: BTreeSet<String>,
    pub paths: Option<Paths>,
    pub recipes: Vec<Recipe>,
    /// What the packaged recipes say of how titles run.
    pub reports: BTreeMap<String, crate::compat::Report>,
    /// The automatic default, used for compatibility rows.
    pub runtime: Option<InstalledRuntime>,
    /// Every runtime the person can choose from on this machine.
    pub runtimes: Vec<InstalledRuntime>,
    /// The runtimes a local game may use: `runtimes` and the Proton builds
    /// Steam has. Never offered to an Xbox title.
    pub local_runtimes: Vec<InstalledRuntime>,
    /// Anti-cheat files found in each local game's folder, by uppercase
    /// product id. Read once per load: it is a directory listing per game.
    pub anticheat: BTreeMap<String, Vec<ferestre_core::anticheat::Detection>>,
    /// The art Ferestre keeps for each local game, by uppercase product id.
    pub local_art: BTreeMap<String, ferestre_core::steam::ArtworkFiles>,
    pub registry: Option<Registry>,
    pub records: BTreeMap<String, Record>,
    pub disk_usage: BTreeMap<String, Option<u64>>,
    pub sizes_pending: BTreeSet<String>,
    pub size_generation: u64,
    /// Store product ids read from package metadata below `games_dir`, with
    /// the folder each is in. This is separate from records because a title
    /// can have been installed before Ferestre existed, or live in a
    /// human-named directory.
    pub installed_products: BTreeMap<String, PathBuf>,
    /// The launches of games that can be suspended, running or not.
    pub launches: Vec<ferestre_core::suspend::Game>,

    /// Fetched, not loaded: these survive a rebuild.
    pub ownership: Ownership,
    pub catalog: BTreeMap<String, Product>,
    pub icons: BTreeMap<String, PathBuf>,
    /// The version the service is offering per title. Nothing fills this yet --
    /// the anonymous catalog reports every version as "0" -- so every installed
    /// title reads "cannot be checked", which is true.
    pub available: BTreeMap<String, String>,
    pub account: Option<Account>,
    pub avatar: Option<PathBuf>,
    /// The PC Game Pass catalogue, as product ids, and the subscriptions this
    /// account actually holds. Separate on purpose: the catalogue is public and
    /// the entitlement is not, and a launcher that guesses the second from the
    /// first tells people they cannot install titles they can.
    pub gamepass: Vec<String>,
    /// The merchandised "All PC Games" ids within `gamepass`; the rest came
    /// from the tier feed and must be confirmed by the catalog to be listed.
    pub gamepass_merchandised: BTreeSet<String>,
    /// The most popular of them, in order. `None` when never asked.
    pub gamepass_popular: Option<Vec<String>>,
    pub subscriptions: Vec<&'static str>,
    pub entitlements_checked: bool,
    /// Which subscription tiers include which products. Joined against
    /// `subscriptions` to warn before a download that would be refused.
    pub tiers: gamepass::Tiers,

    /// Where the view is, which is state the widgets must not own -- a rebuild
    /// destroys them and the person's place in the list should survive it.
    pub section: Section,
    pub query: String,
    /// Whether to list titles whose package this runtime cannot open. Off by
    /// default because they are the overwhelming majority -- 95 of 102 on the
    /// development account -- and a list where the seven that work are buried
    /// among them is not a library, it is a haystack.
    pub show_unsupported: bool,

    pub problem: Option<String>,

    /// What the file system said about each install, remembered until
    /// [`Model::forget_probes`]. See [`Probes`].
    pub probes: RefCell<Probes>,
}

/// Answers about install folders, remembered between redraws.
///
/// Every redraw asked them all again: about 1400 `statx`, 156 opens and the
/// runtime choices file once per row for one Library page, on the GTK thread.
/// On a spun-down disk, NTFS or a network library each of those can stall.
/// None of them changes unless something installs, removes, moves, pauses or
/// launches a title, or the person changes files outside the window: the
/// window forgets them after each of its own tasks, when it is activated
/// again, once a minute, and with a fresh model after every reload.
#[derive(Default)]
pub struct Probes {
    complete: HashMap<PathBuf, bool>,
    has_entries: HashMap<PathBuf, bool>,
    is_dir: HashMap<PathBuf, bool>,
    /// By product id and the recorded folder, so a new record is a miss.
    game_dir: HashMap<(String, Option<PathBuf>), Option<PathBuf>>,
    version: HashMap<PathBuf, Option<String>>,
    executable: HashMap<PathBuf, Option<String>>,
    parent: HashMap<PathBuf, Option<String>>,
    runtime: HashMap<String, Option<PathBuf>>,
    runtime_note: HashMap<String, Option<String>>,
    engine: HashMap<(PathBuf, String), Option<ferestre_core::autofix::Profile>>,
    played: HashMap<String, Option<std::time::SystemTime>>,
}

/// Look `key` up in one of the [`Probes`] maps, computing it on a miss. The
/// borrow is not held while `compute` runs, so a probe may use another.
fn probe<K, V>(
    probes: &RefCell<Probes>,
    map: fn(&mut Probes) -> &mut HashMap<K, V>,
    key: &K,
    compute: impl FnOnce() -> V,
) -> V
where
    K: std::hash::Hash + Eq + Clone,
    V: Clone,
{
    if let Some(value) = map(&mut probes.borrow_mut()).get(key) {
        return value.clone();
    }
    let value = compute();
    map(&mut probes.borrow_mut()).insert(key.clone(), value.clone());
    value
}

impl Model {
    /// Ask the file system again from now on: something may have installed,
    /// moved, paused or removed a title, or written a launch log.
    pub fn forget_probes(&self) {
        *self.probes.borrow_mut() = Probes::default();
    }

    fn complete(&self, dir: &Path) -> bool {
        probe(
            &self.probes,
            |p| &mut p.complete,
            &dir.to_path_buf(),
            || install_complete(dir),
        )
    }

    fn is_dir(&self, dir: &Path) -> bool {
        probe(
            &self.probes,
            |p| &mut p.is_dir,
            &dir.to_path_buf(),
            || dir.is_dir(),
        )
    }

    /// The bundle whose content folder this title's install is, if any.
    pub fn content_parent(&self, product_id: &str) -> Option<String> {
        let dir = self.product_dir(product_id)?;
        probe(
            &self.probes,
            |p| &mut p.parent,
            &dir,
            || ferestre_core::related::parent(&dir),
        )
    }

    /// The engine in a title's install folder, as `autofix::detect` reads it.
    pub fn engine(&self, recipe: &Recipe, dir: &Path) -> Option<ferestre_core::autofix::Profile> {
        let key = (dir.to_path_buf(), recipe.launch.executable.clone());
        probe(
            &self.probes,
            |p| &mut p.engine,
            &key,
            || ferestre_core::autofix::detect(dir, &recipe.launch.executable),
        )
    }

    /// The runtime chosen for this title, or the default choice.
    pub fn requested_runtime(&self, product_id: &str) -> Option<PathBuf> {
        let paths = self.paths.as_ref()?;
        probe(
            &self.probes,
            |p| &mut p.runtime,
            &product_id.to_ascii_uppercase(),
            || runtime::requested(paths, product_id).ok().flatten(),
        )
    }

    /// When the title last wrote its launch log: when it was last played.
    pub fn last_played(&self, product_id: &str) -> Option<std::time::SystemTime> {
        let paths = self.paths.as_ref()?;
        let key = product_id.to_ascii_uppercase();
        probe(
            &self.probes,
            |p| &mut p.played,
            &key.clone(),
            || {
                std::fs::metadata(
                    paths
                        .state_dir()
                        .join("launches")
                        .join(format!("{key}.stderr")),
                )
                .ok()
                .and_then(|m| m.modified().ok())
            },
        )
    }

    /// Entitlements and the tier summary must change together.
    pub fn set_ownership(&mut self, entries: Vec<library::Entry>) {
        self.subscriptions = gamepass::active(&entries);
        self.ownership = Ownership::Known(entries);
        self.entitlements_checked = true;
    }

    /// Nobody is signed in any more. The listing goes with the account:
    /// leaving it on screen, or on disk for the next window, would show a
    /// library belonging to nobody, with buttons that all fail at the licence
    /// step.
    pub fn forget_account(&mut self) {
        self.account = None;
        self.avatar = None;
        self.ownership = Ownership::Unknown;
        self.subscriptions.clear();
        self.refused.clear();
        self.entitlements_checked = false;
        if let Some(state) = self.private_state_dir() {
            forget_saved_account(&state);
        }
        if let Some(cache) = self.account_cache_dir() {
            forget_saved_avatar(&cache);
        }
    }

    pub fn load() -> Self {
        Self::load_from(Paths::from_env())
    }

    /// [`Model::load`] from the given paths, so a test can load a temp root.
    pub(crate) fn load_from(paths: anyhow::Result<Paths>) -> Self {
        let mut problem = None;
        let paths = match paths {
            Ok(p) => Some(p),
            Err(e) => {
                problem = Some(format!("Cannot work out where things live: {e}"));
                None
            }
        };

        // An unreadable role file used to take the paths with it, which left
        // nothing working -- not even the Accounts dialog that could fix it.
        // Only what belongs to an account waits for it now.
        let mut roles_error = None;
        let roles = match paths
            .as_ref()
            .map(|p| accounts::load(p.config_dir()))
            .transpose()
        {
            Ok(roles) => roles.flatten(),
            Err(error) => {
                roles_error = Some(format!("{error:#}"));
                problem = Some(format!(
                    "Account roles could not be read ({error:#}). Reset them to choose the \
                     Store and Player accounts again."
                ));
                None
            }
        };
        let account_scoped = roles_error.is_none();
        let private_state = paths
            .as_ref()
            .map(|p| accounts::private_state(p.state_dir(), roles.as_ref()));
        let account_cache = paths
            .as_ref()
            .map(|p| accounts::private_state(p.cache_dir(), roles.as_ref()));
        let (recipes, skipped) = paths
            .as_ref()
            .map(|p| load_recipes(&p.title_dirs()))
            .unwrap_or_default();
        let reports = paths
            .as_ref()
            .and_then(Paths::titles_dir)
            .map(|dir| crate::compat::packaged(&load_recipes(&[dir.to_path_buf()]).0))
            .unwrap_or_default();
        let registry = paths
            .as_ref()
            .and_then(Paths::titles_dir)
            .and_then(|dir| Registry::load(&dir.join("capabilities.toml")).ok());
        let runtimes = paths.as_ref().map(runtime::all).unwrap_or_default();
        let runtime = runtimes.first().cloned();
        // What a local game may use: these, and the Proton builds Steam has.
        let mut local_runtimes = runtimes.clone();
        if let Some(paths) = &paths {
            local_runtimes.extend(runtime::external(paths));
        }
        let mut anticheat = BTreeMap::new();
        let mut local_art = BTreeMap::new();
        if let Some(paths) = &paths {
            for recipe in recipes.iter().filter(|r| r.is_local()) {
                let key = recipe.title.product_id.to_ascii_uppercase();
                if let Ok(dir) = paths.install_dir(recipe) {
                    anticheat.insert(
                        key.clone(),
                        ferestre_core::anticheat::detect(&dir, &recipe.launch.executable),
                    );
                }
                local_art.insert(
                    key,
                    ferestre_core::local::artwork(paths, &recipe.title.product_id),
                );
            }
        }
        let records = paths
            .as_ref()
            .map(|p| recorded_installs(p.state_dir()))
            .unwrap_or_default();
        let records = adopt_existing(paths.as_ref(), &recipes, records);
        let installed_products = paths
            .as_ref()
            .map(|p| installed_products(p.games_dir()))
            .unwrap_or_default();

        // The last listing, and whatever the catalog already knows about it.
        // Both come off disk, so the window opens showing a library instead of
        // an empty page with a button on it; the button then means "check
        // again" rather than "start".
        let ownership = paths
            .as_ref()
            .filter(|_| account_scoped)
            .and_then(|_| library::load_cache(private_state.as_deref()?))
            .map(Ownership::Known)
            .unwrap_or_default();
        let mut catalog: BTreeMap<String, Product> = match (&paths, &ownership) {
            (Some(paths), _) => {
                let cache = paths.catalog_cache();
                let mut ids: Vec<String> = match &ownership {
                    Ownership::Known(entries) => entries
                        .iter()
                        .filter(|e| e.is_title())
                        .map(|e| e.product_id.clone())
                        .collect(),
                    Ownership::Unknown => Vec::new(),
                };
                ids.extend(recipes.iter().map(|r| r.title.product_id.clone()));
                ids.extend(records.keys().cloned());
                // Cache only: opening a window must not wait on a network.
                cache
                    .split(&ids)
                    .0
                    .into_iter()
                    .map(|p| (p.product_id.to_ascii_uppercase(), p))
                    .collect()
            }
            _ => BTreeMap::new(),
        };
        // Both off disk, like the library: a window that opens with an empty
        // Game Pass section until someone presses something has not shown them
        // their Game Pass.
        let market = paths
            .as_ref()
            .map(|p| Paths::market(p).0)
            .unwrap_or_else(|| catalog::DEFAULT_MARKET.to_string());
        let cached = paths
            .as_ref()
            .and_then(|p| gamepass::load_cache(p.state_dir(), &market));
        let (gamepass, gamepass_merchandised, tiers, gamepass_popular) = match cached {
            Some(listing) => (
                gamepass::complete_listing(&listing.product_ids, &listing.tiers),
                listing
                    .product_ids
                    .iter()
                    .map(|id| id.to_ascii_uppercase())
                    .collect(),
                listing.tiers,
                listing.popular,
            ),
            None => (
                Vec::new(),
                BTreeSet::new(),
                gamepass::Tiers::default(),
                None,
            ),
        };
        // Cached Game Pass rows must draw before background revalidation too.
        if let Some(paths) = &paths {
            catalog.extend(
                paths
                    .catalog_cache()
                    .split(&gamepass)
                    .0
                    .into_iter()
                    .map(|p| (p.product_id.to_ascii_uppercase(), p)),
            );
        }
        let subscriptions = match &ownership {
            Ownership::Known(entries) => gamepass::active(entries),
            Ownership::Unknown => Vec::new(),
        };

        let mut icons = paths
            .as_ref()
            .map(|p| {
                existing_icons(
                    &catalog::Cache::new(p.cache_dir().join("catalog")),
                    &catalog,
                )
            })
            .unwrap_or_default();
        icons.extend(local_icons(&local_art));
        if problem.is_none() {
            problem = match skipped.as_slice() {
                [] if recipes.is_empty() => Some(
                    "No title recipes found. Point FERESTRE_TITLES at the titles/ directory."
                        .into(),
                ),
                [] => None,
                [only] => Some(format!("A recipe file was skipped: {only}")),
                [first, rest @ ..] => Some(format!(
                    "{} recipe files were skipped. The first: {first}",
                    rest.len() + 1
                )),
            };
        }

        let account = paths
            .as_ref()
            .filter(|_| account_scoped)
            .and_then(|_| ferestre_core::account::load_cache(private_state.as_deref()?));
        let avatar = saved_avatar(account.as_ref(), account_cache.as_deref());
        let entitlements_checked = ownership.is_known();
        let available = paths
            .as_ref()
            .map(|_| {
                ferestre_core::updates::available(
                    private_state.as_deref().unwrap(),
                    records.values(),
                )
            })
            .unwrap_or_default();
        let launches = paths
            .as_ref()
            .map(|paths| ferestre_core::suspend::Games::of(paths).all())
            .unwrap_or_default();
        Model {
            launches,
            roles,
            roles_error,
            profiles: None,
            refused: BTreeSet::new(),
            paths,
            recipes,
            reports,
            runtime,
            runtimes,
            local_runtimes,
            anticheat,
            local_art,
            registry,
            records,
            disk_usage: BTreeMap::new(),
            sizes_pending: BTreeSet::new(),
            size_generation: 0,
            installed_products,
            ownership,
            catalog,
            icons,
            available,
            account,
            avatar,
            gamepass,
            gamepass_merchandised,
            gamepass_popular,
            subscriptions,
            entitlements_checked,
            tiers,
            section: Section::Home,
            query: String::new(),
            show_unsupported: false,
            problem,
            probes: Default::default(),
        }
    }

    /// How well a row's title is known to run; a bundle's is its game's.
    pub fn compatibility(&self, row: &crate::model::LibraryRow) -> crate::compat::Report {
        let game = row.install_as.as_ref().map(|(id, _)| id.as_str());
        let ids: Vec<&str> = std::iter::once(row.product_id.as_str())
            .chain(game)
            .collect();
        crate::compat::report(&self.reports, &self.recipes, &ids)
    }

    /// Reload from disk, keeping what was fetched. Account-private state
    /// (account, avatar, ownership, subscriptions, refused launches) is kept
    /// only while the selected Store profile is unchanged.
    ///
    /// Re-reading a recipe file is not a reason to make someone sign in again,
    /// or to re-download a hundred icons.
    ///
    /// Scans already walking a game folder stay pending: starting another walk
    /// of the same hundred gigabytes on every Refresh would only race the first.
    /// The new generation tells their results to re-check the install first.
    pub fn reload(&mut self) {
        self.reload_from(Model::load());
    }

    /// [`Model::reload`] with a model already loaded.
    pub(crate) fn reload_from(&mut self, mut fresh: Model) {
        let same_store =
            self.roles.as_ref().map(|s| &s.store) == fresh.roles.as_ref().map(|s| &s.store);
        if same_store {
            fresh.ownership = std::mem::take(&mut self.ownership);
            fresh.account = self.account.take();
            fresh.avatar = self.avatar.take();
            fresh.subscriptions = std::mem::take(&mut self.subscriptions);
            fresh.entitlements_checked = self.entitlements_checked;
            fresh.refused = std::mem::take(&mut self.refused);
        }
        fresh.profiles = self.profiles.take();
        // What was fetched is kept, but what the fresh load found on disk is
        // added to it, not thrown away: a title installed since the window
        // opened has its catalogue entry and cover in the cache by now, and
        // replacing the fresh maps with the old ones left it without art
        // until the window was restarted.
        let catalog = kept_with_new(
            std::mem::take(&mut self.catalog),
            std::mem::take(&mut fresh.catalog),
        );
        let mut icons = kept_with_new(
            std::mem::take(&mut self.icons),
            std::mem::take(&mut fresh.icons),
        );
        // A local game's art is on disk, so it is put back from the fresh
        // load: it may have changed.
        icons.extend(local_icons(&fresh.local_art));
        *self = Model {
            size_generation: self.size_generation.wrapping_add(1),
            sizes_pending: std::mem::take(&mut self.sizes_pending),
            catalog,
            icons,
            gamepass: std::mem::take(&mut self.gamepass),
            gamepass_merchandised: std::mem::take(&mut self.gamepass_merchandised),
            gamepass_popular: self.gamepass_popular.take(),
            tiers: std::mem::take(&mut self.tiers),
            section: self.section,
            query: std::mem::take(&mut self.query),
            show_unsupported: self.show_unsupported,
            ..fresh
        };
    }

    /// Whether the title is installed, not merely started: a folder appears
    /// the moment a download begins, and a stopped one is not a title to play.
    pub fn is_installed(&self, recipe: &Recipe) -> bool {
        if recipe.is_local() {
            return ferestre_core::local::is_present(recipe);
        }
        self.game_dir(recipe).is_some_and(|dir| self.complete(&dir))
    }

    /// Whether a download of this product stopped and left files where the
    /// title goes, so the row offers to resume it rather than to play it.
    pub fn incomplete(&self, product_id: &str) -> bool {
        // A local game was never downloaded, so it cannot have stopped halfway.
        if ferestre_core::local::is_local_id(product_id) {
            return false;
        }
        let dir = match self.recipe_for(product_id) {
            Some(recipe) => self.game_dir(recipe),
            None => self
                .paths
                .as_ref()
                .map(|p| p.games_dir().join(product_id.to_ascii_lowercase())),
        };
        dir.is_some_and(|dir| {
            !self.complete(&dir)
                && probe(
                    &self.probes,
                    |p| &mut p.has_entries,
                    &dir,
                    || has_entries(&dir),
                )
        })
    }

    /// Where a title is, or would be, installed.
    ///
    /// Where it was installed wins over where its recipe would put it, unless
    /// the recipe's directory variable is set: a title installed somewhere
    /// else through "Install to" is there, and looking for it in the default
    /// place made it look uninstalled -- no Play, no Remove, and Install
    /// downloading it all again.
    pub fn game_dir(&self, recipe: &Recipe) -> Option<PathBuf> {
        let id = recipe.title.product_id.to_ascii_uppercase();
        let recorded = self.records.get(&id).map(|r| r.dir.clone());
        probe(
            &self.probes,
            |p| &mut p.game_dir,
            &(id, recorded),
            || self.find_game_dir(recipe),
        )
    }

    fn find_game_dir(&self, recipe: &Recipe) -> Option<PathBuf> {
        let paths = self.paths.as_ref()?;
        // A local game is where its recipe says, whatever a record claims.
        if recipe.is_local() {
            return paths.install_dir(recipe).ok();
        }
        let from_env = recipe
            .install
            .dir_env
            .as_deref()
            .is_some_and(|name| paths.var(name).is_some());
        if !from_env {
            if let Some(record) = self
                .records
                .get(&recipe.title.product_id.to_ascii_uppercase())
                .filter(|record| self.is_dir(&record.dir))
            {
                return Some(record.dir.clone());
            }
        }
        paths.install_dir(recipe).ok()
    }

    /// The version in the package manifest on disk, if the title is there.
    ///
    /// A title installed outside this launcher has a version and no record;
    /// reading it costs one small file and is better than showing "Installed".
    pub fn installed_version(&self, recipe: &Recipe) -> Option<String> {
        if recipe.is_local() {
            return None;
        }
        let dir = self.game_dir(recipe)?;
        probe(
            &self.probes,
            |p| &mut p.version,
            &dir,
            || install::package_version(&dir),
        )
    }

    /// Wine's own way of shutting a title down: the server for its prefix, and
    /// the prefix. Signalling the process group this window created is not
    /// enough on its own -- wineserver detaches, so the game is reparented and
    /// survives, and the row would say stopped while it kept running.
    pub fn wineserver(&self, recipe: &Recipe) -> Option<(PathBuf, PathBuf)> {
        let runtime = self.launch_runtime(recipe).ok()?;
        let server = runtime.path.join("files/bin/wineserver");
        if !server.is_file() {
            return None;
        }
        Some((server, self.title_prefix(recipe)?))
    }

    /// The `WINEPREFIX` a launch of this recipe runs in, the `pfx` folder of
    /// its Proton prefix: the Player's, when account roles chose one. Known
    /// without a runtime, so a title running there is found even when the
    /// runtime that would launch it is missing.
    pub fn title_prefix(&self, recipe: &Recipe) -> Option<PathBuf> {
        let paths = self.paths.as_ref()?;
        let mut prefix = paths.prefix_dir(recipe).ok()?;
        // A local game runs in its own prefix, never a player's copy of it:
        // Stop must reach the server of the prefix the game is in.
        if let Some(roles) = self.roles.as_ref().filter(|_| !recipe.is_local()) {
            let (_, player) = roles.selected(self.profiles.as_ref()?).ok()?;
            prefix = accounts::player_prefix(&prefix, player).ok()?;
        }
        Some(prefix.join("pfx"))
    }

    /// The runtime a launch of this recipe would use, judged the way its row is.
    pub fn launch_runtime(&self, recipe: &Recipe) -> Result<&InstalledRuntime, String> {
        let paths = self.paths.as_ref().ok_or("nowhere to look for a runtime")?;
        // A local game is run as described: nothing is inferred for it.
        let inferred;
        let judged = if recipe.is_local() {
            recipe
        } else {
            inferred = ferestre_core::autofix::infer(recipe, self.game_dir(recipe).as_deref());
            &*inferred.recipe
        };
        // The title's own choice, else XODUS_PROTON_DIR, as `ferestre run`.
        let selected =
            runtime::requested(paths, &recipe.title.product_id).map_err(|e| format!("{e:#}"))?;
        crate::model::launch_runtime(
            judged,
            self.runtimes_for(&recipe.title.product_id),
            selected.as_deref(),
            self.registry.as_ref(),
        )
        .map(|(runtime, _)| runtime)
    }

    /// The runtime a title's launch would use, for its row's tooltip: whether
    /// it was chosen for the title, or picked as the newest that fits.
    ///
    /// Remembered with the other [`Probes`]: working it out looks through the
    /// install folder, and every row's tooltip asks.
    pub fn runtime_note(&self, product_id: &str) -> Option<String> {
        probe(
            &self.probes,
            |p| &mut p.runtime_note,
            &product_id.to_ascii_uppercase(),
            || self.find_runtime_note(product_id),
        )
    }

    fn find_runtime_note(&self, product_id: &str) -> Option<String> {
        let paths = self.paths.as_ref()?;
        let recipe = self.recipe_for(product_id)?;
        let chosen = runtime::selected(paths.config_dir(), product_id).is_some();
        let runtime = self.launch_runtime(recipe).ok()?;
        Some(if chosen {
            format!("Runtime: {} (chosen for this title)", runtime.label())
        } else {
            format!("Runtime: {}", runtime.label())
        })
    }

    /// The library folder "Install to" offers for this product, the folder the
    /// title gets inside it, and where that puts it by default.
    ///
    /// Below the games directory the title's folder is its path relative to
    /// it -- a recipe may put a package one level down, as Bedrock's does --
    /// and elsewhere it is the last component of where it was installed.
    pub fn install_target(&self, product_id: &str) -> Option<(PathBuf, PathBuf, PathBuf)> {
        let paths = self.paths.as_ref()?;
        let default = self.install_destination(product_id)?;
        // A library recorded as the title's folder (see `inspect_folder`) is
        // offered as the library it is, with the title's usual folder inside.
        if install::library_evidence(&default, product_id, paths).is_some() {
            let folder = PathBuf::from(self.recipe_for(product_id).map_or_else(
                || product_id.to_ascii_lowercase(),
                |recipe| recipe.install_dir().to_string(),
            ));
            let inside = default.join(&folder);
            return Some((default, folder, inside));
        }
        let (library, folder) = match default.strip_prefix(paths.games_dir()) {
            Ok(relative) if !relative.as_os_str().is_empty() => {
                (paths.games_dir().to_path_buf(), relative.to_path_buf())
            }
            _ => (
                default.parent()?.to_path_buf(),
                PathBuf::from(default.file_name()?),
            ),
        };
        Some((library, folder, default))
    }

    /// A known installation for Update, without falling back from an unavailable
    /// recorded drive to the recipe's default folder and starting a new install.
    pub fn update_destination(&self, product_id: &str) -> Result<PathBuf, String> {
        let unavailable = || {
            "The installed game folder is unavailable or no longer matches this game. Check its location before updating.".to_string()
        };
        let paths = self.paths.as_ref().ok_or_else(unavailable)?;
        let explicit = self
            .recipe_for(product_id)
            .and_then(|recipe| recipe.install.dir_env.as_deref())
            .is_some_and(|name| paths.var(name).is_some());
        let dir = if explicit {
            self.install_destination(product_id)
        } else {
            self.records
                .get(&product_id.to_ascii_uppercase())
                .map(|record| record.dir.clone())
                .or_else(|| self.install_destination(product_id))
        }
        .ok_or_else(unavailable)?;
        if !dir.is_absolute()
            || dir
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir))
            || !dir.is_dir()
            || self.inspect_folder(product_id, &dir) != crate::model::Folder::This
        {
            return Err(unavailable());
        }
        Ok(dir)
    }

    /// What to pass `ferestre install` for a destination the "Install to"
    /// dialog resolved: the folder itself when it already is the title's --
    /// its install, its stopped download, or the default folder `ferestre
    /// install` uses as it is -- and otherwise the library it is in, where
    /// `ferestre install` finds the title's folder by the same rule.
    ///
    /// The default folder has to go as it is: a recipe's directory variable
    /// (`FH5_DIR=/mnt/games/FH5`) need not end in the folder name a library
    /// install gets (`fh5`), so passing its parent would install somewhere
    /// the launch never looks.
    pub fn install_argument(&self, product_id: &str, dir: &Path) -> Option<PathBuf> {
        use crate::model::Folder;
        let (_, folder, target) = self.install_target(product_id)?;
        if matches!(
            self.inspect_folder(product_id, dir),
            Folder::This | Folder::Download
        ) {
            return Some(dir.to_path_buf());
        }
        // Only the default `ferestre install` itself would choose; a recorded
        // library's inside folder is not that, and goes as its library.
        let default = self
            .install_destination(product_id)
            .filter(|default| *default == target);
        if default.is_some_and(|default| same_folder(&default, dir)) {
            return Some(dir.to_path_buf());
        }
        crate::model::library_of(dir, &folder).map(Path::to_path_buf)
    }

    /// What is in `dir`, as a destination for installing `product_id`.
    pub fn inspect_folder(&self, product_id: &str, dir: &Path) -> crate::model::Folder {
        use crate::model::Folder;
        let Ok(meta) = std::fs::metadata(dir) else {
            return Folder::Missing;
        };
        if !meta.is_dir() {
            return Folder::NotADirectory;
        }
        let key = product_id.to_ascii_uppercase();
        let recorded = self
            .records
            .get(&key)
            .is_some_and(|record| same_folder(&record.dir, dir));
        if recorded || store_id(dir).is_some_and(|id| id == key) {
            // Not when it looks like a library: the old "Install to" put a
            // title straight into the library chosen and recorded that. The
            // title then gets a folder of its own inside it, as `ferestre
            // install` gives it.
            let library = self
                .paths
                .as_ref()
                .and_then(|paths| install::library_evidence(dir, &key, paths));
            return if library.is_some() {
                Folder::Other
            } else {
                Folder::This
            };
        }
        let Ok(entries) = std::fs::read_dir(dir) else {
            return Folder::Other;
        };
        let names: Vec<_> = entries.flatten().map(|e| e.file_name()).collect();
        if names.is_empty() {
            return Folder::Empty;
        }
        if store_id(dir).is_none()
            && names
                .iter()
                .any(|n| n.to_string_lossy().starts_with(".xodus-streaming"))
        {
            return Folder::Download;
        }
        Folder::Other
    }

    /// The folder "Delete" deletes, found the way `ferestre
    /// uninstall` finds it: the record, then the recipe's directory, then
    /// games_dir/<product id>. A stopped download has no record, and those are
    /// exactly the folders that most need removing.
    pub fn removal_dir(&self, product_id: &str) -> Option<PathBuf> {
        let paths = self.paths.as_ref()?;
        if let Some(record) = self.records.get(&product_id.to_ascii_uppercase()) {
            return Some(record.dir.clone());
        }
        // Records the window dropped as stale still count: uninstall reads them.
        if let Some(record) = install::load(paths.state_dir(), product_id) {
            return Some(record.dir);
        }
        self.recipe_for(product_id)
            .and_then(|recipe| paths.install_dir(recipe).ok())
            .or_else(|| {
                let guess = paths.games_dir().join(product_id.to_ascii_lowercase());
                guess.is_dir().then_some(guess)
            })
            .filter(|dir| dir.is_dir())
    }

    /// Why the folder Remove would delete is not the title's own folder but
    /// a library of games ([`install::library_evidence`]): what the old
    /// "Install to" recorded when it put a title straight into the library
    /// chosen. `ferestre uninstall` refuses to delete such a folder, so the
    /// Remove dialog must not offer to.
    pub fn removal_library(&self, product_id: &str, dir: &Path) -> Option<String> {
        let paths = self.paths.as_ref()?;
        install::library_evidence(dir, &product_id.to_ascii_uppercase(), paths)
    }

    /// The title's Wine prefixes on disk: the one every launch used before
    /// accounts had roles, and one per Player that has launched it since.
    pub fn prefixes(&self, product_id: &str) -> Vec<PathBuf> {
        let Some(base) = self
            .paths
            .as_ref()
            .zip(self.recipe_for(product_id))
            .and_then(|(paths, recipe)| paths.prefix_dir(recipe).ok())
        else {
            return Vec::new();
        };
        accounts::title_prefixes(&base)
    }

    /// Where installing this product puts it by default: where it is already
    /// installed, so an update or a repair goes over it; otherwise the
    /// recipe's directory when there is one, and games_dir/<product id> when
    /// there is not -- the answers `ferestre install` gives without a folder.
    pub fn install_destination(&self, product_id: &str) -> Option<PathBuf> {
        let paths = self.paths.as_ref()?;
        match self.recipe_for(product_id) {
            Some(recipe) => self.game_dir(recipe),
            None => Some(
                self.records
                    .get(&product_id.to_ascii_uppercase())
                    .map(|record| record.dir.clone())
                    .unwrap_or_else(|| paths.games_dir().join(product_id.to_ascii_lowercase())),
            ),
        }
    }

    /// Whether a title with no recipe is on disk, where `ferestre install`
    /// would have put it: games_dir/<product id>.
    /// Whether a title with no recipe is nevertheless installed.
    ///
    /// A directory being there is not enough: one appears the moment a download
    /// starts, so this answered yes for a title that was 2% downloaded, and the
    /// row called itself installed and offered to set it up.
    pub fn product_is_installed(&self, product_id: &str) -> bool {
        self.installed_products
            .contains_key(&product_id.to_ascii_uppercase())
            || self
                .paths
                .as_ref()
                .map(|p| p.games_dir().join(product_id.to_ascii_lowercase()))
                .is_some_and(|dir| self.complete(&dir))
    }

    /// Where a title with no recipe is on disk, when anything says: its
    /// record, the folder whose package names it, or games_dir/<product id>.
    pub fn product_dir(&self, product_id: &str) -> Option<PathBuf> {
        let key = product_id.to_ascii_uppercase();
        self.records
            .get(&key)
            .map(|record| record.dir.clone())
            .or_else(|| self.installed_products.get(&key).cloned())
            .or_else(|| {
                let guess = self
                    .paths
                    .as_ref()?
                    .games_dir()
                    .join(product_id.to_ascii_lowercase());
                self.is_dir(&guess).then_some(guess)
            })
    }

    /// The entry point the installed package declares, if it is on disk.
    pub fn detected_executable(&self, recipe: &Recipe) -> Option<String> {
        let dir = self.game_dir(recipe)?;
        self.executable(&dir)
    }

    fn executable(&self, dir: &Path) -> Option<String> {
        probe(
            &self.probes,
            |p| &mut p.executable,
            &dir.to_path_buf(),
            || install::executable(dir),
        )
    }

    /// What the installed package says it launches, if anything did install it
    /// and the manifest names an entry point.
    ///
    /// By product id rather than by recipe, because the titles this matters for
    /// are exactly the ones with no recipe yet.
    pub fn product_executable(&self, product_id: &str) -> Option<String> {
        let record = self.records.get(&product_id.to_ascii_uppercase())?;
        self.executable(&record.dir)
    }

    /// A title's wide art that is on disk: the Store banner once fetched
    /// (`hero_path` names where it would be kept, fetched or not), else a
    /// local game's own landscape or hero picture.
    pub fn wide_art(&self, product_id: &str) -> Option<PathBuf> {
        self.catalog_cache()
            .and_then(|c| c.hero_path(product_id))
            .filter(|path| path.is_file())
            .or_else(|| {
                let art = self.local_art.get(&product_id.to_ascii_uppercase())?;
                art.landscape.clone().or_else(|| art.hero.clone())
            })
    }

    pub fn catalog_cache(&self) -> Option<Cache> {
        self.paths.as_ref().map(Paths::catalog_cache)
    }

    /// `rows` with the most popular on Game Pass first, the rest as they were.
    pub fn by_popularity<'a>(
        &self,
        rows: &'a [crate::model::LibraryRow],
    ) -> Vec<&'a crate::model::LibraryRow> {
        let popular = self.gamepass_popular.as_deref().unwrap_or_default();
        let place = |id: &str| popular.iter().position(|p| p.eq_ignore_ascii_case(id));
        let bundles = |bundle: &str, row: &crate::model::LibraryRow| {
            self.catalog
                .get(&bundle.to_ascii_uppercase())
                .is_some_and(|p| {
                    p.bundled_ids
                        .iter()
                        .any(|id| id.eq_ignore_ascii_case(&row.product_id))
                })
        };
        let mut rows: Vec<_> = rows.iter().collect();
        rows.sort_by_cached_key(|row| {
            place(&row.product_id)
                .or_else(|| place(&row.install_as.as_ref()?.0))
                // Installed, it is listed as itself and not as its bundle.
                .or_else(|| {
                    popular
                        .iter()
                        .position(|p| row.installed && bundles(p, row))
                })
                .unwrap_or(usize::MAX)
        });
        rows
    }

    pub fn cache_dir(&self) -> Option<&Path> {
        self.paths.as_ref().map(Paths::cache_dir)
    }

    pub fn private_state_dir(&self) -> Option<PathBuf> {
        Some(accounts::private_state(
            self.paths.as_ref()?.state_dir(),
            self.roles.as_ref(),
        ))
    }

    pub fn account_cache_dir(&self) -> Option<PathBuf> {
        Some(accounts::private_state(
            self.paths.as_ref()?.cache_dir(),
            self.roles.as_ref(),
        ))
    }

    pub fn xodus_cli(&self) -> Option<PathBuf> {
        self.paths.as_ref().and_then(Paths::xodus_cli)
    }

    /// Where an edited recipe goes. Never the packaged directory.
    pub fn user_titles_dir(&self) -> Option<PathBuf> {
        self.paths.as_ref().map(Paths::user_titles_dir)
    }

    /// The runtimes a title may use: Steam's Protons too for a local game.
    pub fn runtimes_for(&self, product_id: &str) -> &[InstalledRuntime] {
        if ferestre_core::local::is_local_id(product_id) {
            &self.local_runtimes
        } else {
            &self.runtimes
        }
    }

    pub fn recipe_for(&self, product_id: &str) -> Option<&Recipe> {
        self.recipes.iter().find(|r| r.matches(product_id))
    }

    /// The market and language the catalog is asked in.
    pub fn market(&self) -> (String, String) {
        self.paths.as_ref().map(Paths::market).unwrap_or_else(|| {
            (
                catalog::DEFAULT_MARKET.to_string(),
                catalog::DEFAULT_LANGUAGE.to_string(),
            )
        })
    }
}

/// Remove the saved account and the library listed for it, so a window opened
/// later does not show either. Best effort: a file that is already gone is the
/// point.
pub fn forget_saved_account(state_dir: &Path) {
    let _ = std::fs::remove_file(library::cache_path(state_dir));
    let _ = std::fs::remove_file(ferestre_core::account::cache_path(state_dir));
}

/// Remove the saved picture of the account that signed out, so the next one
/// to sign in -- or nobody -- is not shown with it.
pub fn forget_saved_avatar(account_cache_dir: &Path) {
    ferestre_core::account::forget_avatars(account_cache_dir);
}

/// The saved picture, for a saved account only: a picture with nobody signed
/// in is the last person's.
fn saved_avatar(account: Option<&Account>, account_cache_dir: Option<&Path>) -> Option<PathBuf> {
    // Only the picture fetched for this account, not whatever is cached.
    ferestre_core::account::cached_avatar(account_cache_dir?, account?, AVATAR_PX)
}

/// Move an unreadable `account-roles.json` aside, so the window can start
/// without roles and the Accounts dialog can write a new one. Kept rather than
/// deleted: it may be a newer build's file, wanted back after an upgrade.
pub fn set_aside_roles(config_dir: &Path) -> std::io::Result<PathBuf> {
    let file = config_dir.join("account-roles.json");
    let aside = (0..)
        .map(|n| match n {
            0 => config_dir.join("account-roles.json.unreadable"),
            n => config_dir.join(format!("account-roles.json.unreadable.{n}")),
        })
        .find(|path| !path.exists())
        .expect("an unused name");
    std::fs::rename(file, &aside)?;
    Ok(aside)
}

/// A file for a launch's diagnostic output, created afresh for each launch and
/// readable only by its owner: it can name accounts and paths.
pub fn launch_output(state_dir: &Path, key: &str) -> std::io::Result<(PathBuf, std::fs::File)> {
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    let dir = state_dir.join("launches");
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)?;
    let name: String = key
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    let path = dir.join(format!("{name}.stderr"));
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&path)?;
    Ok((path, file))
}

/// The last `count` lines of a file, each cut to a sensible length, without
/// reading more than its last 64 KiB.
pub fn tail_lines(path: &Path, count: usize) -> Vec<String> {
    use std::io::{Read, Seek, SeekFrom};
    const WINDOW: u64 = 64 * 1024;
    let Ok(mut file) = std::fs::File::open(path) else {
        return Vec::new();
    };
    let length = file.metadata().map(|m| m.len()).unwrap_or(0);
    let start = length.saturating_sub(WINDOW);
    let mut bytes = Vec::new();
    if file.seek(SeekFrom::Start(start)).is_err() || file.read_to_end(&mut bytes).is_err() {
        return Vec::new();
    }
    let mut lines: Vec<&[u8]> = bytes.split(|b| *b == b'\n').collect();
    // A window that starts mid-file starts mid-line.
    if start > 0 && !lines.is_empty() {
        lines.remove(0);
    }
    let lines: Vec<String> = lines
        .into_iter()
        .map(|line| {
            String::from_utf8_lossy(&line[..line.len().min(512)])
                .trim_end()
                .to_string()
        })
        .filter(|line| !line.is_empty())
        .collect();
    lines[lines.len().saturating_sub(count)..].to_vec()
}

/// Follow a launch's output file while the launch runs, calling `each` with
/// every complete line as it is written. Polls rather than watching: the file
/// is the launch's own, written in small bursts. Once `finished` is set it
/// reads what is left, including a last line without a newline, and returns.
pub fn follow_lines(
    path: &Path,
    finished: &std::sync::atomic::AtomicBool,
    mut each: impl FnMut(&str),
) {
    use std::io::Read;
    use std::sync::atomic::Ordering;
    const POLL: std::time::Duration = std::time::Duration::from_millis(200);
    // Lines longer than this are not events; they are cut, not kept whole.
    const LONGEST: usize = 64 * 1024;
    let Ok(mut file) = std::fs::File::open(path) else {
        return;
    };
    let mut pending = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        // Read before reading the flag again, so nothing written before the
        // launch exited is missed.
        let done = finished.load(Ordering::Acquire);
        loop {
            match file.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => pending.extend_from_slice(&chunk[..n]),
            }
            while let Some(end) = pending.iter().position(|b| *b == b'\n') {
                let line: Vec<u8> = pending.drain(..=end).collect();
                each(String::from_utf8_lossy(&line[..end]).trim_end());
            }
            if pending.len() > LONGEST {
                pending.clear();
            }
        }
        if done {
            if !pending.is_empty() {
                each(String::from_utf8_lossy(&pending).trim_end());
            }
            return;
        }
        std::thread::sleep(POLL);
    }
}

/// Whether `dir` holds a finished install. The package header and manifest
/// land early in a download, so their being there is not enough while the
/// temporary container is still beside them.
pub fn install_complete(dir: &Path) -> bool {
    install::looks_installed(dir) && !install::is_partial(dir)
}

fn has_entries(dir: &Path) -> bool {
    std::fs::read_dir(dir).is_ok_and(|mut entries| entries.next().is_some())
}

fn same_folder(a: &Path, b: &Path) -> bool {
    let normal = |p: &Path| p.components().collect::<PathBuf>();
    normal(a) == normal(b)
        || matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

/// The `<StoreId>` in a package's MicrosoftGame.config, uppercase.
fn store_id(dir: &Path) -> Option<String> {
    let text = std::fs::read_to_string(install::game_config(dir)?).ok()?;
    let start = text.find("<StoreId>")? + "<StoreId>".len();
    let value = text[start..].split_once("</StoreId>")?.0.trim();
    (!value.is_empty()).then(|| value.to_ascii_uppercase())
}

/// Finished installs directly below `games_dir`, by the product id their
/// package names, with the folder each is in.
fn installed_products(games_dir: &Path) -> BTreeMap<String, PathBuf> {
    let mut found = BTreeMap::new();
    let Ok(entries) = std::fs::read_dir(games_dir) else {
        return found;
    };
    let mut dirs: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    dirs.sort();
    for dir in dirs {
        if dir.is_dir() && install_complete(&dir) {
            if let Some(id) = store_id(&dir) {
                found.entry(id).or_insert(dir);
            }
        }
    }
    found
}

/// Keep an interrupted update's destination even though it is not playable.
fn recorded_installs(state: &Path) -> BTreeMap<String, Record> {
    install::all(state)
        .into_iter()
        .filter(|record| {
            !record.is_stale() || (record.dir.is_dir() && install::is_partial(&record.dir))
        })
        .map(|record| (record.product_id.to_ascii_uppercase(), record))
        .collect()
}

/// Recipes from each directory, later ones winning, as the launcher layers
/// them -- a file that cannot be read is skipped and named, rather than
/// costing every other recipe. One typo used to empty the whole library.
fn load_recipes(dirs: &[PathBuf]) -> (Vec<Recipe>, Vec<String>) {
    let (recipes, problems) = Recipe::load_layered_report(dirs);
    (
        recipes,
        problems.iter().map(|problem| problem.to_string()).collect(),
    )
}

/// Icons already on disk from a previous run. Nothing is fetched here: a window
/// that waits on a hundred HTTP requests before it appears is not a window.
/// `kept`, plus every entry of `found` it does not have yet.
fn kept_with_new<V>(
    mut kept: BTreeMap<String, V>,
    found: BTreeMap<String, V>,
) -> BTreeMap<String, V> {
    for (key, value) in found {
        kept.entry(key).or_insert(value);
    }
    kept
}

/// Each local game's portrait, else its icon, as the picture its row shows.
fn local_icons(
    art: &BTreeMap<String, ferestre_core::steam::ArtworkFiles>,
) -> impl Iterator<Item = (String, PathBuf)> + '_ {
    art.iter().filter_map(|(key, files)| {
        files
            .portrait
            .clone()
            .or_else(|| files.icon.clone())
            .map(|path| (key.clone(), path))
    })
}

/// Icons already on disk from a previous run. Nothing is fetched here: a window
/// that waits on a hundred HTTP requests before it appears is not a window.
fn existing_icons(cache: &Cache, catalog: &BTreeMap<String, Product>) -> BTreeMap<String, PathBuf> {
    catalog
        .keys()
        .filter_map(|key| {
            cache
                .cover_path(key)
                .filter(|path| path.is_file())
                .map(|path| (key.clone(), path))
        })
        .collect()
}

/// Record titles that are installed but were never recorded.
///
/// Silent and automatic, because it is exact rather than assumed: the content
/// id comes out of the package header the client left on disk, so there is
/// nothing to ask and nothing to get wrong. A title whose header cannot be read
/// is left alone -- no record is better than one that answers "up to date" to a
/// question it cannot answer.
fn adopt_existing(
    paths: Option<&Paths>,
    recipes: &[Recipe],
    mut records: BTreeMap<String, Record>,
) -> BTreeMap<String, Record> {
    let Some(paths) = paths else { return records };
    for recipe in recipes {
        let key = recipe.title.product_id.to_ascii_uppercase();
        if records.contains_key(&key) {
            continue;
        }
        let Ok(dir) = paths.install_dir(recipe) else {
            continue;
        };
        if !dir.is_dir() {
            continue;
        }
        if let Some(record) = install::adopt(&recipe.title.product_id, &dir) {
            // Best effort: an unwritable state directory costs the adoption
            // next time, not this listing.
            let _ = install::save(paths.state_dir(), &record);
            records.insert(key, record);
        }
    }
    records
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Folder;
    use ferestre_core::paths::Env;

    /// A scratch directory, removed when dropped.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "ferestre-gui-{name}-{}-{:?}",
                std::process::id(),
                std::thread::current().id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Scratch(dir)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn config(store_id: &str) -> String {
        format!("<Game><StoreId>{store_id}</StoreId></Game>")
    }

    /// A finished install of `store_id` in `dir`.
    fn installed(dir: &Path, store_id: &str) {
        write(&dir.join("MicrosoftGame.config"), &config(store_id));
        write(&dir.join("appxmanifest.xml"), "<Package/>");
        write(&dir.join(".xodus-streaming.msixvc"), "");
    }

    fn recipe(product_id: &str, dir: Option<&str>) -> Recipe {
        let install = dir.map_or(String::new(), |d| format!("[install]\ndir = \"{d}\"\n"));
        Recipe::parse(&format!(
            "schema = 1\n[title]\nproduct-id = \"{product_id}\"\nname = \"Test\"\n\
             slug = \"test\"\n[launch]\nexecutable = \"Game.exe\"\n{install}\
             [status]\nstate = \"untested\"\nsummary = \"s\"\n"
        ))
        .unwrap()
    }

    fn paths_at(root: &Path) -> Paths {
        let root = root.display().to_string();
        Paths::resolve(&Env::from_map([
            ("HOME", format!("{root}/home")),
            ("XODUS_GAMES_DIR", format!("{root}/games")),
            ("XDG_STATE_HOME", format!("{root}/state")),
            ("XDG_CONFIG_HOME", format!("{root}/config")),
            ("XDG_CACHE_HOME", format!("{root}/cache")),
        ]))
        .unwrap()
    }

    fn model_at(root: &Path) -> Model {
        let paths = paths_at(root);
        Model {
            launches: Vec::new(),
            roles: None,
            roles_error: None,
            profiles: None,
            refused: Default::default(),
            paths: Some(paths),
            recipes: Vec::new(),
            reports: BTreeMap::new(),
            runtime: None,
            runtimes: Vec::new(),
            local_runtimes: Vec::new(),
            anticheat: BTreeMap::new(),
            local_art: BTreeMap::new(),
            registry: None,
            records: BTreeMap::new(),
            disk_usage: BTreeMap::new(),
            sizes_pending: Default::default(),
            size_generation: 0,
            installed_products: Default::default(),
            ownership: Default::default(),
            catalog: BTreeMap::new(),
            icons: BTreeMap::new(),
            available: BTreeMap::new(),
            account: None,
            avatar: None,
            gamepass: Vec::new(),
            gamepass_merchandised: Default::default(),
            gamepass_popular: None,
            subscriptions: Vec::new(),
            entitlements_checked: false,
            tiers: Default::default(),
            section: Section::Library,
            query: String::new(),
            show_unsupported: false,
            problem: None,
            probes: Default::default(),
        }
    }

    fn record(product_id: &str, dir: &Path) -> Record {
        Record {
            product_id: product_id.into(),
            dir: dir.to_path_buf(),
            content_ids: vec![],
            installed_at: None,
            package_version: None,
        }
    }

    #[test]
    fn a_paused_update_retains_its_recorded_custom_destination() {
        let root = Scratch::new("interrupted-custom-update");
        let game = root.0.join("custom/elsewhere");
        installed(&game, "9ZZTESTGAME1");
        write(&game.join(install::UPDATE_INCOMPLETE), "pending update");
        let state = root.0.join("state");
        write(
            &state.join("installed/9ZZTESTGAME1.json"),
            &serde_json::to_string(&record("9ZZTESTGAME1", &game)).unwrap(),
        );
        let mut model = model_at(&root.0);
        model.recipes = vec![recipe("9ZZTESTGAME1", None)];
        model.records = recorded_installs(&state);
        assert_eq!(model.game_dir(&model.recipes[0]), Some(game));
        assert!(!model.is_installed(&model.recipes[0]));
        assert!(model.incomplete("9ZZTESTGAME1"));
    }

    /// The package header and manifest arrive early in a download. With the
    /// temporary container still beside them, the title is not installed.
    #[test]
    fn a_download_still_in_progress_is_not_an_install() {
        let scratch = Scratch::new("partial");
        let dir = scratch.0.join("games/test");
        installed(&dir, "9ZZTESTGAME1");
        assert!(install_complete(&dir));
        write(&dir.join(install::PARTIAL_CONTAINER), "");
        assert!(!install_complete(&dir));
        assert!(
            installed_products(&scratch.0.join("games")).is_empty(),
            "a partial download is not an installed product"
        );

        let mut model = model_at(&scratch.0);
        model.recipes = vec![recipe("9ZZTESTGAME1", None)];
        assert!(!model.is_installed(&model.recipes[0]));
        assert!(model.incomplete("9ZZTESTGAME1"));
        std::fs::remove_file(dir.join(install::PARTIAL_CONTAINER)).unwrap();
        // The model remembers what it found until told the disk changed, as
        // the window tells it after every task it runs.
        assert!(!model.is_installed(&model.recipes[0]));
        model.forget_probes();
        assert!(model.is_installed(&model.recipes[0]));
        assert!(!model.incomplete("9ZZTESTGAME1"));
        // A folder nothing arrived in is neither.
        std::fs::create_dir_all(scratch.0.join("games/9zzemptyone1")).unwrap();
        assert!(!model.incomplete("9ZZEMPTYONE1"));
    }

    /// Installed with "Install to" somewhere else, a title whose recipe names
    /// a folder is found where it was installed, not looked for where the
    /// recipe would have put it.
    #[test]
    fn a_title_is_found_where_it_was_installed() {
        let scratch = Scratch::new("record");
        let elsewhere = scratch.0.join("mnt/forza-horizon-6");
        installed(&elsewhere, "9NR1R1XWLCNB");
        let mut model = model_at(&scratch.0);
        model.recipes = vec![recipe("9NR1R1XWLCNB", Some("forza-horizon-6"))];
        assert!(!model.is_installed(&model.recipes[0]));
        model
            .records
            .insert("9NR1R1XWLCNB".into(), record("9NR1R1XWLCNB", &elsewhere));
        assert_eq!(model.game_dir(&model.recipes[0]), Some(elsewhere.clone()));
        assert!(model.is_installed(&model.recipes[0]));
    }

    /// Remove finds the folder the way `ferestre uninstall` does, so a
    /// download that stopped before anything was recorded can be removed.
    #[test]
    fn remove_finds_what_uninstall_would_remove() {
        let scratch = Scratch::new("removal");
        let mut model = model_at(&scratch.0);
        assert_eq!(model.removal_dir("9ZZNOTHING01"), None);

        let guess = scratch.0.join("games/9zzpartial01");
        write(&guess.join(install::PARTIAL_CONTAINER), "x");
        assert_eq!(model.removal_dir("9ZZPARTIAL01"), Some(guess));

        model.recipes = vec![recipe("9ZZRECIPE001", Some("described"))];
        let described = scratch.0.join("games/described");
        std::fs::create_dir_all(&described).unwrap();
        assert_eq!(model.removal_dir("9ZZRECIPE001"), Some(described));

        let recorded = scratch.0.join("mnt/somewhere");
        installed(&recorded, "9ZZRECIPE001");
        model
            .records
            .insert("9ZZRECIPE001".into(), record("9ZZRECIPE001", &recorded));
        assert_eq!(model.removal_dir("9ZZRECIPE001"), Some(recorded));
    }

    /// With account roles, each Player plays in a prefix of its own. All of
    /// them are saved games, and all of them are listed.
    #[test]
    fn every_players_prefix_is_listed() {
        let scratch = Scratch::new("prefixes");
        let mut model = model_at(&scratch.0);
        model.recipes = vec![recipe("9ZZRECIPE001", None)];
        assert!(model.prefixes("9ZZRECIPE001").is_empty());
        let games = scratch.0.join("games");
        for dir in [
            "test-proton/pfx",
            "players/bbbb/test-proton/pfx",
            "players/aaaa/test-proton/pfx",
            "players/cccc/other-proton/pfx",
        ] {
            std::fs::create_dir_all(games.join(dir)).unwrap();
        }
        assert_eq!(
            model.prefixes("9ZZRECIPE001"),
            vec![
                games.join("test-proton"),
                games.join("players/aaaa/test-proton"),
                games.join("players/bbbb/test-proton"),
            ]
        );
    }

    #[test]
    fn update_uses_the_recorded_custom_installation() {
        let scratch = Scratch::new("update-custom");
        let mut model = model_at(&scratch.0);
        let id = "9NBLGGH2JHXJ";
        model.recipes = vec![recipe(id, Some("default/game"))];
        let custom = scratch.0.join("other library/renamed/game");
        installed(&custom, id);
        model.records.insert(id.into(), record(id, &custom));
        assert_eq!(
            model.update_destination(&id.to_ascii_lowercase()),
            Ok(custom)
        );
    }

    #[test]
    fn update_never_falls_back_from_a_missing_recorded_drive() {
        let scratch = Scratch::new("update-missing");
        let mut model = model_at(&scratch.0);
        let id = "9NBLGGH2JHXJ";
        model.recipes = vec![recipe(id, Some("default/game"))];
        installed(&scratch.0.join("games/default/game"), id);
        model
            .records
            .insert(id.into(), record(id, &scratch.0.join("disconnected/game")));
        assert!(model.update_destination(id).is_err());
    }

    #[test]
    fn update_refuses_a_recorded_library_containing_other_games() {
        let scratch = Scratch::new("update-library");
        let mut model = model_at(&scratch.0);
        let id = "9NBLGGH2JHXJ";
        let library = scratch.0.join("library");
        installed(&library, id);
        installed(&library.join("Other Game"), "9ZZB");
        model.records.insert(id.into(), record(id, &library));
        assert!(model.update_destination(id).is_err());
    }

    #[test]
    fn update_accepts_a_discovered_package_but_not_an_empty_new_destination() {
        let scratch = Scratch::new("update-discovered");
        let model = model_at(&scratch.0);
        let id = "9NBLGGH2JHXJ";
        assert!(model.update_destination(id).is_err());
        let dir = scratch.0.join("games").join(id.to_ascii_lowercase());
        std::fs::create_dir_all(&dir).unwrap();
        assert!(model.update_destination(id).is_err());
        installed(&dir, id);
        assert_eq!(model.update_destination(id), Ok(dir));
    }

    #[test]
    fn update_refuses_relative_and_parent_traversal_records() {
        let scratch = Scratch::new("update-ambiguous-path");
        let mut model = model_at(&scratch.0);
        let id = "9NBLGGH2JHXJ";
        model.records.insert(id.into(), record(id, Path::new(".")));
        assert!(model.update_destination(id).is_err());
        std::fs::create_dir_all(scratch.0.join("folder")).unwrap();
        installed(&scratch.0.join("game"), id);
        model
            .records
            .insert(id.into(), record(id, &scratch.0.join("folder/../game")));
        assert!(model.update_destination(id).is_err());
    }

    #[test]
    fn update_honours_an_explicit_recipe_directory_override() {
        let scratch = Scratch::new("update-override");
        let mut model = model_at(&scratch.0);
        let id = "9NBLGGH2JHXJ";
        let target = scratch.0.join("explicit/game");
        installed(&target, id);
        let mut title = recipe(id, Some("default"));
        title.install.dir_env = Some("TEST_DIR".into());
        model.recipes = vec![title];
        model.paths = Some(
            Paths::resolve(&Env::from_map([
                ("HOME", scratch.0.join("home").display().to_string()),
                ("TEST_DIR", target.display().to_string()),
            ]))
            .unwrap(),
        );
        model
            .records
            .insert(id.into(), record(id, &scratch.0.join("disconnected/old")));
        assert_eq!(model.update_destination(id), Ok(target));
    }

    #[test]
    fn install_to_knows_a_titles_folder_from_someone_elses() {
        let scratch = Scratch::new("inspect");
        let mut model = model_at(&scratch.0);
        let root = &scratch.0;
        assert_eq!(
            model.inspect_folder("9ZZA", &root.join("none")),
            Folder::Missing
        );
        write(&root.join("file"), "x");
        assert_eq!(
            model.inspect_folder("9ZZA", &root.join("file")),
            Folder::NotADirectory
        );
        std::fs::create_dir_all(root.join("empty")).unwrap();
        assert_eq!(
            model.inspect_folder("9ZZA", &root.join("empty")),
            Folder::Empty
        );
        installed(&root.join("mine"), "9ZZA");
        assert_eq!(
            model.inspect_folder("9zza", &root.join("mine")),
            Folder::This
        );
        installed(&root.join("theirs"), "9ZZB");
        assert_eq!(
            model.inspect_folder("9ZZA", &root.join("theirs")),
            Folder::Other
        );
        write(&root.join("partial").join(install::PARTIAL_CONTAINER), "x");
        assert_eq!(
            model.inspect_folder("9ZZA", &root.join("partial")),
            Folder::Download
        );
        write(&root.join("library/Some Game/game.exe"), "x");
        assert_eq!(
            model.inspect_folder("9ZZA", &root.join("library")),
            Folder::Other
        );
        // The folder its record names is its own...
        model
            .records
            .insert("9ZZA".into(), record("9ZZA", &root.join("library")));
        assert_eq!(
            model.inspect_folder("9ZZA", &root.join("library/")),
            Folder::This
        );
        // ...unless it holds other titles: what the old "Install to" recorded
        // when it installed a title straight into a library. By its record,
        // or by its package mixed into the library, it is not the title's.
        installed(&root.join("library/Other Game"), "9ZZB");
        assert_eq!(
            model.inspect_folder("9ZZA", &root.join("library")),
            Folder::Other,
            "a recorded folder holding another game is a library"
        );
        installed(&root.join("library"), "9ZZA");
        model.records.clear();
        assert_eq!(
            model.inspect_folder("9ZZA", &root.join("library")),
            Folder::Other
        );
        // Nor is the games directory, whatever a record says.
        let games = root.join("games");
        std::fs::create_dir_all(&games).unwrap();
        model.records.insert("9ZZA".into(), record("9ZZA", &games));
        assert_eq!(model.inspect_folder("9ZZA", &games), Folder::Other);
    }

    /// A library recorded as the title's folder is offered as a library: the
    /// title's usual folder goes inside it, and the dialog's default resolves
    /// there rather than into the library itself.
    #[test]
    fn install_to_offers_a_recorded_library_as_a_library() {
        let scratch = Scratch::new("recorded-library");
        let mut model = model_at(&scratch.0);
        let library = scratch.0.join("mnt/games");
        installed(&library, "9NBLGGH2JHXJ");
        installed(&library.join("Other Game"), "9ZZB");
        model.recipes = vec![recipe("9NBLGGH2JHXJ", Some("bedrock/game"))];
        model
            .records
            .insert("9NBLGGH2JHXJ".into(), record("9NBLGGH2JHXJ", &library));
        let (offered, folder, default) = model.install_target("9NBLGGH2JHXJ").unwrap();
        assert_eq!(offered, library);
        assert_eq!(folder, PathBuf::from("bedrock/game"));
        assert_eq!(default, library.join("bedrock/game"));
        let resolved =
            crate::model::install_destination(offered.to_str().unwrap(), None, &folder, &|dir| {
                model.inspect_folder("9NBLGGH2JHXJ", dir)
            })
            .unwrap();
        assert_eq!(resolved, library.join("bedrock/game"));
    }

    /// A recipe's directory variable can name a folder whose last
    /// component is not the folder a library install gets. While it is
    /// missing or empty the dialog shows it as the destination, and that is
    /// what has to reach `ferestre install`, not its parent.
    #[test]
    fn install_to_passes_a_dir_env_default_as_it_is() {
        let scratch = Scratch::new("dir-env");
        let root = scratch.0.display().to_string();
        let target = scratch.0.join("mnt/games/FH5");
        let mut model = model_at(&scratch.0);
        model.paths = Some(
            Paths::resolve(&Env::from_map([
                ("HOME", format!("{root}/home")),
                ("XODUS_GAMES_DIR", format!("{root}/games")),
                ("XDG_STATE_HOME", format!("{root}/state")),
                ("XDG_CONFIG_HOME", format!("{root}/config")),
                ("XDG_CACHE_HOME", format!("{root}/cache")),
                ("TEST_DIR", target.display().to_string()),
            ]))
            .unwrap(),
        );
        let mut fh5 = recipe("9NNX1VVR3KNQ", Some("fh5"));
        fh5.install.dir_env = Some("TEST_DIR".into());
        model.recipes = vec![fh5];
        let id = "9NNX1VVR3KNQ";
        let (library, folder, default) = model.install_target(id).unwrap();
        assert_eq!(
            (library.as_path(), folder.as_path(), default.as_path()),
            (target.parent().unwrap(), Path::new("FH5"), target.as_path())
        );
        let resolve = |typed: &Path| {
            crate::model::install_destination(typed.to_str().unwrap(), None, &folder, &|dir| {
                model.inspect_folder(id, dir)
            })
            .unwrap()
        };
        // Missing, then empty: the dialog says FH5, and FH5 is passed.
        for make in [false, true] {
            if make {
                std::fs::create_dir_all(&target).unwrap();
            }
            let dir = resolve(&library);
            assert_eq!(dir, target);
            assert_eq!(model.install_argument(id, &dir), Some(target.clone()));
        }
    }

    /// Remove deletes only a title's own folder. A library recorded as the
    /// title's folder is named as one, so the dialog never offers to delete
    /// it.
    #[test]
    fn remove_does_not_offer_a_recorded_library() {
        let scratch = Scratch::new("remove-library");
        let mut model = model_at(&scratch.0);
        let id = "9NBLGGH2JHXJ";
        let library = scratch.0.join("mnt/games");
        installed(&library, id);
        installed(&library.join("Other Game"), "9ZZB");
        model.records.insert(id.into(), record(id, &library));
        let dir = model.removal_dir(id).unwrap();
        assert_eq!(dir, library);
        let why = model.removal_library(id, &dir).unwrap();
        assert!(why.contains("Other Game"), "{why}");
        // The title's own folder is offered as it is.
        let own = scratch.0.join("games/bedrock");
        installed(&own, id);
        model.records.insert(id.into(), record(id, &own));
        assert_eq!(
            model.removal_library(id, &model.removal_dir(id).unwrap()),
            None
        );
    }

    /// A library recorded as the title's folder: the folder inside it is not
    /// a default `ferestre install` takes as it is, so the library goes.
    #[test]
    fn install_to_passes_a_recorded_library_as_the_library() {
        let scratch = Scratch::new("argument-library");
        let mut model = model_at(&scratch.0);
        let library = scratch.0.join("mnt/games");
        installed(&library, "9NBLGGH2JHXJ");
        installed(&library.join("Other Game"), "9ZZB");
        model.recipes = vec![recipe("9NBLGGH2JHXJ", Some("bedrock/game"))];
        model
            .records
            .insert("9NBLGGH2JHXJ".into(), record("9NBLGGH2JHXJ", &library));
        let (_, _, inside) = model.install_target("9NBLGGH2JHXJ").unwrap();
        assert_eq!(inside, library.join("bedrock/game"));
        assert_eq!(
            model.install_argument("9NBLGGH2JHXJ", &inside),
            Some(library.clone())
        );
    }

    #[test]
    fn install_to_offers_the_library_and_keeps_the_titles_folder() {
        let scratch = Scratch::new("target");
        let mut model = model_at(&scratch.0);
        let games = scratch.0.join("games");
        model.recipes = vec![recipe("9NBLGGH2JHXJ", Some("bedrock/game"))];
        assert_eq!(
            model.install_target("9NBLGGH2JHXJ"),
            Some((
                games.clone(),
                PathBuf::from("bedrock/game"),
                games.join("bedrock/game")
            ))
        );
        assert_eq!(
            model.install_target("9ZZNORECIPE1"),
            Some((
                games.clone(),
                PathBuf::from("9zznorecipe1"),
                games.join("9zznorecipe1")
            ))
        );

        // Installed elsewhere: an update goes over it, wherever it is.
        let elsewhere = scratch.0.join("mnt/big/game");
        installed(&elsewhere, "9NBLGGH2JHXJ");
        model
            .records
            .insert("9NBLGGH2JHXJ".into(), record("9NBLGGH2JHXJ", &elsewhere));
        assert_eq!(
            model.install_target("9NBLGGH2JHXJ"),
            Some((scratch.0.join("mnt/big"), PathBuf::from("game"), elsewhere))
        );
    }

    /// One unreadable recipe used to empty the whole library.
    #[test]
    fn a_bad_recipe_file_is_skipped_and_named() {
        let scratch = Scratch::new("recipes");
        let packaged = scratch.0.join("titles");
        let user = scratch.0.join("user");
        let good = |id: &str, name: &str| {
            format!(
                "schema = 1\n[title]\nproduct-id = \"{id}\"\nname = \"{name}\"\n\
                 slug = \"s{}\"\n[launch]\nexecutable = \"Game.exe\"\n\
                 [status]\nstate = \"untested\"\nsummary = \"s\"\n",
                id.to_ascii_lowercase()
            )
        };
        write(&packaged.join("a.toml"), &good("9ZZA", "Packaged A"));
        write(&packaged.join("b.toml"), &good("9ZZB", "Packaged B"));
        write(&packaged.join("capabilities.toml"), "not = a recipe");
        write(&user.join("a.toml"), &good("9ZZA", "Edited A"));
        write(&user.join("broken.toml"), "schema = 1\n[title\n");
        let (recipes, skipped) = load_recipes(&[packaged, user, scratch.0.join("missing")]);
        let names: Vec<_> = recipes.iter().map(|r| r.title.name.as_str()).collect();
        assert_eq!(names, ["Edited A", "Packaged B"]);
        assert_eq!(skipped.len(), 1, "{skipped:?}");
        assert!(skipped[0].contains("broken.toml"), "{skipped:?}");
    }

    #[test]
    fn an_unreadable_roles_file_is_set_aside_not_deleted() {
        let scratch = Scratch::new("roles");
        let file = scratch.0.join("account-roles.json");
        write(&file, "{\"store\":1}");
        let aside = set_aside_roles(&scratch.0).unwrap();
        assert!(!file.exists());
        assert_eq!(std::fs::read_to_string(&aside).unwrap(), "{\"store\":1}");
        write(&file, "again");
        let second = set_aside_roles(&scratch.0).unwrap();
        assert_ne!(aside, second, "an earlier copy is kept");
        assert!(set_aside_roles(&scratch.0).is_err(), "nothing left to move");
    }

    /// A saved picture is shown only for the account it was fetched for: with
    /// nobody signed in, or with a picture nothing ties to this account, it is
    /// the previous account's. Which picture belongs to which account is the
    /// core's test; this is that the window asks it.
    #[test]
    fn the_saved_picture_goes_with_the_account() {
        let scratch = Scratch::new("avatar");
        let picture = ferestre_core::account::avatar_path(&scratch.0, AVATAR_PX);
        write(&picture, "png");
        let someone = ferestre_core::account::parse(
            r#"{"gamertag":"Someone","xuid":"25",
                "gamerpic":"https://images-eds-ssl.xboxlive.com/image?url=ZZZZtest"}"#,
        )
        .unwrap();
        assert_eq!(saved_avatar(None, Some(&scratch.0)), None);
        assert_eq!(saved_avatar(Some(&someone), Some(&scratch.0)), None);
        forget_saved_avatar(&scratch.0);
        assert!(!picture.exists());
    }

    /// The launcher's diagnostics go to a file of the window's, not a pipe:
    /// the title outlives the window.
    #[test]
    fn a_launchs_output_is_kept_in_a_private_file_and_its_tail_read_back() {
        use std::io::Write;
        use std::os::unix::fs::PermissionsExt;
        let scratch = Scratch::new("launch");
        let (path, mut file) = launch_output(&scratch.0, "9ZZA/../x").unwrap();
        assert_eq!(path.parent().unwrap(), scratch.0.join("launches"));
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        for n in 0..100 {
            writeln!(file, "line {n}").unwrap();
        }
        file.write_all(b"\xff not utf-8\n!! the reason\n").unwrap();
        let tail = tail_lines(&path, 3);
        assert_eq!(tail, ["line 99", "\u{fffd} not utf-8", "!! the reason"]);
        // A new launch starts the file afresh.
        let (_, _) = launch_output(&scratch.0, "9ZZA/../x").unwrap();
        assert!(tail_lines(&path, 3).is_empty());
    }

    /// Presence events reach the window through the same file, as the launch
    /// writes them.
    #[test]
    fn a_launchs_output_is_followed_line_by_line_until_it_ends() {
        use std::io::Write;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::{mpsc, Arc};
        let scratch = Scratch::new("follow");
        let (path, mut file) = launch_output(&scratch.0, "9ZZB").unwrap();
        let finished = Arc::new(AtomicBool::new(false));
        let (sender, lines) = mpsc::channel();
        let follower = {
            let finished = Arc::clone(&finished);
            std::thread::spawn(move || {
                follow_lines(&path, &finished, |line| {
                    sender.send(line.to_string()).unwrap()
                })
            })
        };
        file.write_all(b"first\nsec").unwrap();
        let wait = std::time::Duration::from_secs(5);
        assert_eq!(lines.recv_timeout(wait).unwrap(), "first");
        file.write_all(b"ond\r\n\xff\n").unwrap();
        assert_eq!(lines.recv_timeout(wait).unwrap(), "second");
        assert_eq!(lines.recv_timeout(wait).unwrap(), "\u{fffd}");
        // The last line need not end in a newline.
        file.write_all(b"last").unwrap();
        finished.store(true, Ordering::Release);
        follower.join().unwrap();
        assert_eq!(lines.try_iter().collect::<Vec<_>>(), ["last"]);
    }

    #[test]
    fn forgetting_the_saved_account_removes_its_library_too() {
        let dir = std::env::temp_dir().join(format!("ferestre-gui-forget-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let account = ferestre_core::account::cache_path(&dir);
        let listing = library::cache_path(&dir);
        std::fs::write(&account, "{}").unwrap();
        std::fs::write(&listing, "[]").unwrap();

        forget_saved_account(&dir);
        assert!(!account.exists());
        assert!(!listing.exists());
        // Already gone is fine: that is what it is for.
        forget_saved_account(&dir);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A reload keeps fetched entries and adds the ones found on disk since,
    /// so a title installed while the window was open gets its art.
    #[test]
    fn reload_keeps_fetched_art_and_adds_new() {
        let kept = BTreeMap::from([("A".to_string(), 1), ("B".to_string(), 2)]);
        let found = BTreeMap::from([("B".to_string(), 20), ("C".to_string(), 30)]);
        let merged = kept_with_new(kept, found);
        assert_eq!(merged.get("A"), Some(&1));
        assert_eq!(merged.get("B"), Some(&2), "fetched entries win");
        assert_eq!(merged.get("C"), Some(&30), "new entries are added");
    }

    // --- local games ----------------------------------------------------------

    fn local_recipe(dir: &Path, prefix: Option<&Path>) -> Recipe {
        let prefix = prefix.map_or(String::new(), |p| format!("prefix = \"{}\"\n", p.display()));
        Recipe::parse(&format!(
            "schema = 1\n[title]\nproduct-id = \"LOCAL-T\"\nname = \"Local Test\"\n\
             slug = \"local-t\"\nkind = \"local\"\n[install]\ndir = \"{}\"\n{prefix}\
             [launch]\nexecutable = 'Game.exe'\n[status]\nstate = \"untested\"\n\
             summary = \"Added by hand\"\n",
            dir.display()
        ))
        .unwrap()
    }

    #[test]
    fn a_local_game_is_installed_when_its_executable_exists() {
        let tmp = Scratch::new("local-installed");
        let dir = tmp.0.join("drive/Local Test");
        std::fs::create_dir_all(&dir).unwrap();
        let local = local_recipe(&dir, None);
        let mut model = model_at(&tmp.0);
        model.recipes = vec![local.clone()];
        // A stale record for the same id, pointing at a real folder.
        let stale = tmp.0.join("games/elsewhere");
        std::fs::create_dir_all(&stale).unwrap();
        model
            .records
            .insert("LOCAL-T".into(), record("LOCAL-T", &stale));

        assert!(!model.is_installed(&local));
        write(&dir.join("Game.exe"), "");
        assert!(model.is_installed(&local));
        assert!(!model.incomplete("LOCAL-T"));
        assert_eq!(model.game_dir(&local), Some(dir.clone()));
        assert_eq!(model.installed_version(&local), None);
    }

    #[test]
    fn local_art_survives_a_reload() {
        let tmp = Scratch::new("local-art");
        let paths = paths_at(&tmp.0);
        let dir = tmp.0.join("drive/Local Test");
        write(&dir.join("Game.exe"), "");
        let local = local_recipe(&dir, None);
        write(
            &paths.user_titles_dir().join("LOCAL-T.toml"),
            &local.to_toml().unwrap(),
        );
        let art = paths.local_art_dir("LOCAL-T").unwrap();
        let icon = art.join("icon.png");
        write(&icon, "png");

        let mut m = Model::load_from(Ok(paths.clone()));
        assert!(m.recipes.iter().any(|r| r.is_local()), "{:?}", m.problem);
        assert_eq!(m.icons.get("LOCAL-T"), Some(&icon));

        // A portrait chosen after the window opened: the reload must show it,
        // not the icon carried over from the first load.
        let portrait = art.join("portrait.png");
        write(&portrait, "png");
        m.reload_from(Model::load_from(Ok(paths)));
        assert_eq!(m.local_art["LOCAL-T"].portrait, Some(portrait.clone()));
        assert_eq!(m.icons.get("LOCAL-T"), Some(&portrait));
    }

    #[test]
    fn wide_art_is_only_a_picture_on_disk() {
        let tmp = Scratch::new("wide-art");
        let paths = paths_at(&tmp.0);
        let dir = tmp.0.join("drive/Local Test");
        write(&dir.join("Game.exe"), "");
        write(
            &paths.user_titles_dir().join("LOCAL-T.toml"),
            &local_recipe(&dir, None).to_toml().unwrap(),
        );
        let art = paths.local_art_dir("LOCAL-T").unwrap();
        write(&art.join("portrait.png"), "png");
        let m = Model::load_from(Ok(paths.clone()));
        assert_eq!(m.wide_art("LOCAL-T"), None, "a portrait is not wide art");
        assert_eq!(m.wide_art("9NOTFETCHED1"), None, "a banner never fetched");

        write(&art.join("hero.jpg"), "jpg");
        let m = Model::load_from(Ok(paths.clone()));
        assert_eq!(m.wide_art("local-t"), Some(art.join("hero.jpg")));
        write(&art.join("landscape.png"), "png");
        let m = Model::load_from(Ok(paths));
        assert_eq!(m.wide_art("LOCAL-T"), Some(art.join("landscape.png")));
    }

    #[test]
    fn stop_targets_a_local_games_own_prefix_even_with_account_roles() {
        const OWNER: &str = "11111111111111111111111111111111";
        const PLAYER: &str = "22222222222222222222222222222222";
        let tmp = Scratch::new("local-wineserver");
        let rt = tmp.0.join("runtimes/test");
        write(&rt.join("files/bin/wineserver"), "");
        let runtime = InstalledRuntime {
            path: rt.clone(),
            version: Some("test".into()),
            provides: Default::default(),
            source: runtime::CapabilitySource::Manifest,
        };
        let prefix = tmp.0.join("drive/prefixes/Local Test");
        let local = local_recipe(&tmp.0.join("drive/Local Test"), Some(&prefix));
        let xbox = recipe("9ZZTESTGAME1", None);

        let mut model = model_at(&tmp.0);
        model.recipes = vec![local.clone(), xbox.clone()];
        model.runtimes = vec![runtime.clone()];
        model.local_runtimes = vec![runtime];
        model.roles = Some(accounts::Selection {
            store: OWNER.into(),
            player: PLAYER.into(),
            generation: 1,
        });
        let json = serde_json::json!({
            "schema": 1,
            "capabilities": [accounts::CLIENT_CAPABILITY],
            "default_profile": OWNER,
            "profiles": [
                {"id": OWNER, "label": "Owner fixture", "signed_in": true,
                 "legacy_saves": false, "save_namespace": "a".repeat(64)},
                {"id": PLAYER, "label": "Player fixture", "signed_in": true,
                 "legacy_saves": false, "save_namespace": "b".repeat(64)},
            ],
        });
        model.profiles =
            Some(accounts::parse_profiles(&serde_json::to_vec(&json).unwrap()).unwrap());

        let (server, pfx) = model
            .wineserver(&local)
            .expect("a server for the local game");
        assert_eq!(server, rt.join("files/bin/wineserver"));
        assert_eq!(pfx, prefix.join("pfx"));

        let (_, xbox_pfx) = model
            .wineserver(&xbox)
            .expect("a server for the Xbox title");
        assert!(
            xbox_pfx.starts_with(tmp.0.join("games/players").join("b".repeat(64))),
            "{}",
            xbox_pfx.display()
        );
    }
}
