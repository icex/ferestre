//! The game's window, whichever kind it is.
//!
//! X11 has the first word: a game with an X11 window is looked for, followed and
//! brought back through X11 alone, on every desktop. Only while no X11 window is
//! active does KWin say which other one is, and that counts only for a launch
//! whose game has a Wayland window. From then on each question goes to the side
//! that the window is from.

use std::path::Path;
use std::rc::Rc;

use anyhow::{bail, Context, Result};
use ferestre_core::bar::shows_game;
use gtk::gdk;
use gtk::prelude::*;

use crate::game::{belongs_to, output_of, GameWindow, Lookup, Output, Rect, WindowId};
use crate::kwin::Kwin;

pub struct Windows {
    pub x11: Lookup,
    /// Only where the bar is a layer-shell surface: an X11 window of ours is not
    /// sure to be over a Wayland one, nor to get its input.
    kwin: Option<Rc<Kwin>>,
}

impl Windows {
    pub fn new(x11: Lookup, kwin: Option<Rc<Kwin>>) -> Self {
        if let Some(kwin) = &kwin {
            kwin.listen();
        }
        Windows { x11, kwin }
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

    /// The active window, if it belongs to the launch with this directory.
    pub fn active_game(&self, bar_dir: &Path) -> Result<GameWindow> {
        let Some((id, pid)) = self.active_wayland() else {
            return self.x11.active_game(bar_dir);
        };
        if !is_the_games(Path::new("/proc"), pid, bar_dir) {
            bail!("the active window is not this game's");
        }
        self.wayland_game(id, bar_dir)
    }

    fn wayland_game(&self, id: u32, bar_dir: &Path) -> Result<GameWindow> {
        let place = self.kwin.as_ref().and_then(|kwin| kwin.place(id));
        let place = place.context("the game has no window any more")?;
        let (output, visible) =
            output_of(place, &monitors()).context("the game is on no output")?;
        Ok(GameWindow {
            id: WindowId::Kwin(id),
            output,
            visible,
            folder: bar_dir.into(),
        })
    }

    /// The window a game has made in place of this one, once this one is gone.
    /// A game that only hides its window and shows it again gets another one from
    /// Wine's Wayland driver, where X11 keeps the same.
    pub fn next_of(&self, game: &GameWindow) -> Option<GameWindow> {
        if self.exists(game.id) || self.is_over(game) {
            return None;
        }
        // Another one of its windows can be a small one.
        self.wayland_windows(&game.folder)
            .filter(|id| self.is_shown(WindowId::Kwin(*id)))
            .filter_map(|id| self.wayland_game(id, &game.folder).ok())
            .max_by_key(|game| game.visible.area())
    }

    /// The largest window of the launch with this directory, also a minimized one.
    pub fn window_of(&self, bar_dir: &Path) -> Option<WindowId> {
        if let Some(id) = self.x11.window_of(bar_dir) {
            return Some(WindowId::X11(id));
        }
        let kwin = self.kwin.as_ref()?;
        self.wayland_windows(bar_dir)
            .max_by_key(|id| kwin.place(*id).map_or(0, Rect::area))
            .map(WindowId::Kwin)
    }

    fn wayland_windows<'a>(&self, bar_dir: &'a Path) -> impl Iterator<Item = u32> + use<'a> {
        let all = self.kwin.as_ref().map(|kwin| kwin.all());
        all.into_iter()
            .flatten()
            .filter(|(_, pid)| is_the_games(Path::new("/proc"), *pid, bar_dir))
            .map(|(id, _)| id)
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

/// Whether the process behind a Wayland window is this launch's game.
fn is_the_games(proc: &Path, pid: u32, bar_dir: &Path) -> bool {
    belongs_to(proc, pid, bar_dir) && shows_game(proc, bar_dir, pid)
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
