//! Keeping a game over a restart: everything of its room into one file, while it
//! stands still. The game is as it was after this, and may go on.

use crate::card::{Card, NOT_YET};
use crate::criu::{accept, Desk, Tools};
use crate::kept::Kept;
use crate::place::{self, GAME, KEY, SEAL};
use crate::record::{self, About, Files, Record};
use crate::room::seen;
use crate::store::Writer;
use crate::survey::Survey;
use crate::{key, streamer, tmp, window};
use anyhow::{bail, ensure, Context, Result};
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

/// What stays free on the disk.
pub const KEEP_FREE: u64 = 2 << 30;
/// How often it is tried when something is just on its way between two programs of
/// the game, which cannot be kept.
const TRIES: usize = 8;
pub(crate) const BESIDE: &str = "beside/";
/// From the log of such a try.
const ON_THE_WAY: [&str; 2] = ["Rights on the way", "socket has data to read"];
const HAS_32_BIT: &str =
    "This game uses the system's 32-bit programs. That cannot be suspended to the disk.";
pub const FAILED: &str = "This game could not be suspended to the disk.";

/// Whether it is no use to try again, if a game was not kept for this reason. Others can
/// pass: the disk was full, or the desktop still had a picture of the game.
pub fn is_lasting(why: &str) -> bool {
    [window::NOT_YET, NOT_YET, HAS_32_BIT].contains(&why) || why.ends_with(record::TOO_MUCH)
}

/// A game that stands still, until this is dropped.
pub struct Stopped {
    first: i32,
    tools: Tools,
    pub bytes: u64,
    /// It has no window until [`window::take_again`].
    pub is_away: bool,
}

impl Stopped {
    /// End the game, and all else in its room.
    pub fn end(self) {
        // Safety: a signal to the room's first process, which was just seen there.
        unsafe { libc::kill(self.first, libc::SIGKILL) };
    }
}

impl Drop for Stopped {
    fn drop(&mut self) {
        let _ = go_on(self.first, &self.tools);
    }
}

/// Let the processes in the room run again: whoever held them may have died.
pub fn go_on(first: i32, tools: &Tools) -> Result<()> {
    inside(first, tools, false, &["go-on"], &[]).map(drop)
}

/// Run a command of this program in the room.
pub(crate) fn inside(
    first: i32,
    tools: &Tools,
    rights: bool,
    command: &[&str],
    paths: &[PathBuf],
) -> Result<Vec<u8>> {
    let mut run = Command::new(&tools.room);
    run.arg("enter");
    if rights {
        run.arg("--rights");
    }
    run.args([&first.to_string(), "--"])
        .arg(crate::room::own("program"))
        .args(command)
        .args(paths)
        .stdin(Stdio::null())
        .stderr(Stdio::piped());
    let done = run.output().context("starting ferestre-room")?;
    if !done.status.success() {
        bail!("{}", String::from_utf8_lossy(&done.stderr).trim());
    }
    Ok(done.stdout)
}

/// Libraries that Wine opens only when a game asks for something.
fn libraries(runtime: &Path) -> Vec<PathBuf> {
    let dirs = ["files/lib/wine/x86_64-unix", "files/lib64/wine/x86_64-unix"];
    let entries = dirs
        .iter()
        .flat_map(|dir| std::fs::read_dir(runtime.join(dir)));
    let paths = entries.flatten().flatten().map(|entry| entry.path());
    paths
        .filter(|path| path.extension().is_some_and(|it| it == "so"))
        .collect()
}

/// What the game in the room has open.
pub fn look(first: i32, tools: &Tools, runtime: &Path) -> Result<Survey> {
    let said = inside(first, tools, true, &["survey"], &libraries(runtime))?;
    Ok(serde_json::from_slice(&said)?)
}

/// Why this game cannot be kept, if that can be told.
fn check(first: i32, survey: &Survey, card: &dyn Card) -> Result<()> {
    ensure!(survey.root != 0, "The game has ended.");
    if !survey.strays.is_empty() {
        bail!(
            "Something else runs beside the game: {}.",
            survey.strays.join(", ")
        );
    }
    // CRIU writes them down, and then cannot bring them back (Linux 7.4).
    ensure!(!survey.is_32_bit, HAS_32_BIT);
    card.check(first, survey)?;
    if survey.windows().next().is_some() {
        bail!(window::NOT_YET);
    }
    Ok(())
}

/// Whether so much can be written to `place`, and more stays free.
fn room_for(place: &Path, bytes: u64) -> Result<()> {
    let free = place::free(place)?;
    let needed = bytes + KEEP_FREE;
    ensure!(
        free >= needed,
        "The disk for suspended games has {} MB free, and {} MB are needed.",
        free >> 20,
        needed >> 20
    );
    Ok(())
}

/// Keep the game in the room of process `first` in `place`. `stands` is called as
/// soon as it stands still, which it does until what this returns is dropped.
pub fn save(
    first: i32,
    tools: &Tools,
    place: &Path,
    about: About,
    card: &dyn Card,
    stands: impl FnOnce(),
) -> Result<Stopped> {
    let mut survey = look(first, tools, &about.runtime)?;
    // Before its window goes, which would be for nothing.
    card.check(first, &survey)?;
    let is_away = survey.windows().next().is_some();
    if is_away {
        survey = window::let_go(first, tools, &about.runtime)?;
    }
    // Now, while it runs, as the desktop may need a moment for that.
    let done = card
        .has_let_go(first)
        .and_then(|()| save_as_it_is(first, tools, place, about, card, stands, survey, is_away));
    if done.is_err() {
        window::take_again(first);
    }
    done
}

#[allow(clippy::too_many_arguments)]
fn save_as_it_is(
    first: i32,
    tools: &Tools,
    place: &Path,
    about: About,
    card: &dyn Card,
    stands: impl FnOnce(),
    survey: Survey,
    is_away: bool,
) -> Result<Stopped> {
    check(first, &survey, card)?;
    let key = key::new()?;
    let sealed = key::seal(&about.id, &key)?;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(place)?;
    // An earlier one of this launch, which has gone on since.
    let dir = place.join(&about.id);
    let _ = std::fs::remove_dir_all(&dir);
    // Also what an unfinished one has left, which may not be whole.
    place::clean(place);
    // While the game runs, so that it does not stand still for that.
    let root = seen(first, "/");
    let kept = Kept::of(place);
    let mut before = record::files(&about, &survey, &root, &Files::new())?;
    let of_game = survey.memory + card.size(first, &survey)?;
    room_for(place, of_game + record::to_keep(&before, &kept))?;
    record::keep(&mut before, &kept, &root)?;

    let part = dir.with_extension("part");
    let _ = std::fs::remove_dir_all(&part);
    std::fs::DirBuilder::new().mode(0o700).create(&part)?;
    let _held = place::hold(&part)?;
    let mut stands = Some(stands);
    let mut stopped = None;
    let mut work = || -> Result<u64> {
        let mut game = dump(
            first,
            tools,
            &about,
            &survey,
            &part.join(GAME),
            &key,
            card,
            || {
                if let Some(stands) = stands.take() {
                    stands();
                }
            },
        )?;
        stopped = Some(Stopped {
            first,
            tools: tools.clone(),
            bytes: 0,
            is_away,
        });
        // Now that nothing changes any more.
        let now = look(first, tools, &about.runtime)?;
        check(first, &now, card)?;
        let on_card = card.take_out(first, &now, &mut game)?;
        tmp::save(&root, &mut game)?;
        let mut files = record::files(&about, &now, &root, &before)?;
        room_for(place, record::to_keep(&files, &kept))?;
        record::keep(&mut files, &kept, &root)?;
        let versions = (!now.card.is_empty()).then(|| card.versions());
        let mut record = Record::new(about.clone(), &now, versions);
        record.on_card = on_card;
        let seal = place::write(&part, &record, &files)?;
        game.add_bytes(SEAL, &seal)?;
        game.add_bytes("ferestre/root", now.root.to_string().as_bytes())?;
        game.add_bytes("ferestre/last", now.last.to_string().as_bytes())?;
        let bytes = game.finish()?;
        std::fs::write(part.join(KEY), &sealed)?;
        // What the game has written itself must be there too if the power goes now, or it
        // would not be as it was.
        for folder in [&about.prefix, &about.game] {
            place::flush(folder)?;
        }
        place::finish(&part, &dir)?;
        Ok(bytes)
    };
    match work() {
        Ok(bytes) => {
            let mut stopped = stopped.context("it does not stand still")?;
            stopped.bytes = bytes;
            Ok(stopped)
        }
        Err(error) => {
            let _ = std::fs::remove_dir_all(&part);
            // It may have its name already, and then not be on the disk for certain.
            let _ = std::fs::remove_dir_all(&dir);
            Err(error.context(FAILED))
        }
    }
}

/// Have CRIU write the processes to a new file, and leave them standing.
#[allow(clippy::too_many_arguments)]
fn dump(
    first: i32,
    tools: &Tools,
    about: &About,
    survey: &Survey,
    to: &Path,
    key: &crate::store::Key,
    card: &dyn Card,
    mut stands: impl FnMut(),
) -> Result<Writer> {
    let users = about.prefix.join("pfx/drive_c/users");
    let options = [
        format!("--tree={}", survey.root),
        "--leave-stopped".into(),
        // To find the names of folders that are watched for changes.
        "--force-irmap".into(),
        "--irmap-scan-path=/dev/input".into(),
        "--irmap-scan-path=/dev".into(),
        format!("--irmap-scan-path={}", users.display()),
    ];
    for _ in 0..TRIES {
        let desk = Desk::new(first, "streamer-capture.sock")?;
        // What speaks against it now: a reason, or only a bad moment.
        let mut not_ready = None;
        let mut writer = Writer::new(to, key)?;
        let done = std::thread::scope(|scope| {
            let mut capture = None;
            let mut writer = Some(&mut writer);
            let done = desk.run(
                tools,
                "dump",
                &options,
                |step| {
                    if step == "network-lock" {
                        stands();
                        not_ready = match card.is_ready(first) {
                            Ok(true) => None,
                            Ok(false) => Some(Ok(())),
                            Err(error) => Some(Err(error)),
                        };
                    }
                    not_ready.is_none()
                },
                || {
                    if let Some(from) = accept(&desk.streams)? {
                        let writer = writer.take().context("CRIU came twice")?;
                        capture = Some(scope.spawn(move || streamer::capture(from, writer)));
                    }
                    Ok(())
                },
            )?;
            let captured = capture.map(|it| it.join());
            anyhow::Ok((done, captured))
        });
        let (done, captured) = done?;
        if done {
            captured
                .context("CRIU wrote nothing")?
                .unwrap_or_else(|_| bail!("reading from CRIU stopped"))?;
            for entry in std::fs::read_dir(desk.file(""))? {
                let entry = entry?;
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.starts_with("wine-") {
                    let content = std::fs::read(entry.path())?;
                    writer.add_bytes(&format!("{BESIDE}{name}"), &content)?;
                }
            }
            desk.clear();
            return Ok(writer);
        }
        let (log, errors) = (desk.log(), desk.errors());
        desk.clear();
        if let Some(Ok(Err(error))) = captured {
            return Err(error);
        }
        let is_soon = match not_ready {
            Some(why) => why.map(|()| true)?,
            None => false,
        };
        if !is_soon && !ON_THE_WAY.iter().any(|it| log.contains(it)) {
            bail!("CRIU: {errors}");
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    bail!("its programs do not stop talking to each other")
}
