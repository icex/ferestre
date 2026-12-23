//! Whether this desktop can show the in-game bar, for Settings to say before
//! a game is started. The overlay finds out for itself when it starts; this
//! follows its rules, from what a window can see without starting it.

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
