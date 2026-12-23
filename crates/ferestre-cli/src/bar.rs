//! The in-game bar's part in a launch: `ferestre_core::bar` with this
//! launch's own details. Nothing here can stop a game from starting: without
//! a folder, or an overlay, it starts as it would with the bar off.

use std::path::Path;

use ferestre_core::accounts::{Profiles, Selection};
use ferestre_core::bar::launch::{Folder, Game, Prefix, Session};
use ferestre_core::bar::{self, DIR_ENV};
use ferestre_core::launch;
use ferestre_core::paths::Paths;
use ferestre_core::recipe::Recipe;
use ferestre_core::runtime::InstalledRuntime;
use ferestre_core::{install, settings};

/// What a launch has worked out by the time the bar needs it.
pub struct Launching<'a> {
    pub recipe: &'a Recipe,
    pub runtime: &'a InstalledRuntime,
    pub options: &'a launch::Options,
    /// The Proton prefix: the folder holding `pfx`.
    pub prefix: &'a Path,
    pub game_dir: &'a Path,
    pub player: Option<String>,
}

/// The profile ID of the Player: the selected one, or the client's default
/// account when no roles are chosen.
pub fn player(roles: Option<&Selection>, profiles: Option<&Profiles>) -> Option<String> {
    roles
        .map(|roles| roles.player.clone())
        .or_else(|| profiles?.default_profile.clone())
}

/// Give the game its folder and tell the overlay about it, when the bar is on
/// and this launch may have it. The entry lasts as long as what is returned.
pub fn start(plan: &mut launch::Plan, paths: &Paths, of: &Launching) -> Option<Session> {
    // Never another launch's folder: one inherited from a game that started
    // this launch, or named by a recipe.
    plan.env_set.remove(DIR_ENV);
    let enabled = settings::in_game_bar(paths.config_dir()).unwrap_or_else(|e| {
        eprintln!("-- the in-game bar is off: {e:#}");
        false
    });
    let session = bar::eligible(enabled, of.options)
        .then(|| register(plan, paths, of))
        .and_then(|session| {
            session
                .map_err(|e| eprintln!("-- the in-game bar is off for this launch: {e}"))
                .ok()
        });
    if session.is_none() {
        plan.env_set.remove(DIR_ENV);
        plan.env_unset.push(DIR_ENV.into());
    }
    session
}

fn register(plan: &mut launch::Plan, paths: &Paths, of: &Launching) -> std::io::Result<Session> {
    let runtime_dir = paths
        .var("XDG_RUNTIME_DIR")
        .map(Path::new)
        .filter(|dir| dir.is_absolute())
        .ok_or_else(|| std::io::Error::other("XDG_RUNTIME_DIR is not set"))?;
    let folder = Folder::create(runtime_dir)?;
    let path = folder
        .path()
        .to_str()
        .ok_or_else(|| std::io::Error::other("XDG_RUNTIME_DIR is not UTF-8"))?;
    plan.env_set.insert(DIR_ENV.into(), path.into());
    let title = &of.recipe.title;
    let title_id = (!of.recipe.is_local())
        .then(|| install::title_identity(of.game_dir))
        .flatten()
        .map(|identity| identity.title_id);
    folder.register(
        Game {
            name: title.name.clone(),
            product_id: title.product_id.clone(),
            title_id,
            player: of.player.clone(),
            capabilities: of.runtime.provides.iter().cloned().collect(),
        },
        Prefix {
            wineserver: of.runtime.path.join("files/bin/wineserver"),
            path: of.prefix.join("pfx"),
        },
    )
}
