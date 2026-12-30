//! `ferestre-room`: what Ferestre starts a game with, and brings it back with after
//! a restart. Not for people: see the crate's documentation.

use anyhow::{bail, Context, Result};
use ferestre_room::card::Amd;
use ferestre_room::place::{self, Save};
use ferestre_room::record::About;
use ferestre_room::restore::{self, Resumed};
use ferestre_room::room::{self, Ahead, Room};
use ferestre_room::{hook, key, save, survey, Tools};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const USAGE: &str = "\
usage:
  ferestre-room check                                 can this system do it?
  ferestre-room start STATE -- COMMAND...             run a game in a room
  ferestre-room resume STATE SAVE CRIU ABOUT [-- COMMAND...]
                                                      bring a kept one back. COMMAND, which
                                                      once started it, is not run
  ferestre-room enter [--rights] PID -- COMMAND...    run something in a room
  ferestre-room save STATE PLACE CRIU ABOUT           keep a game, and end it
  ferestre-room clean PLACE
STATE is a file that says where the room is, and ABOUT one that says which game it is.";

fn main() -> ExitCode {
    match run() {
        Ok(code) => ExitCode::from(code as u8),
        Err(error) => {
            eprintln!("-- {error:#}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<i32> {
    let words: Vec<OsString> = std::env::args_os().skip(1).collect();
    let (what, rest) = words.split_first().context(USAGE)?;
    let split = rest.iter().position(|word| word == "--");
    let (options, command) = match split {
        Some(at) => (&rest[..at], &rest[at + 1..]),
        None => (rest, &[][..]),
    };
    let paths: Vec<PathBuf> = options.iter().map(PathBuf::from).collect();
    match (what.to_str(), paths.as_slice()) {
        (Some("check"), []) => {
            key::check()?;
            room::check()?;
        }
        (Some("start"), [state]) => return start(state, command),
        (Some("resume"), [state, dir, criu, about]) => return resume(state, dir, criu, about),
        (Some("enter"), [first]) => return room::enter(number(first)?, false, command),
        (Some("enter"), [rights, first]) if rights == Path::new("--rights") => {
            return room::enter(number(first)?, true, command)
        }
        (Some("save"), [state, place, criu, about]) => {
            let first = first(&std::fs::read_to_string(state)?)?;
            let tools = tools(criu)?;
            let stopped = save::save(first, &tools, place, read(about)?, &Amd, || {})?;
            println!("{}", stopped.bytes);
            // Before it goes on, so that nothing it does then speaks against the save.
            stopped.end();
        }
        (Some("clean"), [place]) => place::clean(place),
        // In a room, by this program.
        (Some("tree"), []) => room::tree(command)?,
        (Some("tree"), _) => room::tree(rest)?,
        (Some("survey"), libraries) => {
            println!("{}", serde_json::to_string(&survey(libraries)?)?);
        }
        (Some("go-on"), []) => room::go_on(),
        (Some("hook"), [script]) => return Ok(i32::from(!hook(script)?)),
        _ => bail!("{USAGE}"),
    }
    Ok(0)
}

fn number(word: &Path) -> Result<i32> {
    word.to_str().and_then(|it| it.parse().ok()).context(USAGE)
}

/// The first process by what [`tell`] wrote.
fn first(state: &str) -> Result<i32> {
    let number = state.split_whitespace().next();
    number.and_then(|it| it.parse().ok()).context("no room")
}

fn read(about: &Path) -> Result<About> {
    Ok(serde_json::from_slice(&std::fs::read(about)?)?)
}

fn tools(criu: &Path) -> Result<Tools> {
    Ok(Tools {
        room: std::env::current_exe()?,
        criu: criu.into(),
    })
}

/// Say where the room is: the number of its first process, and when that started.
fn tell(state: &Path, room: &Room) -> Result<()> {
    let new = state.with_extension("new");
    std::fs::write(&new, format!("{} {}\n", room.first, room.started()?))?;
    Ok(std::fs::rename(new, state)?)
}

fn start(state: &Path, command: &[OsString]) -> Result<i32> {
    let room = Room::make(Ahead::default(), &room::named(command), || Ok(()))?;
    tell(state, &room)?;
    room.start(command)?;
    room.wait()
}

/// If the kept game cannot go on, say why, here and beside the save. There is no STATE then.
fn resume(state: &Path, dir: &Path, criu: &Path, about: &Path) -> Result<i32> {
    let _ = std::fs::remove_file(state);
    let save = Save::open(dir)?;
    let why = match restore::resume(&save, &read(about)?, &tools(criu)?, &Amd) {
        Ok(Resumed::Yes(room)) => {
            tell(state, &room)?;
            return room.wait();
        }
        Ok(Resumed::No(why)) => {
            if let Some(detail) = why.detail() {
                eprintln!("-- {detail}");
            }
            why
        }
        Err(error) => {
            eprintln!("-- {error:#}");
            restore::why(&error)
        }
    };
    eprintln!("-- {}", why.text());
    if save.dir.is_dir() {
        save.note(&why);
    }
    Ok(1)
}
