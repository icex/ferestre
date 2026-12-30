//! A kept game goes on: a new room, everything in it as it was, and then the
//! processes. Only when all of that is right is the save used up, and only then do
//! they run.

use crate::card::Card;
use crate::criu::{accept, Desk, Tools};
use crate::kept::{self, Kept};
use crate::place::{self, Save, Tried, GAME, KEY};
use crate::record::{About, Computer, Ready, Why};
use crate::room::{self, Ahead, Room};
use crate::save::{go_on, BESIDE};
use crate::store::{self, Reader};
use crate::streamer::{self, Trouble};
use crate::{key, sys, tmp, window};
use anyhow::{anyhow, bail, Context, Result};
use ferestre_vram::whole::Refused;
use std::fs::File;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Why a kept game cannot go on, if anything speaks against it. `about` has the
/// folders where they are now.
pub fn check(save: &Save, about: &About, card: &dyn Card) -> Result<Ready, Why> {
    let damaged = |error: anyhow::Error| Why::Damaged(format!("{error:#}"));
    save.record.check(&Computer::this(), &card.versions())?;
    let files = save.files().map_err(damaged)?;
    let place = save.dir.parent().unwrap_or(&save.dir);
    save.record.check_files(&files, about, &Kept::of(place))
}

/// Errors that have nothing to do with the save, and what to say of them. Some come from the
/// new room, so they are only text.
const PASSES: [(&str, &str); 7] = [
    (room::NO_ROOM[0], NO_ROOM),
    (room::NO_ROOM[1], NO_ROOM),
    (
        key::NO_ANSWER,
        "The system's service for keys does not answer, and without its key the game cannot be \
         read. Wait a moment, then try again.",
    ),
    ("(os error 28)", place::FULL),
    // Too much for this user.
    ("(os error 122)", place::FULL),
    (
        "(os error 12)",
        "Too little memory is free. Close something and try again.",
    ),
    (RESUMED, "It is being resumed already."),
];
const NO_ROOM: &str = "This system does not let a program make a private room any more, which the \
                       game needs. Allow that again, then try again.";
/// Errors that will be the same each time.
const DAMAGED: [&str; 3] = [store::DAMAGED, key::NOT_READ, place::ANOTHERS];
const RESUMED: &str = "The game is being resumed already.";

/// Why a kept game did not come back, by the error that came of it.
pub fn why(error: &anyhow::Error) -> Why {
    let detail = format!("{error:#}");
    // Before anything was changed.
    match error.downcast_ref::<Refused>() {
        Some(Refused::NoRoom(bytes)) => {
            return Why::NotNow(format!(
                "The computer has too little free memory for this game, also for what does not \
                 fit on the graphics card: {} MB more are needed. Close other games and programs, \
                 then try again.",
                (bytes >> 20) + 1
            ))
        }
        Some(Refused::Changed(_)) => return Why::CardVersions,
        None => {}
    }
    if DAMAGED.iter().any(|it| detail.contains(it)) {
        return Why::Damaged(detail);
    }
    match PASSES.iter().find(|(it, _)| detail.contains(it)) {
        Some((_, text)) => Why::NotNow(text.to_string()),
        None if error.is::<OnCard>() => Why::Card(detail),
        None => Why::Failed(detail),
    }
}

/// Goes with an error of the graphics card.
#[derive(Debug)]
struct OnCard;

impl std::fmt::Display for OnCard {
    fn fmt(&self, to: &mut std::fmt::Formatter) -> std::fmt::Result {
        to.write_str("the graphics card")
    }
}

/// What came of a resume.
pub enum Resumed {
    /// The game runs in this room.
    Yes(Room),
    /// It does not, and why. Nothing of it runs.
    No(Why),
}

/// Bring the game back. Only for a program with one thread.
pub fn resume(save: &Save, about: &About, tools: &Tools, card: &dyn Card) -> Result<Resumed> {
    let Some(held) = place::hold(&save.dir)? else {
        bail!(RESUMED);
    };
    // Written down first: whatever ends this program must count too.
    let mut tried = save.begin()?;
    let done = bring_back(save, &mut tried, held, about, tools, card);
    match &done {
        Ok(Resumed::Yes(_)) => {}
        Ok(Resumed::No(why)) => tried.came_to(why),
        Err(error) => tried.came_to(&why(error)),
    }
    done
}

fn bring_back(
    save: &Save,
    tried: &mut Tried,
    held: File,
    about: &About,
    tools: &Tools,
    card: &dyn Card,
) -> Result<Resumed> {
    let ready = match check(save, about, card) {
        Ok(ready) => ready,
        Err(why) => return Ok(Resumed::No(why)),
    };
    let key = std::fs::read(save.dir.join(KEY))?;
    let key = key::open(&save.record.about.id, &key)?;
    let game = Arc::new(Reader::open(&save.dir.join(GAME), &key)?);
    save.is_of(&game)?;
    card.has_room(&game)?;

    let number = |stream: &str| -> Result<i64> {
        Ok(String::from_utf8(game.bytes(stream)?)?.trim().parse()?)
    };
    let (root, last) = (number("ferestre/root")? as i32, number("ferestre/last")?);
    let clock = String::from_utf8(game.bytes(&format!("{BESIDE}wine-clock.txt"))?)?;
    let mut clock = clock.split_whitespace().map(str::parse::<i64>);
    let mut ahead = |which| -> Result<i64> {
        let was = clock.next().context("the clock was not kept")??;
        Ok(was - sys::now(which))
    };
    let ahead = Ahead {
        monotonic: ahead(libc::CLOCK_MONOTONIC)?,
        boot: ahead(libc::CLOCK_BOOTTIME)?,
    };

    let work = save.dir.join("old");
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir(&work)?;
    let place = save.dir.parent().context("no folder")?;
    let room = Room::make(ahead, &[about.prefix.clone(), about.game.clone()], || {
        kept::lay_over(&Kept::of(place), &ready.old, &ready.moved, &work)?;
        // Room for CRIU's own processes above the game's.
        std::fs::write("/proc/sys/kernel/ns_last_pid", (last + 1000).to_string())?;
        // The room has the folder for as long as it is there.
        std::mem::forget(held);
        Ok(())
    })?;
    match fill(&room, root, save, tried, game, tools, card) {
        Ok(()) => Ok(Resumed::Yes(room)),
        Err(error) => {
            room.end();
            Err(error)
        }
    }
}

fn fill(
    room: &Room,
    root: i32,
    save: &Save,
    tried: &mut Tried,
    game: Arc<Reader>,
    tools: &Tools,
    card: &dyn Card,
) -> Result<()> {
    tmp::restore(&room.path("/"), &game)?;
    window::point(&room.path(crate::room::OWN));
    let desk = Desk::new(room.first, "streamer-serve.sock")?;
    for stream in game.names() {
        if let Some(name) = stream.strip_prefix(BESIDE) {
            std::fs::write(desk.file(name), game.bytes(stream)?)?;
        }
    }
    name_server(room, &save.record.about.prefix.join("pfx"))?;
    let trouble = Trouble::default();
    let done = desk.run(
        tools,
        "restore",
        // They stand still when CRIU has ended: what is on the graphics card is put back
        // by one of their own threads, which CRIU holds until then.
        &["--restore-detached".into(), "--leave-stopped".into()],
        |step| step != "post-restore" || !trouble.is_there(),
        || {
            if let Some(from) = accept(&desk.streams)? {
                let (game, trouble) = (Arc::clone(&game), trouble.clone());
                std::thread::spawn(move || {
                    if let Err(error) = streamer::serve(from, game, &trouble) {
                        trouble.note(&error);
                    }
                });
            }
            Ok(())
        },
    )?;
    let errors = desk.errors();
    desk.clear();
    if let Some(what) = trouble.what() {
        bail!("{what}");
    }
    if !done {
        return Err(anyhow!("CRIU: {errors}"));
    }
    if save.record.card.is_some() {
        // For whoever finds it if this program ends on the way. It stays until the save is
        // used up.
        let why = Why::Card("it ended on the way".into());
        tried.came_to(&why);
        save.note(&why);
    }
    card.put_back(room.first, &game).context(OnCard)?;
    room.is_back(root)?;
    // Whoever has run once must not come back as it was before.
    let used = save.use_up()?;
    go_on(room.first, tools)?;
    // It may have ended by now, which is its own affair.
    let _ = room.goes_on();
    window::take_again(room.first);
    // The memory is in memory now. What else is in there may still be seen.
    let _ = std::fs::remove_file(used.join(GAME));
    Ok(())
}

/// Wine finds its server by the numbers of the prefix's folder and its device.
/// The device can have another one now.
fn name_server(room: &Room, prefix: &Path) -> Result<()> {
    let now = room.path(prefix).metadata()?;
    let wanted = format!("server-{:x}-{:x}", now.dev(), now.ino());
    // Safety: it only returns a number.
    let wine = PathBuf::from(format!("/tmp/.wine-{}", unsafe { libc::getuid() }));
    rename_server(&room.path(wine), &wanted)
}

/// The folder itself gets the new name, as Wine wants no link there. What the game
/// has open is found by the old one. This can be the case more than once.
fn rename_server(wine: &Path, wanted: &str) -> Result<()> {
    let there = std::fs::read_dir(wine).into_iter().flatten().flatten();
    let servers: Vec<PathBuf> = there
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .is_some_and(|it| it.to_string_lossy().starts_with("server-"))
        })
        .collect();
    let new = wine.join(wanted);
    let [old] = servers.as_slice() else {
        return Ok(());
    };
    if *old != new {
        if new.is_symlink() {
            std::fs::remove_file(&new)?;
        }
        std::fs::rename(old, &new)?;
        std::os::unix::fs::symlink(wanted, old)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_passes_is_told_from_what_does_not() {
        let full = std::io::Error::from_raw_os_error(libc::ENOSPC);
        let closed = std::io::Error::from_raw_os_error(libc::EPERM);
        // As it comes out of a room that could not be made.
        let from_room = format!("The game's private room could not be made: {full}");
        for (error, passes) in [
            (anyhow!(full).context("writing"), true),
            (anyhow!(from_room), true),
            (anyhow!(closed).context(room::NO_ROOM[0]), true),
            (anyhow!("Connection refused").context(key::NO_ANSWER), true),
            (anyhow!(RESUMED), true),
            (anyhow!(Refused::NoRoom(3 << 30)).context("the card"), true),
            (anyhow!(Refused::Changed(vec!["Linux".into()])), true),
            (anyhow!("CRIU: it does not fit"), false),
        ] {
            assert_eq!(why(&error).may_pass(), passes, "{error:#}");
        }
        let card = why(&anyhow!("Invalid argument").context(OnCard));
        assert!(matches!(card, Why::Card(_)));
        for damaged in [
            // Also where the card was to get it.
            anyhow!(store::DAMAGED).context(OnCard),
            anyhow!("{} (exit status 1)", key::NOT_READ),
            anyhow!(place::ANOTHERS),
        ] {
            assert!(matches!(why(&damaged), Why::Damaged(_)), "{damaged:#}");
        }
    }

    #[test]
    fn wine_finds_its_server_after_any_number_of_restarts() {
        let wine = tempfile::tempdir().unwrap();
        let wine = wine.path();
        std::fs::create_dir(wine.join("server-1-a")).unwrap();
        std::fs::write(wine.join("server-1-a/lock"), "x").unwrap();
        let all = ["server-1-a", "server-2-a", "server-3-a"];
        for (at, wanted) in [0, 1, 2, 0, 0, 2, 1].map(|at| (at, all[at])) {
            rename_server(wine, wanted).unwrap();
            assert!(!wine.join(wanted).is_symlink(), "{at}");
        }
        for name in all {
            assert_eq!(std::fs::read(wine.join(name).join("lock")).unwrap(), b"x");
        }
    }
}
