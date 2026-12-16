# Ferestre 0.1.34

Pairs with runtime 11.0.20261202.1. This is a launcher release, not a new runtime.

- **The screen stays on while you play.** A Wayland desktop does not count controller input as activity, so KDE dimmed, locked and blanked the screen, then suspended the computer, in the middle of a game. While a game runs, Ferestre now asks the desktop to keep the screen on (`org.freedesktop.ScreenSaver`), which covers dimming, the screen lock and monitor power-off. It also blocks suspend through logind. Both are released when the game ends, even if Ferestre itself does not exit cleanly. This covers games Ferestre starts, and Steam and Epic games started from Ferestre. Imported Steam and Epic games started from their own launcher are covered too, while Ferestre's window is open. `FERESTRE_NO_KEEP_AWAKE=1` turns it off. [PR #70](https://github.com/icex/ferestre/pull/70)

Checked on KDE Plasma 6 (Wayland): KDE reported the screen as inhibited while the request was held, and the logind block appeared in `systemd-inhibit --list`. Both were gone afterwards. A full Fortnite session has not yet been played on this build.
