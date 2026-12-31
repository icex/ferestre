//! The client's `saves` commands: sign-in and network are its part, and only
//! its. They are described in the client's `docs/saves.md`.
//!
//! The client is a child in a process group of its own, so that what ends a
//! game's launch does not cut it off in the middle of a request. Its stdin is a
//! pipe, and closing that asks it to finish: it gives back the cloud's lock and
//! ends within ten seconds.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{channel, RecvTimeoutError};
use std::time::{Duration, Instant};

use super::backup::Content;
use super::state::{Container, State};
use super::wgs::{self, Guid};
use crate::accounts::Profiles;

/// What `account-profiles --json` lists when the client has `saves`.
pub const CAPABILITY: &str = "cloud-saves-v1";

/// How long the client may take to end, once it was asked to.
const GOODBYE: Duration = Duration::from_secs(12);
/// Its own limit for a request without an answer is 30 seconds, and 90 while a
/// block is sent. This is for a client that hangs.
const SILENCE: Duration = Duration::from_secs(5 * 60);
/// How often a cancel is looked for.
const LOOK: Duration = Duration::from_millis(100);
/// A list of 4096 saves with long names is below this.
const LONGEST_LINE: u64 = 64 << 20;

pub fn supported(profiles: &Profiles) -> bool {
    profiles.supports(CAPABILITY)
}

/// A save as the cloud lists it.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Listed {
    pub name: String,
    #[serde(default)]
    pub display_name: String,
    pub etag: String,
    #[serde(default)]
    pub time: String,
    pub size: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Listing {
    pub owner: String,
    #[serde(default)]
    pub never_saved: bool,
    pub containers: Vec<Listed>,
}

/// What became of an upload that failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// No save in the cloud was changed.
    NotDone,
    /// Some were changed, or it is not known.
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    /// One of the client's codes.
    pub code: String,
    pub outcome: Outcome,
}

impl Failure {
    pub fn new(code: &str) -> Self {
        Self {
            code: code.into(),
            outcome: Outcome::Unknown,
        }
    }
}

/// A name and an etag, by which a state of the cloud is known.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Named {
    pub name: String,
    pub etag: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Put {
    pub name: String,
    pub display_name: String,
    pub time: String,
    pub blobs: Vec<super::state::Blob>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Plan {
    pub schema: u32,
    pub owner: String,
    pub expect: Vec<Named>,
    pub put: Vec<Put>,
    pub delete: Vec<String>,
}

/// What an upload left in the cloud.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Pushed {
    /// The saves that were stored, with their new names for the parts.
    pub stored: Vec<Container>,
    /// All that the cloud has.
    pub containers: Vec<Listed>,
}

/// Called with how much of how much is done.
pub type Progress<'a> = &'a mut dyn FnMut(u64, u64);

/// One save of an upload that is done, whatever becomes of the others.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Changed {
    Stored(Container),
    Deleted(String),
}

/// The cloud, as far as a sync needs it.
pub trait Cloud {
    /// `lock` also finds out whether another device has the game open.
    fn list(&self, lock: bool) -> Result<Listing, Failure>;
    /// Download the saves in `want`, or all, into a folder of ours.
    fn fetch(
        &self,
        into: &Path,
        want: Option<&[Named]>,
        progress: Progress,
    ) -> Result<Content, Failure>;
    /// `blobs` holds the new parts, each named by its SHA-256.
    /// `changed` hears of each save as soon as it is stored or deleted.
    fn push(
        &self,
        plan: &Plan,
        blobs: &Path,
        progress: Progress,
        changed: &mut dyn FnMut(Changed),
    ) -> Result<Pushed, Failure>;
}

/// The cloud through the client, for one Player and one game.
pub struct Client<'a> {
    pub program: PathBuf,
    /// The Player's profile. Never the Store account's.
    pub player: String,
    pub game_dir: PathBuf,
    pub scid: Guid,
    pub family: String,
    /// Whether to stop, and let the client finish what it is doing.
    pub cancelled: &'a dyn Fn() -> bool,
}

/// A child that is asked to end, and then ended, when nobody waits for it any
/// more.
struct Running(Child);

impl Running {
    /// `true` if it went well.
    fn finish(&mut self) -> bool {
        drop(self.0.stdin.take());
        let until = Instant::now() + GOODBYE;
        loop {
            match self.0.try_wait() {
                Ok(Some(status)) => return status.success(),
                Ok(None) if Instant::now() < until => std::thread::sleep(Duration::from_millis(20)),
                _ => break,
            }
        }
        let _ = self.0.kill();
        let _ = self.0.wait();
        false
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if !matches!(self.0.try_wait(), Ok(Some(_))) {
            self.finish();
        }
    }
}

impl Client<'_> {
    fn command(&self, what: &str) -> Command {
        use std::os::unix::process::CommandExt;
        let mut command = crate::presence::for_player(self.program.as_os_str(), &self.player);
        command
            .args(["saves", what, "--json", "--game-dir"])
            .arg(&self.game_dir)
            .arg("--scid")
            .arg(self.scid.to_string())
            .arg("--family")
            .arg(&self.family)
            .process_group(0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        command
    }

    /// Run a command and give each of its documents to `each`, until that has
    /// what it waits for.
    fn run<T>(
        &self,
        mut command: Command,
        mut each: impl FnMut(Value) -> Option<Result<T, Failure>>,
    ) -> Result<T, Failure> {
        if (self.cancelled)() {
            return Err(cancelled_before());
        }
        let child = command.spawn().map_err(|_| Failure {
            outcome: Outcome::NotDone,
            ..Failure::new("no-client")
        })?;
        let mut child = Running(child);
        let stdout = child.0.stdout.take().ok_or_else(|| Failure::new("local"))?;
        let (lines, heard) = channel();
        std::thread::spawn(move || {
            let mut stdout = BufReader::new(stdout.take(LONGEST_LINE));
            let mut line = Vec::new();
            while matches!(stdout.read_until(b'\n', &mut line), Ok(length) if length > 0) {
                // A document on several lines goes on until it is one.
                if let Ok(value) = serde_json::from_slice::<Value>(&line) {
                    line.clear();
                    if lines.send(value).is_err() {
                        return;
                    }
                }
            }
        });
        let mut quiet_since = Instant::now();
        let mut asked_to_end = None;
        let result = loop {
            match heard.recv_timeout(LOOK) {
                Ok(value) => {
                    quiet_since = Instant::now();
                    if let Some(result) = each(value) {
                        break result;
                    }
                }
                Err(RecvTimeoutError::Disconnected) => break Err(Failure::new("client")),
                Err(RecvTimeoutError::Timeout) => {}
            }
            if asked_to_end.is_none() && (self.cancelled)() {
                drop(child.0.stdin.take());
                asked_to_end = Some(Instant::now());
            }
            let is_over = asked_to_end.is_some_and(|at| at.elapsed() > GOODBYE);
            if is_over || quiet_since.elapsed() > SILENCE {
                break Err(Failure::new(if is_over { "cancelled" } else { "client" }));
            }
        };
        let went_well = child.finish();
        match result {
            // It said that all is well and then did not end like that.
            Ok(_) if !went_well => Err(Failure::new("client")),
            result => result,
        }
    }
}

fn cancelled_before() -> Failure {
    Failure {
        outcome: Outcome::NotDone,
        ..Failure::new("cancelled")
    }
}

/// The error that a document reports, if it does.
fn failure(value: &Value) -> Option<Failure> {
    let is_error = value["event"] == "error" || value["status"] == "error";
    is_error.then(|| {
        let code = value["code"].as_str().filter(|code| {
            (1..=32).contains(&code.len())
                && code.bytes().all(|c| c.is_ascii_lowercase() || c == b'-')
        });
        let is_not_done = value["outcome"] == "not-done";
        Failure {
            code: code.unwrap_or("client").into(),
            outcome: match is_not_done {
                true => Outcome::NotDone,
                false => Outcome::Unknown,
            },
        }
    })
}

/// Whether a document is one of this interface at all.
fn is_known(value: &Value) -> bool {
    value.get("schema").is_none_or(|schema| schema == 1)
}

fn progress_of(value: &Value) -> Option<(u64, u64)> {
    (value["event"] == "progress").then_some(())?;
    Some((value["done"].as_u64()?, value["total"].as_u64()?))
}

fn is_owner(owner: &str) -> bool {
    owner.len() == 16 && owner.bytes().all(|c| c.is_ascii_hexdigit())
}

fn bad_response() -> Failure {
    Failure::new("client")
}

/// Read the folder that a fetch has filled, and believe nothing of it.
pub fn read_snapshot(dir: &Path) -> anyhow::Result<Content> {
    let bytes = std::fs::read(dir.join("snapshot.json"))?;
    let state: State = serde_json::from_slice(&bytes)?;
    let state = State::new(state.containers);
    state.check()?;
    let mut files = BTreeMap::new();
    for blob in state.containers.iter().flat_map(|it| &it.blobs) {
        if files.contains_key(&blob.sha256) {
            continue;
        }
        let file = dir.join("blobs").join(&blob.sha256);
        let found = wgs::hash_file(&file)?;
        let is_right = found == (blob.size, blob.sha256.clone());
        anyhow::ensure!(is_right, "a downloaded part is not right");
        files.insert(blob.sha256.clone(), file);
    }
    Ok(Content { state, files })
}

impl Cloud for Client<'_> {
    fn list(&self, lock: bool) -> Result<Listing, Failure> {
        let mut command = self.command("list");
        command.args(lock.then_some("--lock"));
        self.run(command, |value| {
            if let Some(failure) = failure(&value) {
                return Some(Err(failure));
            }
            let is_list = is_known(&value) && value["status"] == "ok";
            let listing = serde_json::from_value::<Listing>(value).ok();
            let listing = listing.filter(|it| is_list && is_owner(&it.owner));
            Some(listing.ok_or_else(bad_response))
        })
    }

    fn fetch(
        &self,
        into: &Path,
        want: Option<&[Named]>,
        progress: Progress,
    ) -> Result<Content, Failure> {
        let local = |_| Failure::new("local");
        let mut command = self.command("fetch");
        command.arg("--into").arg(into);
        let wanted = into.with_extension("want");
        if let Some(want) = want {
            let want = serde_json::json!({"schema": 1, "containers": want}).to_string();
            crate::cache::write(&wanted, want.as_bytes()).map_err(local)?;
            command.arg("--want").arg(&wanted);
        }
        let done = self.run(command, |value| {
            if let Some((done, total)) = progress_of(&value) {
                progress(done, total);
            }
            failure(&value)
                .map(Err)
                .or_else(|| (value["event"] == "done").then_some(Ok(())))
        });
        let _ = std::fs::remove_file(wanted);
        done?;
        read_snapshot(into).map_err(|_| bad_response())
    }

    fn push(
        &self,
        plan: &Plan,
        blobs: &Path,
        progress: Progress,
        changed: &mut dyn FnMut(Changed),
    ) -> Result<Pushed, Failure> {
        let not_done = |_| Failure {
            outcome: Outcome::NotDone,
            ..Failure::new("local")
        };
        let file = blobs.with_extension("plan");
        let bytes = serde_json::to_vec(plan).map_err(|it| not_done(it.into()))?;
        crate::cache::write(&file, &bytes).map_err(not_done)?;
        let mut command = self.command("push");
        command.arg("--plan").arg(&file).arg("--blobs").arg(blobs);
        let mut stored = Vec::new();
        let done = self.run(command, |value| {
            if let Some((done, total)) = progress_of(&value) {
                progress(done, total);
            }
            if value["event"] == "stored" {
                let container = serde_json::from_value::<Container>(value["container"].clone());
                if let Ok(container) = container {
                    changed(Changed::Stored(container.clone()));
                    stored.push(container);
                }
            }
            if let (true, Some(name)) = (value["event"] == "deleted", value["name"].as_str()) {
                changed(Changed::Deleted(name.into()));
            }
            if value["event"] == "done" {
                let containers = serde_json::from_value(value["containers"].clone());
                return Some(containers.map_err(|_| bad_response()));
            }
            failure(&value).map(Err)
        });
        let _ = std::fs::remove_file(file);
        let containers = done?;
        Ok(Pushed { stored, containers })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    const PLAYER: &str = "22222222222222222222222222222222";

    fn client<'a>(dir: &Path, script: &str, cancelled: &'a dyn Fn() -> bool) -> Client<'a> {
        let program = dir.join("client");
        std::fs::write(&program, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(&program, PermissionsExt::from_mode(0o755)).unwrap();
        Client {
            program,
            player: PLAYER.into(),
            game_dir: "/game".into(),
            scid: Guid::parse("00000000-0000-0000-0000-00004d5e6f70").unwrap(),
            family: "Name_8wekyb3d8bbwe".into(),
            cancelled,
        }
    }

    const NEVER: &dyn Fn() -> bool = &|| false;

    #[test]
    fn the_client_is_named_the_player_and_no_store_account() {
        let dir = tempfile::tempdir().unwrap();
        let client = client(dir.path(), "", NEVER);
        let command = client.command("list");
        let args: Vec<_> = command
            .get_args()
            .map(|arg| arg.to_str().unwrap())
            .collect();
        assert_eq!(
            args,
            [
                "--profile",
                PLAYER,
                "saves",
                "list",
                "--json",
                "--game-dir",
                "/game",
                "--scid",
                "00000000-0000-0000-0000-00004D5E6F70",
                "--family",
                "Name_8wekyb3d8bbwe"
            ]
        );
        for name in [
            "XODUS_ACCOUNT_PROFILE",
            "XODUS_STORE_PROFILE",
            "XODUS_PLAYER_PROFILE",
        ] {
            assert!(
                command.get_envs().any(|it| it == (name.as_ref(), None)),
                "{name}"
            );
        }
    }

    #[test]
    fn a_list_is_read_and_everything_else_is_a_failure() {
        let dir = tempfile::tempdir().unwrap();
        let list = |script: &str| client(dir.path(), script, NEVER).list(false);
        let good = r#"echo '{"schema":1,"status":"ok","owner":"0009000000000001","never_saved":true,"containers":[],"new":1}'"#;
        assert!(list(good).unwrap().never_saved);
        for (script, code) in [
            (
                r#"echo '{"schema":1,"status":"error","code":"forbidden","http":403}'; exit 1"#,
                "forbidden",
            ),
            (
                r#"echo '{"schema":2,"status":"ok","owner":"0009000000000001","containers":[]}'"#,
                "client",
            ),
            (
                r#"echo '{"schema":1,"status":"ok","owner":"me","containers":[]}'"#,
                "client",
            ),
            (
                r#"echo '{"schema":1,"status":"ok","owner":"0009000000000001"}'"#,
                "client",
            ),
            (
                r#"echo '{"schema":1,"status":"error","code":"<b>A B</b>"}'"#,
                "client",
            ),
            ("echo hello", "client"),
            ("exit 2", "client"),
            (&format!("{good}; exit 1"), "client"),
        ] {
            assert_eq!(list(script).unwrap_err().code, code, "{script}");
        }
        std::fs::remove_file(dir.path().join("client")).unwrap();
        let gone = Client {
            program: dir.path().join("client"),
            ..client(dir.path(), "", NEVER)
        };
        std::fs::remove_file(dir.path().join("client")).unwrap();
        assert_eq!(gone.list(false).unwrap_err().code, "no-client");
    }

    #[test]
    fn closing_stdin_is_how_the_client_is_asked_to_stop() {
        let dir = tempfile::tempdir().unwrap();
        let started = dir.path().join("started");
        let script = format!(
            r#"touch {}; cat > /dev/null; echo '{{"schema":1,"event":"error","code":"cancelled","outcome":"not-done"}}'; exit 1"#,
            started.display()
        );
        let cancelled = || started.exists();
        let client = client(dir.path(), &script, &cancelled);
        let plan = Plan {
            schema: 1,
            owner: "0009000000000001".into(),
            expect: vec![],
            put: vec![],
            delete: vec![],
        };
        let failure = client.push(
            &plan,
            &dir.path().join("blobs"),
            &mut |_, _| {},
            &mut |_| {},
        );
        assert_eq!(failure.unwrap_err(), cancelled_before());
        // And from then on nothing is started any more.
        std::fs::remove_file(dir.path().join("client")).unwrap();
        assert_eq!(client.list(true).unwrap_err(), cancelled_before());
    }

    #[test]
    fn an_upload_without_a_last_word_is_not_known() {
        let dir = tempfile::tempdir().unwrap();
        let plan = Plan {
            schema: 1,
            owner: "0009000000000001".into(),
            expect: vec![],
            put: vec![],
            delete: vec![],
        };
        for (script, outcome) in [
            ("exit 1", Outcome::Unknown),
            (
                r#"echo '{"event":"error","code":"network","outcome":"partial"}'"#,
                Outcome::Unknown,
            ),
            (
                r#"echo '{"event":"error","code":"network","outcome":"unknown"}'"#,
                Outcome::Unknown,
            ),
            (
                r#"echo '{"event":"error","code":"network"}'"#,
                Outcome::Unknown,
            ),
            (
                r#"echo '{"event":"error","code":"changed","outcome":"not-done"}'"#,
                Outcome::NotDone,
            ),
        ] {
            let client = client(dir.path(), script, NEVER);
            let failure = client.push(
                &plan,
                &dir.path().join("blobs"),
                &mut |_, _| {},
                &mut |_| {},
            );
            assert_eq!(failure.unwrap_err().outcome, outcome, "{script}");
        }
    }

    #[test]
    fn a_download_is_checked_here_too() {
        let dir = tempfile::tempdir().unwrap();
        let into = dir.path().join("into");
        std::fs::create_dir_all(into.join("blobs")).unwrap();
        let hash = wgs::sha256(b"data");
        let write = |name: &str, hash: &str, size: u64| {
            let snapshot = serde_json::json!({"schema":1,"scid":"x","containers":[
                {"name":name,"display_name":"","etag":"\"1\"","time":"5","size":size,
                 "blobs":[{"name":"b","atom":null,"size":size,"sha256":hash}]}]});
            std::fs::write(into.join("snapshot.json"), snapshot.to_string()).unwrap();
        };
        std::fs::write(into.join("blobs").join(&hash), "data").unwrap();
        write("slot", &hash, 4);
        assert_eq!(read_snapshot(&into).unwrap().state.containers[0].time, 5);
        for (name, hash, size) in [
            ("../slot", hash.as_str(), 4),
            ("slot", hash.as_str(), 5),
            ("slot", "../../client", 4),
        ] {
            write(name, hash, size);
            assert!(read_snapshot(&into).is_err(), "{name} {hash} {size}");
        }
        write("slot", &hash, 4);
        std::fs::write(into.join("blobs").join(&hash), "date").unwrap();
        assert!(read_snapshot(&into).is_err());
    }
}
