# Ferestre 0.1.35

Pairs with runtime 11.0.20261202.1. This is a launcher release, not a new runtime.

- **Quitting Stardew Valley is no longer reported as a crash.** The game ends itself with exit code -1 every time the player quits, so every session ended with "exited with code 255" and an offer to send a crash report. A recipe can now name the exit codes its title uses for a normal quit (`[launch].normal-exit-codes` in `titles/SCHEMA.md`). Ferestre reports those as a normal exit, and the launch log still records the real code. Stardew Valley's recipe names 255. Refs [#72](https://github.com/icex/ferestre/issues/72), [PR #73](https://github.com/icex/ferestre/pull/73)

Checked with Stardew Valley in a headless gamescope, closing the game window as its close button does: `ferestre run` exited 255 on 0.1.34 and exits 0 on this build, and the launch log ends with `=== exited rc=255, this title's normal exit ===`.
