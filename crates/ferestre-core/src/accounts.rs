//! Store ownership and Xbox player selection. Tokens belong to the client.
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Duration;

pub const CAPABILITY: &str = "xgameruntime.store-player-accounts";
pub const CLIENT_CAPABILITY: &str = "store-player-accounts";
/// A service that holds its tokens to the title it is bound to. An older one
/// ignores `XODUS_TITLE_ID` and `XODUS_TITLE_CLIENT_ID` without a word, and
/// would sign for whatever title a request names.
pub const SERVICE_TITLE_SCOPE: &str = "title-scoped-tokens";

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct Profile {
    pub id: String,
    pub label: String,
    pub signed_in: bool,
    pub legacy_saves: bool,
    pub save_namespace: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Profiles {
    pub schema: u32,
    pub capabilities: Vec<String>,
    pub default_profile: Option<String>,
    pub profiles: Vec<Profile>,
}

/// A client profile id: 32 lower-case hex digits, safe in a path or argv.
pub fn valid_profile_id(id: &str) -> bool {
    valid_hex(id, 32)
}

fn valid_hex(s: &str, length: usize) -> bool {
    s.len() == length
        && s.bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

impl Profiles {
    /// Whether the client lists this capability. Features newer than the
    /// account split (online status, `presence-v1`) are probed here, so an
    /// older client simply goes without them.
    pub fn supports(&self, capability: &str) -> bool {
        self.capabilities.iter().any(|c| c == capability)
    }
}

pub fn parse_profiles(bytes: &[u8]) -> Result<Profiles> {
    let profiles: Profiles =
        serde_json::from_slice(bytes).context("Invalid account profile response")?;
    if profiles.schema != 1 || !profiles.capabilities.iter().any(|s| s == CLIENT_CAPABILITY) {
        bail!("Update the Xodus client to use separate Store and Player accounts");
    }
    let mut seen = std::collections::BTreeSet::new();
    for profile in &profiles.profiles {
        if !valid_hex(&profile.id, 32)
            || !valid_hex(&profile.save_namespace, 64)
            || profile.label.is_empty()
            || !seen.insert(&profile.id)
        {
            bail!("Invalid or duplicate account profile");
        }
    }
    if profiles
        .default_profile
        .as_ref()
        .is_some_and(|id| !seen.contains(id))
    {
        bail!("Default account profile is unavailable");
    }
    Ok(profiles)
}

/// Asks the client, however long it takes: it may be waiting for somebody in
/// front of a terminal to unlock the keychain.
pub fn fetch(client: &Path) -> Result<Profiles> {
    answered(question(client).output())
}

/// The same for the background, where nobody waits for it: a client without an
/// answer by then is ended.
pub fn fetch_within(client: &Path, limit: Duration) -> Result<Profiles> {
    answered(crate::deadline::output(&mut question(client), limit))
}

fn question(client: &Path) -> Command {
    let mut command = Command::new(client);
    command.args(["account-profiles", "--json"]);
    command
}

fn answered(output: std::io::Result<Output>) -> Result<Profiles> {
    let output = output.context("Cannot read account profiles")?;
    if !output.status.success() {
        bail!("Cannot read account profiles; update the client and check that your keychain is unlocked");
    }
    parse_profiles(&output.stdout)
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Selection {
    pub store: String,
    pub player: String,
    pub generation: u64,
}

impl Selection {
    pub fn split(&self) -> bool {
        self.store != self.player
    }

    pub fn validate(&self) -> Result<()> {
        if !valid_hex(&self.store, 32) || !valid_hex(&self.player, 32) {
            bail!("Invalid Store or Player account selection");
        }
        Ok(())
    }

    pub fn selected<'a>(&self, profiles: &'a Profiles) -> Result<(&'a Profile, &'a Profile)> {
        self.validate()?;
        let role = |id: &str, role: &str| -> Result<&'a Profile> {
            profiles.profiles.iter().find(|p| p.id==id && p.signed_in)
                .with_context(||format!("{role} account is signed out or unavailable. Open Accounts and sign in again."))
        };
        Ok((role(&self.store, "Store")?, role(&self.player, "Player")?))
    }

    pub fn apply(&self, command: &mut Command) {
        command
            .env("XODUS_ACCOUNT_PROFILE", &self.store)
            .env("XODUS_STORE_PROFILE", &self.store)
            .env("XODUS_PLAYER_PROFILE", &self.player);
    }

    /// Hash the immutable pair and generation alongside the service fingerprint.
    pub fn service_key(&self, service_id: &str) -> String {
        format!(
            "{:x}",
            Sha256::digest(format!(
                "ferestre-accounts-v1:{service_id}:{}:{}:{}",
                self.store, self.player, self.generation
            ))
        )
    }
}

/// Where the Store and Player choice is kept.
pub fn roles_path(config_dir: &Path) -> PathBuf {
    config_dir.join("account-roles.json")
}

/// Read the saved choice. A file that does not parse is an error, not "no
/// roles": treating it as none would point the launcher at the shared state
/// directory and could show one account's library to another. [`save`]
/// replaces such a file, so choosing accounts again repairs it.
pub fn load(config_dir: &Path) -> Result<Option<Selection>> {
    let path = roles_path(config_dir);
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(anyhow::Error::from(e).context(format!("Cannot read {}", path.display())))
        }
    };
    parse_selection(&bytes)
        .with_context(|| format!("Invalid account role settings in {}", path.display()))
        .map(Some)
}

fn parse_selection(bytes: &[u8]) -> Result<Selection> {
    let selection: Selection = serde_json::from_slice(bytes)?;
    selection.validate()?;
    Ok(selection)
}

pub fn launch_selection(config_dir: &Path) -> Result<Option<Selection>> {
    match std::env::var("FERESTRE_ACCOUNT_ROLES") {
        Ok(value) => {
            let roles: Selection =
                serde_json::from_str(&value).context("Invalid launch account snapshot")?;
            roles.validate()?;
            Ok(Some(roles))
        }
        Err(std::env::VarError::NotPresent) => load(config_dir),
        Err(error) => Err(error.into()),
    }
}

pub fn save(config_dir: &Path, store: &str, player: &str) -> Result<Selection> {
    let selection = Selection {
        store: store.into(),
        player: player.into(),
        generation: 0,
    };
    selection.validate()?;
    let path = roles_path(config_dir);
    let previous = match std::fs::read(&path) {
        Ok(bytes) => match parse_selection(&bytes) {
            Ok(old) => old.generation,
            // Unreadable: a hand edit, a crash, or a newer Ferestre's format.
            // Choosing accounts again is how a person fixes that, so it must
            // not fail on the very file it is replacing. The old file is kept
            // beside it for whoever wants to see what it said.
            Err(_) => {
                crate::cache::write(&config_dir.join("account-roles.json.invalid"), &bytes)?;
                unknown_generation()
            }
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => 0,
        Err(e) => {
            return Err(anyhow::Error::from(e).context(format!("Cannot read {}", path.display())))
        }
    };
    let selection = Selection {
        generation: previous
            .checked_add(1)
            .context("Account selection generation exhausted")?,
        ..selection
    };
    crate::cache::write(&path, &serde_json::to_vec(&selection)?)?;
    Ok(selection)
}

/// A generation for when the previous one cannot be read. It has to differ
/// from every generation used before, because it keys the service binding.
/// The counter only counts saves, so the current time in nanoseconds is far
/// past anything it reached, and past any earlier recovery plus the saves
/// made since.
fn unknown_generation() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|d| u64::try_from(d.as_nanos()).ok())
        .unwrap_or(u64::MAX / 2)
}

pub fn private_state(state: &Path, selection: Option<&Selection>) -> PathBuf {
    selection.map_or_else(
        || state.to_owned(),
        |s| state.join("accounts").join(&s.store),
    )
}

pub fn player_prefix(original: &Path, player: &Profile) -> Result<PathBuf> {
    if player.legacy_saves {
        return Ok(original.to_owned());
    }
    if !valid_hex(&player.save_namespace, 64) {
        bail!("Invalid Player save namespace");
    }
    let parent = original.parent().context("Invalid title prefix path")?;
    let name = original.file_name().context("Invalid title prefix name")?;
    Ok(parent
        .join("players")
        .join(&player.save_namespace)
        .join(name))
}

/// Every Wine prefix a title has on disk, `base` being the one
/// [`crate::paths::Paths::prefix_dir`] gives it: `base` itself, which every
/// launch used before accounts had roles, then each Player's own copy beside
/// it, `players/<namespace>/<base's name>`, sorted. A Player's copy that is a
/// symlink is not one of them.
///
/// The window's Remove dialog lists exactly these, and `ferestre uninstall
/// --prefix` removes exactly what it is given from them.
pub fn title_prefixes(base: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    if base.is_dir() {
        found.push(base.to_path_buf());
    }
    let (Some(parent), Some(name)) = (base.parent(), base.file_name()) else {
        return found;
    };
    let mut players: Vec<PathBuf> = std::fs::read_dir(parent.join("players"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|namespace| namespace.path().join(name))
        .filter(|prefix| prefix.is_dir() && !prefix.is_symlink())
        .collect();
    players.sort();
    found.extend(players);
    found
}

pub fn require_service(binary: &Path) -> Result<()> {
    // Old services ignore argv and would start instead of answering a probe.
    // Inspect the new protocol marker before executing --capabilities.
    let bytes = std::fs::read(binary).context("Cannot read the Xbox service")?;
    let marker = b"FERESTRE_ACCOUNT_ROLES_SERVICE_V1";
    if !bytes.windows(marker.len()).any(|part| part == marker) {
        bail!("Update the Xodus service before launching with separate accounts");
    }
    let output = Command::new(binary)
        .arg("--capabilities")
        .output()
        .context("Cannot check Xbox account service support")?;
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap_or_default();
    if !output.status.success() {
        bail!("Update the Xodus service before launching with separate accounts");
    }
    service_capabilities(&value)
}

fn service_capabilities(value: &serde_json::Value) -> Result<()> {
    let has = |name: &str| {
        value["capabilities"]
            .as_array()
            .is_some_and(|a| a.iter().any(|s| s == name))
    };
    if value["schema"] != 1 || !has(CLIENT_CAPABILITY) {
        bail!("Update the Xodus service before launching with separate accounts");
    }
    // A launch with account roles binds the service to its title. One that
    // would quietly ignore the binding is refused rather than left to sign
    // for any title the game names.
    if !has(SERVICE_TITLE_SCOPE) {
        bail!("Update the Xodus service before launching with separate accounts: this one cannot hold its tokens to the launched title");
    }
    Ok(())
}

pub fn service_fingerprint(binary: &Path) -> Result<String> {
    Ok(format!("{:x}", Sha256::digest(std::fs::read(binary)?)))
}

#[cfg(test)]
mod tests {
    use super::*;
    const OWNER: &str = "11111111111111111111111111111111";
    const PLAYER: &str = "22222222222222222222222222222222";
    #[test]
    fn pairs_keep_cache_service_and_player_saves_separate() {
        let root = tempfile::tempdir().unwrap();
        let a = save(root.path(), OWNER, PLAYER).unwrap();
        let b = save(root.path(), PLAYER, OWNER).unwrap();
        assert_ne!(
            a.service_key("fixture-service"),
            b.service_key("fixture-service")
        );
        assert_ne!(
            a.service_key("fixture-service"),
            a.service_key("updated-service")
        );
        let c = save(root.path(), OWNER, PLAYER).unwrap();
        assert_ne!(
            a.service_key("fixture-service"),
            c.service_key("fixture-service")
        );
        assert_eq!(load(root.path()).unwrap(), Some(c));
        assert_ne!(
            private_state(root.path(), Some(&a)),
            private_state(root.path(), Some(&b))
        );
        let mut profile = Profile {
            id: PLAYER.into(),
            label: "Player fixture".into(),
            signed_in: true,
            legacy_saves: false,
            save_namespace: "a".repeat(64),
        };
        let prefix = Path::new("/games/prefixes/title");
        assert_ne!(player_prefix(prefix, &profile).unwrap(), prefix);
        profile.legacy_saves = true;
        assert_eq!(player_prefix(prefix, &profile).unwrap(), prefix);
        assert!(save(root.path(), "../escape", PLAYER).is_err());
    }

    /// A damaged or newer-format file must not lock a person out of the one
    /// dialog that could replace it. Reading still refuses it -- guessing
    /// would mix one account's state into another's -- but saving recovers.
    #[test]
    fn an_unreadable_role_file_is_replaced_by_choosing_again() {
        let root = tempfile::tempdir().unwrap();
        let first = save(root.path(), OWNER, PLAYER).unwrap();
        let mut last = first.generation;
        for damaged in [
            &b""[..],
            b"{\"store\":",
            br#"{"store":"11111111111111111111111111111111","player":"22222222222222222222222222222222","generation":3,"added_later":true}"#,
        ] {
            std::fs::write(roles_path(root.path()), damaged).unwrap();
            let error = format!("{:#}", load(root.path()).unwrap_err());
            assert!(error.contains("account-roles.json"), "names the file: {error}");

            let repaired = save(root.path(), OWNER, PLAYER).unwrap();
            assert_eq!(load(root.path()).unwrap(), Some(repaired.clone()));
            assert!(
                repaired.generation > last,
                "a new generation, so no earlier service binding is reused"
            );
            last = save(root.path(), OWNER, PLAYER).unwrap().generation;
            assert_ne!(
                repaired.service_key("fixture-service"),
                first.service_key("fixture-service")
            );
            assert_eq!(
                std::fs::read(root.path().join("account-roles.json.invalid")).unwrap(),
                damaged,
                "what was there is kept for inspection"
            );
        }
    }
    #[test]
    fn signed_out_roles_and_old_protocols_are_refused() {
        let json = serde_json::json!({"schema":1,"capabilities":[CLIENT_CAPABILITY],"default_profile":OWNER,
            "profiles":[{"id":OWNER,"label":"Owner fixture","signed_in":true,"legacy_saves":true,"save_namespace":"a".repeat(64)},
                        {"id":PLAYER,"label":"Player fixture","signed_in":false,"legacy_saves":false,"save_namespace":"b".repeat(64)}]});
        let profiles = parse_profiles(&serde_json::to_vec(&json).unwrap()).unwrap();
        let pair = Selection {
            store: OWNER.into(),
            player: PLAYER.into(),
            generation: 1,
        };
        assert!(pair
            .selected(&profiles)
            .unwrap_err()
            .to_string()
            .contains("Player"));
        assert!(parse_profiles(br#"{"schema":0,"profiles":[]}"#).is_err());
    }
    #[test]
    fn a_service_that_ignores_the_title_binding_is_refused() {
        let probe = |capabilities: &[&str]| {
            service_capabilities(&serde_json::json!({
                "schema": 1,
                "protocol": "FERESTRE_ACCOUNT_ROLES_SERVICE_V1",
                "capabilities": capabilities,
            }))
        };
        assert!(probe(&[CLIENT_CAPABILITY, SERVICE_TITLE_SCOPE]).is_ok());
        let older = probe(&[CLIENT_CAPABILITY]).unwrap_err().to_string();
        assert!(older.contains("launched title"), "{older}");
        assert!(probe(&[SERVICE_TITLE_SCOPE]).is_err());
        assert!(service_capabilities(&serde_json::json!({
            "schema": 2,
            "capabilities": [CLIENT_CAPABILITY, SERVICE_TITLE_SCOPE],
        }))
        .is_err());
    }
}
