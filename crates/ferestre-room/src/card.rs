//! The part of a save that belongs to the graphics card: `ferestre-vram` says what that
//! is and builds it again (`whole`), and here it goes into streams of the save, which
//! are encrypted and sealed like all of it.

use crate::room::{self, own, NOTES};
use crate::store::{Buffer, Reader, Writer, PIECE};
use crate::survey::Survey;
use anyhow::{bail, ensure, Context, Result};
use ferestre_vram::whole::{self, Pieces, Refused, State};
use std::path::Path;
use std::sync::Mutex;

/// What makes other graphics cards refused.
pub const NOT_YET: &str =
    "What this game has on the graphics card cannot be kept over a restart yet.";
/// It is there, but not in a way that could be built again.
const NOT_NOW: &str =
    "What this game has on the graphics card could not be kept over a restart this time.";
/// Before the size of what this computer lacks.
const TOO_LARGE: &str =
    "This game cannot be kept over a restart, as this computer could not bring it back:";
/// All that it takes to build it again, but for the content.
const STATE: &str = "card/state";

pub trait Card {
    /// What the state on the card depends on: the kernel, the firmware. A save
    /// that uses the card is only used where this is the same.
    fn versions(&self) -> String;

    /// Whether the game in the room of process `first`, which runs yet, can be kept.
    fn check(&self, first: i32, survey: &Survey) -> Result<()>;

    /// How many bytes of a save its part will be, at most. The game may run.
    fn size(&self, first: i32, survey: &Survey) -> Result<u64>;

    /// The game runs, and its window has let go. Wait until the desktop has too: an error if
    /// it, or another program, still has something of the game's.
    fn has_let_go(&self, first: i32) -> Result<()>;

    /// All processes stand still for the first time. False if this is no good moment, and
    /// the next may be: they go on and are stopped again.
    fn is_ready(&self, first: i32) -> Result<bool>;

    /// All processes stand still, and stay so until this returns. Says how much of it was in
    /// the card's own memory.
    fn take_out(&self, first: i32, survey: &Survey, to: &mut Writer) -> Result<u64>;

    /// Whether that can be put back now, before anything is made for it.
    fn has_room(&self, from: &Reader) -> Result<()>;

    /// The processes are back in the room, and stand still before and after this. An error
    /// ends them.
    fn put_back(&self, first: i32, from: &Reader) -> Result<()>;
}

/// The player reads `plain`; what it was goes to the log.
fn plain(error: anyhow::Error, plain: &str) -> anyhow::Error {
    eprintln!("-- the graphics card: {error:#}");
    match error.downcast_ref::<Refused>() {
        Some(Refused::NoRoom(bytes)) => {
            let missing = (bytes >> 20) + 1;
            anyhow::anyhow!("{TOO_LARGE} it would need {missing} MB more memory than there is.")
        }
        _ => anyhow::Error::msg(plain.to_string()),
    }
}

/// For `tests/card/in-room.sh`: the call for the card that is to fail is in the variable
/// `name`. Says afterwards how many there were yet to come.
#[cfg(feature = "faults")]
fn fail<T>(name: &str, work: impl FnOnce() -> T) -> T {
    let calls = std::env::var(name).ok().and_then(|it| it.parse().ok());
    ferestre_vram::faults::fail_after(calls.unwrap_or(-1), 1);
    let done = work();
    let left = ferestre_vram::faults::fail_after(-1, 1);
    if calls.is_some() {
        eprintln!("-- {name}: {left} left");
    }
    done
}

#[cfg(not(feature = "faults"))]
fn fail<T>(_: &str, work: impl FnOnce() -> T) -> T {
    work()
}

/// AMD's cards. All else that a game has of a card is refused.
pub struct Amd;

impl Card for Amd {
    fn versions(&self) -> String {
        whole::On::now()
    }

    fn check(&self, first: i32, survey: &Survey) -> Result<()> {
        let is_known = |path: &Path| path.starts_with("/dev/dri");
        if survey.card.is_empty() {
            return Ok(());
        }
        ensure!(survey.card.iter().all(|it| is_known(it)), NOT_YET);
        whole::can_be_kept(&whole::below(first)).map_err(|it| plain(it, NOT_YET))
    }

    fn size(&self, first: i32, survey: &Survey) -> Result<u64> {
        if survey.card.is_empty() {
            return Ok(0);
        }
        whole::size(&whole::below(first)).map_err(|it| plain(it, NOT_NOW))
    }

    fn has_let_go(&self, first: i32) -> Result<()> {
        whole::has_let_go(&whole::below(first)).map_err(|it| plain(it, NOT_NOW))
    }

    fn is_ready(&self, first: i32) -> Result<bool> {
        whole::is_ready(&whole::below(first)).map_err(|it| plain(it, NOT_NOW))
    }

    fn take_out(&self, first: i32, survey: &Survey, to: &mut Writer) -> Result<u64> {
        if survey.card.is_empty() {
            return Ok(0);
        }
        let out = Out(Mutex::new(to));
        let state = fail("FAIL_OUT", || whole::take(&whole::below(first), &out));
        let to = out.0.into_inner().expect("nobody panics with it");
        ensure!(to.is_well(), "writing what is on the card stopped");
        let state = state.map_err(|it| plain(it, NOT_NOW))?;
        to.add_bytes(STATE, &state.write()?)?;
        Ok(state.on_card)
    }

    fn has_room(&self, from: &Reader) -> Result<()> {
        if !from.has(STATE) {
            return Ok(());
        }
        whole::check(&State::read(&from.bytes(STATE)?)?)
    }

    fn put_back(&self, first: i32, from: &Reader) -> Result<()> {
        if !from.has(STATE) {
            return Ok(());
        }
        let state = State::read(&from.bytes(STATE)?)?;
        fail("FAIL_IN", || {
            whole::build(&state, &In(from), &whole::below(first))
        })
    }
}

/// The library that notes what a game asks of the card. Without it nobody could build the
/// game's state there again.
const LIBRARY: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/ferestre-card-notes.so"));

/// Put it into the room's own folder.
pub fn bring_notes() -> Result<()> {
    std::fs::write(own(NOTES), LIBRARY).context("writing down the library for the card")
}

/// How a game loads that library: before all that it was to load anyway.
pub fn with_notes() -> Option<(&'static str, String)> {
    let library = room::own(NOTES);
    let before = std::env::var("LD_PRELOAD").unwrap_or_default();
    let all = format!("{}:{before}", library.display());
    let all = all.trim_end_matches(':').to_string();
    library.is_file().then_some(("LD_PRELOAD", all))
}

/// Where the user, or who starts the game, has chosen the drivers for Vulkan.
const CHOSEN: [&str; 2] = ["VK_DRIVER_FILES", "VK_ICD_FILENAMES"];
const LEFT_OUT: &str = "VK_LOADER_DRIVERS_DISABLE";

/// On an AMD card: without the Vulkan driver that draws with the processor (lavapipe). It
/// is loaded into every program that uses Vulkan if it is installed, and has things open from
/// then on that nobody can keep (`/dev/udmabuf`).
pub fn without_lavapipe() -> Option<(&'static str, String)> {
    if !whole::is_there() {
        return None;
    }
    let var = |name: &str| std::env::var(name).ok().filter(|it| !it.is_empty());
    left_out(var).map(|it| (LEFT_OUT, it))
}

fn left_out(var: impl Fn(&str) -> Option<String>) -> Option<String> {
    if CHOSEN.iter().any(|it| var(it).is_some()) {
        return None;
    }
    let mut all: Vec<String> = var(LEFT_OUT).into_iter().collect();
    all.push("*lvp*".into());
    Some(all.join(","))
}

fn stream(at: u64) -> String {
    format!("card/{at:x}")
}

struct Out<'a>(Mutex<&'a mut Writer>);

impl Pieces for Out<'_> {
    fn write(&self, at: u64, content: &mut [u8]) -> Result<()> {
        let name = stream(at);
        for part in content.chunks(PIECE) {
            let mut piece = Buffer::new(part.len());
            piece.len = part.len();
            piece.bytes().copy_from_slice(part);
            let mut to = self.0.lock().expect("nobody panics with it");
            to.add(&name, piece)?;
        }
        Ok(())
    }

    fn read(&self, _: u64, _: &mut [u8]) -> Result<()> {
        bail!("this only writes")
    }
}

struct In<'a>(&'a Reader);

impl Pieces for In<'_> {
    fn write(&self, _: u64, _: &mut [u8]) -> Result<()> {
        bail!("this only reads")
    }

    fn read(&self, at: u64, content: &mut [u8]) -> Result<()> {
        let mut done = 0;
        self.0.read(&stream(at), |piece| {
            let to = content.get_mut(done..done + piece.len());
            to.context(crate::store::DAMAGED)?.copy_from_slice(piece);
            done += piece.len();
            Ok(true)
        })?;
        ensure!(done == content.len(), crate::store::DAMAGED);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_card_of_another_kind_is_refused_with_a_reason() {
        let me = std::process::id() as i32;
        let mut survey = Survey::default();
        assert!(Amd.check(me, &survey).is_ok());
        survey.card.insert("/dev/nvidiactl".into());
        let why = Amd.check(me, &survey).unwrap_err().to_string();
        assert!(why.contains("graphics card"), "{why}");
    }

    #[test]
    fn a_game_that_is_too_large_is_refused_with_what_is_missing() {
        let error = anyhow::Error::new(Refused::NoRoom(5 << 30)).context("the card");
        let why = plain(error, NOT_NOW).to_string();
        assert!(why.contains("5121 MB more"), "{why}");
        let why = plain(anyhow::anyhow!("something else"), NOT_NOW).to_string();
        assert_eq!(why, NOT_NOW);
    }

    #[test]
    fn the_processors_driver_is_left_out_unless_somebody_has_chosen() {
        let with = |name: &'static str, value: &'static str| {
            left_out(move |it| (it == name).then(|| value.to_string()))
        };
        assert_eq!(with("", "").as_deref(), Some("*lvp*"));
        assert_eq!(with(LEFT_OUT, "*intel*").as_deref(), Some("*intel*,*lvp*"));
        assert_eq!(with(CHOSEN[0], "/x/lvp.json"), None);
        assert_eq!(with(CHOSEN[1], "/x/lvp.json"), None);
    }

    #[test]
    fn what_was_on_the_card_goes_through_the_save() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("game");
        let content = |which: u8, size: usize| -> Vec<u8> {
            (0..size).map(|it| (it / 7) as u8 ^ which).collect()
        };
        let sizes = [(0, PIECE * 3 + 5), (PIECE as u64 * 4, 4096), (1 << 40, 1)];
        let mut writer = Writer::new(&path, &[3; 32]).unwrap();
        let out = Out(Mutex::new(&mut writer));
        std::thread::scope(|scope| {
            for (which, (at, size)) in sizes.iter().enumerate() {
                let (out, content) = (&out, &content);
                scope.spawn(move || {
                    let mut content = content(which as u8, *size);
                    out.write(*at, &mut content).unwrap();
                });
            }
        });
        writer.finish().unwrap();
        let reader = Reader::open(&path, &[3; 32]).unwrap();
        for (which, (at, size)) in sizes.iter().enumerate() {
            let mut back = vec![0; *size];
            In(&reader).read(*at, &mut back).unwrap();
            assert!(back == content(which as u8, *size));
        }
        for size in [4095, 4097] {
            assert!(In(&reader).read(sizes[1].0, &mut vec![0; size]).is_err());
        }
        assert!(In(&reader).read(77, &mut [0]).is_err());
    }
}
