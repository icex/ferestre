//! Whether this desktop can show the in-game bar: for Settings to say, and for
//! a launch to leave it out. The overlay finds out for itself when it starts;
//! this follows its rules, from what can be seen without starting it.

use super::layer_shell::GTK4;
use crate::paths::Paths;
use std::path::PathBuf;

/// The overlay beside this program, or named by `FERESTRE_OVERLAY`.
pub fn overlay_file(paths: &Paths) -> Option<PathBuf> {
    let file = match paths.var("FERESTRE_OVERLAY") {
        Some(file) => PathBuf::from(file),
        None => std::env::current_exe()
            .ok()?
            .with_file_name("ferestre-overlay"),
    };
    file.is_file().then_some(file)
}

/// What the session has.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Desktop {
    /// The overlay program came with this Ferestre.
    pub overlay: bool,
    pub gamescope: bool,
    /// The compositor offers layer-shell.
    pub layer_shell: bool,
    /// GTK's layer-shell library is installed.
    pub layer_library: bool,
    /// There is an X11 display, XWayland included.
    pub x11: bool,
    /// Sway leaves the pointer with the game under an X11 overlay.
    pub sway: bool,
}

impl Desktop {
    /// What `paths`' environment says of the session. Whether the compositor
    /// offers layer-shell is for the caller to say.
    pub fn of_session(paths: &Paths, layer_shell: bool) -> Self {
        let set = |name| paths.var(name).is_some();
        let (x11, sway) = (set("DISPLAY"), set("SWAYSOCK"));
        Desktop {
            overlay: overlay_file(paths).is_some(),
            gamescope: set("GAMESCOPE_WAYLAND_DISPLAY")
                || paths
                    .var("XDG_CURRENT_DESKTOP")
                    .is_some_and(|name| name.eq_ignore_ascii_case("gamescope")),
            layer_shell,
            // Looked for, by running a program, only where X11 will not do.
            layer_library: layer_shell && (sway || !x11) && GTK4.find(paths).is_some(),
            x11,
            sway,
        }
    }

    /// Why the bar cannot be shown here, in words for the player.
    pub fn problem(&self) -> Option<&'static str> {
        if !self.overlay {
            Some("This package of Ferestre comes without the in-game bar.")
        } else if self.gamescope {
            Some("The in-game bar does not work in a Gamescope session yet.")
        } else if self.layer_shell && self.layer_library || self.x11 && !self.sway {
            None
        } else if self.layer_shell {
            Some("This desktop needs the gtk4-layer-shell library for it. Install it, then start Ferestre again.")
        } else {
            Some("This desktop has no way to show something over a game: neither layer-shell nor XWayland.")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::Env;

    #[test]
    fn a_session_is_known_by_its_variables() {
        let bin = tempfile::tempdir().unwrap();
        let overlay = bin.path().join("ferestre-overlay");
        let problem = |vars: &[(&str, &str)], layer_shell: bool| {
            let overlay = overlay.to_str().unwrap();
            let all = [("HOME", "/home/x"), ("FERESTRE_OVERLAY", overlay)];
            let env = Env::from_map(all.iter().chain(vars).copied());
            Desktop::of_session(&Paths::resolve(&env).unwrap(), layer_shell).problem()
        };
        let x11 = ("DISPLAY", ":7");
        assert!(problem(&[x11], false).unwrap().contains("without"));
        std::fs::write(&overlay, "").unwrap();
        assert_eq!(problem(&[x11], false), None);
        for gamescope in [
            ("GAMESCOPE_WAYLAND_DISPLAY", "gamescope-0"),
            ("XDG_CURRENT_DESKTOP", "gamescope"),
        ] {
            assert!(problem(&[x11, gamescope], true)
                .unwrap()
                .contains("Gamescope"));
        }
        // No display, or none that is worth anything.
        for vars in [&[][..], &[("DISPLAY", "")], &[x11, ("SWAYSOCK", "/run/s")]] {
            assert!(problem(vars, false).unwrap().contains("neither"));
        }
        let library = ("FERESTRE_LAYER_SHELL_LIBRARY", "/lib/layer-shell.so");
        assert_eq!(problem(&[library], true), None);
        assert_eq!(problem(&[x11, ("SWAYSOCK", "/run/s"), library], true), None);
    }

    #[test]
    fn says_what_is_missing_and_nothing_where_the_bar_works() {
        let none = Desktop {
            overlay: true,
            ..Desktop::default()
        };
        let kde = Desktop {
            layer_shell: true,
            layer_library: true,
            x11: true,
            ..none
        };
        let gnome = Desktop { x11: true, ..none };
        let sway = Desktop { sway: true, ..kde };
        for works in [
            kde,
            gnome,
            sway,
            Desktop {
                layer_library: false,
                ..kde
            },
        ] {
            assert_eq!(works.problem(), None, "{works:?}");
        }
        for (fails, says) in [
            (
                Desktop {
                    layer_library: false,
                    ..sway
                },
                "gtk4-layer-shell",
            ),
            (none, "neither"),
            (
                Desktop {
                    overlay: false,
                    ..kde
                },
                "without",
            ),
            (
                Desktop {
                    gamescope: true,
                    ..kde
                },
                "Gamescope",
            ),
        ] {
            assert!(fails.problem().unwrap().contains(says), "{fails:?}");
        }
    }
}
