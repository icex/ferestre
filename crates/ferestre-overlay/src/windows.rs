//! The game's window, whichever program it is.
//!
//! X11 has the first word: a game with an X11 window is looked for, followed and
//! brought back through X11 alone, on every desktop. Only while no X11 window is
//! active does KWin say which other one is, and that counts only for a launch
//! whose game has a Wayland window. From then on each question goes to the side
//! that the window is from.
//!
//! A game that is a Linux program can have a window of either, and may not be
//! the only program of its launch with one: see [`Windows::program`].

use std::path::Path;
use std::rc::Rc;

use anyhow::{Context, Result};
use ferestre_core::bar::{is_windows_program, names_its_window, native, shows_game, StopResult};
use gtk::gdk;
use gtk::prelude::*;

use crate::game::{output_of, GameWindow, Lookup, Output, Program, Rect, WindowId};
use crate::kwin::Kwin;

/// A launch whose game is looked for.
#[derive(Clone, Copy)]
pub struct Of<'a> {
    /// Its folder, FERESTRE_BAR_DIR.
    pub folder: &'a Path,
    /// See [`ferestre_core::bar::Launch::native`].
    pub may_be_native: bool,
}

pub struct Windows {
    pub x11: Lookup,
    /// Only where the bar is a layer-shell surface: an X11 window of ours is not
    /// sure to be over a Wayland one, nor to get its input.
    kwin: Option<Rc<Kwin>>,
    wines: native::Wines,
}

impl Windows {
    pub fn new(x11: Lookup, kwin: Option<Rc<Kwin>>) -> Self {
        if let Some(kwin) = &kwin {
            kwin.listen();
        }
        Windows {
            x11,
            kwin,
            wines: native::Wines::default(),
        }
    }

    /// The active window and its process, as KWin knows them.
    fn active_wayland(&self) -> Option<(u32, u32)> {
        let kwin = self.kwin.as_ref()?;
        if self.x11.active_client().is_some() {
            return None;
        }
        kwin.active()
    }

    /// The process of the active window.
    pub fn active_process(&self) -> Result<u32> {
        match self.active_wayland() {
            Some((_, pid)) => Ok(pid),
            None => Ok(self.x11.active_process()?.1),
        }
    }

    /// The active window, if it is the game of this launch.
    pub fn active_game(&self, of: Of) -> Result<GameWindow> {
        let (id, pid) = match self.active_wayland() {
            Some((id, pid)) => (WindowId::Kwin(id), pid),
            None => {
                let (id, pid) = self.x11.active_process()?;
                (WindowId::X11(id), pid)
            }
        };
        let program = self.program(id, pid, of);
        self.game(
            id,
            of,
            program.context("the active window is not this game's")?,
        )
    }

    fn game(&self, id: WindowId, of: Of, program: Program) -> Result<GameWindow> {
        let (output, visible) = self.place(id)?;
        Ok(GameWindow {
            id,
            output,
            visible,
            folder: of.folder.into(),
            may_be_native: of.may_be_native,
            program,
        })
    }

    fn place(&self, id: WindowId) -> Result<(Output, Rect)> {
        match id {
            WindowId::X11(id) => self.x11.place(id),
            WindowId::Kwin(id) => {
                let place = self.kwin.as_ref().and_then(|kwin| kwin.place(id));
                let place = place.context("the game has no window any more")?;
                output_of(place, &monitors()).context("the game is on no output")
            }
        }
    }

    /// What the program behind a window is, if it is this launch's game. With
    /// Wine that is known by the launch's folder in its environment.
    fn program(&self, id: WindowId, pid: u32, of: Of) -> Option<Program> {
        let proc = Path::new("/proc");
        let is_wines = || match id {
            WindowId::X11(_) => native::is_marked(proc, pid, of.folder),
            WindowId::Kwin(_) => is_the_games(proc, pid, of.folder),
        };
        if !of.may_be_native {
            return is_wines().then_some(Program::Wine);
        }
        if names_its_window(of.folder) {
            // Ferestre's Gamescope shows either kind. Only Wine keeps the pads
            // from its games.
            return is_wines().then(|| match self.wines.runs_in(proc, of.folder) {
                true => Program::Wine,
                false => Program::Native { sandboxed: false },
            });
        }
        let program = Program::Native {
            sandboxed: !native::is_marked(proc, pid, of.folder),
        };
        let is_windows = is_windows_program(proc, pid);
        if is_windows || self.wines.runs_in(proc, of.folder) {
            if is_wines() {
                return Some(Program::Wine);
            }
            // Another Wine, in a sandbox that the wrapper made.
            let apart = is_windows && program == Program::Native { sandboxed: true };
            return (apart && native::belongs_to(proc, pid, of.folder)).then_some(program);
        }
        let is_game = native::belongs_to(proc, pid, of.folder)
            && native::may_be_the_game(proc, pid, of.folder)
            && !self.is_beside_the_game(id, pid, of);
        is_game.then_some(program)
    }

    /// Whether another program of the launch shows the game, going by their
    /// windows: a small launcher can stay beside the game that it started, and
    /// a game can start a program with a window as large as its own.
    fn is_beside_the_game(&self, id: WindowId, pid: u32, of: Of) -> bool {
        let proc = Path::new("/proc");
        let share = |id| self.share(id).unwrap_or(0.0);
        let own = share(id);
        self.all().into_iter().any(|(other, its)| {
            its != pid
                && self.is_shown(other)
                && native::belongs_to(proc, its, of.folder)
                && native::may_be_the_game(proc, its, of.folder)
                && is_the_game_rather(own, share(other), || native::is_started_by(proc, pid, its))
        })
    }

    /// How much of its output a window takes. X11 and KWin can measure in
    /// different units.
    fn share(&self, id: WindowId) -> Option<f64> {
        let (output, visible) = self.place(id).ok()?;
        Some(visible.area() as f64 / output.rect.area().max(1) as f64)
    }

    /// Every program's window and its process, as both sides know them.
    fn all(&self) -> Vec<(WindowId, u32)> {
        let clients = self.x11.clients().unwrap_or_default().into_iter();
        let x11 = clients.filter_map(|id| Some((WindowId::X11(id), self.x11.pid(id).ok()??)));
        let kwin = self.kwin.as_ref().map(|kwin| kwin.all());
        let kwin = kwin.into_iter().flatten();
        x11.chain(kwin.map(|(id, pid)| (WindowId::Kwin(id), pid)))
            .collect()
    }

    /// The window a game has made in place of this one, once this one is gone.
    /// A game that only hides its window and shows it again gets another one from
    /// Wine's Wayland driver, where X11 keeps the same.
    pub fn next_of(&self, game: &GameWindow) -> Option<GameWindow> {
        if self.exists(game.id) || self.is_over(game) {
            return None;
        }
        let of = Of {
            folder: &game.folder,
            may_be_native: game.may_be_native,
        };
        // Another one of its windows can be a small one.
        self.wayland_windows(of)
            .filter(|(id, _)| self.is_shown(WindowId::Kwin(*id)))
            .filter_map(|(id, program)| self.game(WindowId::Kwin(id), of, program).ok())
            .max_by_key(|game| game.visible.area())
    }

    /// The largest window of this launch's game, also a minimized one.
    pub fn window_of(&self, of: Of) -> Option<WindowId> {
        let is_its = |id, pid| self.program(WindowId::X11(id), pid, of).is_some();
        if let Some(id) = self.x11.window_of(is_its) {
            return Some(WindowId::X11(id));
        }
        let kwin = self.kwin.as_ref()?;
        self.wayland_windows(of)
            .max_by_key(|(id, _)| kwin.place(*id).map_or(0, Rect::area))
            .map(|(id, _)| WindowId::Kwin(id))
    }

    fn wayland_windows<'a>(&'a self, of: Of<'a>) -> impl Iterator<Item = (u32, Program)> + 'a {
        let all = self.kwin.as_ref().map(|kwin| kwin.all());
        all.into_iter().flatten().filter_map(move |(id, pid)| {
            let program = self.program(WindowId::Kwin(id), pid, of)?;
            Some((id, program))
        })
    }

    /// Asks a game that is a Linux program to close its window, which is what
    /// its own title bar would do. `None` where Wine is to be asked.
    pub fn close_native(&self, of: Of) -> Option<StopResult> {
        if !of.may_be_native || names_its_window(of.folder) {
            return None;
        }
        let Some(window) = self.window_of(of) else {
            let is_wine = self.wines.runs_in(Path::new("/proc"), of.folder);
            return (!is_wine).then_some(StopResult::Nothing);
        };
        let pid = match window {
            WindowId::X11(id) => self.x11.pid(id).ok()?,
            WindowId::Kwin(id) => {
                let all = self.kwin.as_ref()?.all().into_iter();
                all.into_iter().find(|(it, _)| *it == id).map(|it| it.1)
            }
        };
        if self.program(window, pid?, of)? == Program::Wine {
            return None;
        }
        let asked = match window {
            WindowId::X11(id) => self.x11.close(id).unwrap_or(false),
            WindowId::Kwin(id) => self.kwin(|kwin| kwin.close(id)),
        };
        Some(if asked {
            StopResult::Asked
        } else {
            StopResult::Unavailable
        })
    }

    /// Whether the game has no window, and will not have another.
    pub fn is_over(&self, game: &GameWindow) -> bool {
        let another = matches!(game.id, WindowId::Kwin(_)) && game.folder.is_dir();
        !another && !self.exists(game.id)
    }

    /// The active window, as the side knows it that `game` is from.
    pub fn active_client(&self, game: WindowId) -> Option<WindowId> {
        match game {
            WindowId::X11(_) => self.x11.active_client().map(WindowId::X11),
            WindowId::Kwin(_) => {
                let (id, _) = self.kwin.as_ref()?.active()?;
                Some(WindowId::Kwin(id))
            }
        }
    }

    /// The desktop on screen, in the numbers of the side that `game` is from.
    pub fn current_desktop(&self, game: WindowId) -> Option<u32> {
        match game {
            WindowId::X11(_) => self.x11.current_desktop(),
            WindowId::Kwin(_) => self.kwin.as_ref()?.current_desktop(),
        }
    }

    pub fn is_on_another(&self, window: WindowId, desktop: u32) -> bool {
        match window {
            WindowId::X11(id) => self.x11.is_on_another(id, desktop),
            WindowId::Kwin(id) => self.kwin(|kwin| kwin.is_on_another(id, desktop)),
        }
    }

    pub fn exists(&self, window: WindowId) -> bool {
        match window {
            WindowId::X11(id) => self.x11.exists(id),
            WindowId::Kwin(id) => self.kwin(|kwin| kwin.exists(id)),
        }
    }

    pub fn is_shown(&self, window: WindowId) -> bool {
        match window {
            WindowId::X11(id) => self.x11.is_shown(id),
            WindowId::Kwin(id) => self.kwin(|kwin| kwin.is_shown(id)),
        }
    }

    pub fn activate(&self, window: WindowId) {
        match window {
            WindowId::X11(id) => {
                let _ = self.x11.activate(id);
            }
            WindowId::Kwin(id) => {
                if let Some(kwin) = &self.kwin {
                    kwin.activate(id);
                }
            }
        }
    }

    /// Whether an X11 screen locker is over the game. A Wayland compositor keeps
    /// everything under its lock screen by itself.
    pub fn is_locked_over(&self, game: &GameWindow) -> bool {
        game.id
            .x11()
            .is_some_and(|id| self.x11.is_locked_over(id, game.visible))
    }

    fn kwin(&self, ask: impl Fn(&Kwin) -> bool) -> bool {
        self.kwin.as_ref().is_some_and(|kwin| ask(kwin))
    }
}

/// Whether the process behind a Wayland window is this launch's game, when
/// that is one of Wine's.
fn is_the_games(proc: &Path, pid: u32, bar_dir: &Path) -> bool {
    native::is_marked(proc, pid, bar_dir) && shows_game(proc, bar_dir, pid)
}

/// Whether the other one of two windows of a launch is the game's, by how much
/// of the screen each takes. The larger one is. Of two that are as large it is
/// the one whose program started the other.
fn is_the_game_rather(own: f64, other: f64, is_started_by_it: impl Fn() -> bool) -> bool {
    /// A panel or a title bar can take this much from one of them.
    const ALIKE: f64 = 0.05;
    other > own + ALIKE || (other > own - ALIKE && is_started_by_it())
}

/// The outputs in the compositor's own coordinates, which KWin uses too.
fn monitors() -> Vec<Output> {
    let Some(display) = gdk::Display::default() else {
        return Vec::new();
    };
    let all = display.monitors();
    all.iter::<gdk::Monitor>()
        .filter_map(Result::ok)
        .map(|monitor| {
            let area = monitor.geometry();
            Output {
                name: monitor.connector().unwrap_or_default().into(),
                rect: Rect {
                    x: area.x(),
                    y: area.y(),
                    width: area.width(),
                    height: area.height(),
                },
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferestre_core::bar::start_time;

    #[test]
    fn the_larger_window_is_the_games_and_of_two_alike_the_first() {
        let rather = |own, other, first| is_the_game_rather(own, other, || first);
        // The game beside its launcher, and the launcher beside the game.
        assert!(!rather(1.0, 0.25, true));
        assert!(rather(0.25, 1.0, false));
        // A program as large that the game started, and the game itself.
        assert!(rather(1.0, 1.0, true) && rather(1.0, 0.97, true));
        assert!(!rather(1.0, 1.0, false));
    }

    #[test]
    fn a_program_with_the_launchs_folder_is_not_yet_the_game() {
        let root = std::env::temp_dir().join(format!("overlay-windows-{}", std::process::id()));
        let (folder, other) = (root.join("bar/a"), root.join("bar/b"));
        let process = |pid: u32, program: &str, of: &Path| {
            let dir = root.join(pid.to_string());
            std::fs::create_dir_all(&dir).unwrap();
            let stat = format!("{pid} (a) S 1 {}{pid}00 0", "0 ".repeat(17));
            std::fs::write(dir.join("stat"), stat).unwrap();
            std::fs::write(dir.join("cmdline"), "Game\0").unwrap();
            let environ = format!("FERESTRE_BAR_DIR={}\0", of.display());
            std::fs::write(dir.join("environ"), environ).unwrap();
            std::os::unix::fs::symlink(program, dir.join("exe")).unwrap();
        };
        for dir in [&folder, &other] {
            std::fs::create_dir_all(dir).unwrap();
        }
        process(41, "/wine/bin/wine64-preloader", &folder);
        process(42, "/usr/lib/firefox/firefox", &folder);
        process(43, "/usr/bin/gamescope", &folder);
        process(44, "/wine/bin/wine64-preloader", &other);
        assert_eq!(start_time(&root, 43), Some(4300));
        let games = || {
            let is = |pid: &u32| is_the_games(&root, *pid, &folder);
            (41..46).filter(is).collect::<Vec<_>>()
        };
        assert!(games().is_empty(), "its window is an X11 one");
        for (said, expected) in [
            ("", vec![41]),
            ("43 4300", vec![43]),
            ("43 4299", vec![]),
            ("hidden", vec![]),
        ] {
            std::fs::write(folder.join("wayland"), said).unwrap();
            assert_eq!(games(), expected, "{said:?}");
        }
        std::fs::remove_dir_all(root).unwrap();
    }
}
