# Testing

What there is to run, what each thing proves, and how to run it without
getting in the way of the person whose machine it is. Every script also
documents itself at the top of the file; this page is the index.

## Ground rules

These hold for people and agents alike.

- **Never use the live desktop for a game.** Run titles in a headless
  gamescope (`tools/headless-title.sh`), and GUI tests under
  `xvfb-run` or `tests/run_wayland_gui.py`. A game window on the real
  desktop takes the keyboard focus from whoever is working.
- **Keep windows small.** 1280x720 for games, never fullscreen. Screenshots
  show the test display only, never the desktop.
- **Keep the machine usable.** Run builds and tests under `nice`/`ionice`, or in a
  scope with low `CPUWeight`/`IOWeight`, as `headless-title.sh` does. Prefer a
  light title (Stardew Valley, `9MWR1NC6VQ6L`) unless the test needs a
  particular game.
- **Put scratch space under `/var/tmp`**, not `/tmp`. On many desktops `/tmp`
  is RAM. That includes `CARGO_TARGET_DIR` for side builds. Remove what you
  created when you are done, but never a directory a running test still uses.
- **Keep tests away from the real keyring and accounts.** The GUI tests run
  on a private D-Bus session (`dbus-run-session`) with a fake client and a
  throwaway `HOME`. A test that reaches the user's keyring produces a KWallet
  prompt on their screen.
- **Never ask for or store credentials.** Live checks use the account that is
  already signed in to the launcher, through the launcher.

## 1. Unit tests (Rust)

```sh
cargo test --workspace                    # all of them
cargo test -p ferestre-core launch_options   # one module
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check
```

CI runs the tests of `bar::social` by themselves, two at a time: they measure
short times, and its machine may be busy.

```sh
cargo test --workspace -- --skip bar::social::
cargo test -p ferestre-core --lib bar::social:: -- --test-threads=2
```

All the decisions the GUI makes live in `crates/ferestre-gui/src/model.rs`
and are unit-tested there. `ferestre-core` tests also read the shipped
recipes in `titles/`, so a recipe change can fail a Rust test.

Recipes have their own checks:

```sh
python3 titles/validate.py                # schema and capability names
python3 titles/test_validate.py
python3 .github/scripts/gen-compatibility.py --check   # docs/COMPATIBILITY.md is current
scripts/check-sources.sh [--remote]       # runtime source pins and the lock agree
```

## 2. Offline script tests (Python)

These run the shipped CLI and scripts against stand-ins: no network, no account, no
game. Each is `python3 tests/<name>.py`; CI's `test` job lists them all.

| Script | What it checks |
|---|---|
| `test_download_cancel.py`, `test_transfer_controls.py` | cancellation and pause/resume reach the downloader |
| `test_media_dependencies.py`, `test_client_dependencies.py` | `ferestre doctor` names a missing library |
| `test_real_path_image_view.py`, `test_caller_ids_image_view.py` | the private real-path view of a licensed image (needs unprivileged user namespaces) |
| `test_proton_wine_shim.py`, `test_launch_gdk.py`, `test_fix_xcurl.py`, `test_install_xodus_proton.py` | the launch scripts in `scripts/` |
| `test_run_already_running.py` | `ferestre run` refuses, with exit code 4, a title already running in its prefix (a fake `FakeGame.exe` in a throwaway prefix under `/var/tmp`), or one another `run` is still starting (it holds `<prefix>/.ferestre-run.lock`); `--force` does not get past it, `--dry-run` does not check; the refusal is appended to the launch log and, outside the window, sent to a fake `gdbus` as a desktop notification |
| `test_bar_launch.py` | the in-game bar's side of `ferestre run`, with a fake overlay, Proton and Wine: a launch registers and its entry ends with it, the game gets its folder and no descriptor, a stop is one `taskkill` by name, and one by process ID for a Store game, which Wine has no name for, unless another title runs in the prefix; it never goes on to end the game (it watches for 18 s) and is not claimed for a game still starting or one whose image name something else in the prefix has, also in the real-path image view (needs unprivileged user namespaces), a missing, stuck or crashed overlay holds nothing up, and nothing happens with the setting off or `--steam`; the overlay is started with only the listed environment and at most three times; setup steps get the folder too; under a stand-in for Steam's subreaper nothing is left once a launch has ended or was killed, and another launch then starts the overlay it needs; an AppImage's overlay gets nothing from the launch's mount (the shipped `AppRun` in two folders), but shares the unpacked files where there is no FUSE; Wine left in the prefix is waited for and never ended; and the frame counter is added to the player's layers but not to a game with anti-cheat; a game with a Wayland window keeps the bar only if the overlay finds such windows, and otherwise one notification says that there is none |
| `test_cloud_saves.py` | Xbox cloud saves with the real `ferestre run` and `ferestre saves`, and a client and a game that are scripts (`cloud_saves_fixture.py`): nothing is asked while syncing is off, a download before the start and an upload once the game and its Wine have ended, each question from the window, Steam and a terminal, no connection, an upload cut short, Stop during a game and during an upload, two Players, damaged saves, a cloud that lost all saves, a sign-out during an upload, a failed look-up of the accounts, no folder's name in an error, backups brought back, and that `look` and `copy` only read |
| `test_bar_trigger.py` | what opens the in-game bar: a stand-in GlobalShortcuts portal (`fake_shortcuts_portal.py`) on a private bus, a key grab on an Xvfb of its own, and `ferestre bar toggle`; and that the overlay goes about ten seconds after the last game. The player is never asked over a game without having agreed on that desktop, nor again after a refusal, and an overlay that is there takes a changed shortcut. The portal acts as KDE's does, or as GNOME's: it sends presses only to a session that has bound the shortcut, and KDE's never asks twice, so its settings have to open. `bar_stand_in`, an example of `ferestre-trigger`, stands in for the overlay: build it first |
| `test_keep_awake_watch.py` | `ferestre keep-awake-watch` on a private D-Bus with a fake desktop and a fake Epic game: it asks for the screen while the game runs, lets go after, and runs once per user |
| `test_game_session.py` | display path, HDR and performance-profile selection, and what the in-game bar is told about the game's window |
| `test_build_dlssnr.py` | `scripts/build-dlssnr.sh`: the pinned DLSSNR-AMD commit, OptiScaler and ReShade and nothing else in their place, the packaged layout, and no NVIDIA model in it |
| `test_workflows.py`, `test_source_pins.py`, `test_runtime_staging.py`, `test_release_signing.py`, `test_build_appimage.py` | CI/release invariants, source pins (and that `NOTICE` and the docs name the pinned versions, also in the `guards` workflow), signing, the AppImage build. The last one also packs the in-game bar's parts as stand-ins: each lands where it is looked for, each may be missing, and a chat built with pretend devices or the made-up site is refused; and no client is packed without its licence and its source |
| `test_preview_runtime.py` | `packaging/preview`: the runtime of a preview comes only from a run of our own Runtime workflow that succeeded and built these pins, with the SHA-256 that GitHub recorded, against answers recorded in `tests/fixtures/runtime-inputs/preview.json`; it is unpacked into its own folder only; what `INSTALL.md` is filled with. And `test-runtime.sh`: the test runtime is all of the one that GitHub built, says that it is no release and which commits it is from, has no number for Ferestre to take it for the newest, and is not made from anything but an unsigned runtime of the pinned Proton with `input.bar-suppress` |
| `test_ci_changes.py` | which Rust CI jobs a pull request runs: every file the `sources` and `gui` jobs name, and every test in the GUI shard manifest, switches that job on (`.github/scripts/ci-changes.sh`) |
| `test_runtime_inputs.py` | `scripts/runtime-inputs.py`: the runtime inputs digest, and every rule for promoting a `main` runtime build to a tag, against API responses recorded in `tests/fixtures/runtime-inputs/` (docs/RELEASING.md, "Runtime promotion") |
| `test_runtime_media.py` | `check_runtime_media.py`, against made-up runtimes of tiny libraries (needs a C compiler that can make 32-bit objects) |
| `tools/test_readme_check.py` | `tools/readme_check.py`, and with it that the README and its pictures hold nothing about a real person, neither in their texts nor beside the pixels |
| `tools/test_tool_hygiene.py`, `tools/test_xsts_probe.py` | the developer tools below (`python3 -m unittest discover -s tools -p 'test_*.py'`) |

## 3. GUI tests (the real window, through AT-SPI)

Each `tests/gui_*.py` starts the built `ferestre-gui` in a private home, drives
it through the accessibility bus as a person would, and checks what it shows.
One test hook is compiled in, and into debug builds only: `FERESTRE_TEST_STORE`,
the address on this computer (`http://127.0.0.1:PORT`) that `fake_store.py` answers
at in the place of the Store's catalog, pictures and trailers. Build first, then run under a
private X server and D-Bus session, as CI does:

```sh
cargo build -p ferestre-gui -p ferestre-cli
xvfb-run -a --server-args='-screen 0 1280x900x24 -noreset' \
    dbus-run-session -- python3 tests/gui_smoke.py
```

**`tests/run_gui_ci.py`** runs them the way CI's `gui` job does. Each test in
`tests/gui_ci.json` gets its own Xvfb (a free display picked by Xvfb itself,
so nothing collides) and its own session bus, at the screen size the manifest
names; every test runs even after one fails, and it prints each test's time:

```sh
python3 tests/run_gui_ci.py --list               # the four-way split, by weight
python3 tests/run_gui_ci.py --shard 2/4          # one CI shard
python3 tests/run_gui_ci.py --only smoke,move    # named tests
```

The manifest lists every `tests/gui_*.py` (`test_workflows.py` checks it),
with a weight: seconds measured in CI. A new GUI test goes into the manifest
with its weight, and the split rebalances itself. `gui_smoke.py` alone is
about 150 s, the floor for any number of shards. On a desktop, pass
`--dbus-config` with a session config that activates only the accessibility
bus, so no test can start the real keyring daemon.

Tests that need a real Wayland compositor (focus, window controls) run inside
a private KWin session instead:
`python3 tests/run_wayland_gui.py tests/gui_running.py --binary target/debug/ferestre-gui`.
A test that does not aim the X pointer, such as `gui_already_running.py`,
also runs there where there is no Xvfb; `gui_smoke.py` needs X.

| Script | Covers |
|---|---|
| `gui_smoke.py` | the main window end to end, including the recipe editor and its launch settings |
| `gui_local_games.py` | a local game's row, menu, anti-cheat caution, Add to Steam and forget-only removal |
| `gui_accounts.py`, `gui_accounts_controller.py` | separate Store and Player accounts, and that signing out first has the in-game bar's chat forget the account (a stand-in for `ferestre-chat`) |
| `gui_presence.py` | "Show me online" while a game runs |
| `gui_cloud_saves.py` | "Sync saves with Xbox": the switch, the line on a game's page during and after a sync, and every question, that none has an answer chosen in advance and that Escape and B start and change nothing; `--controller` answers them with a controller, `--shots DIR` keeps pictures |
| `gui_suspend_place.py` (`--shots DIR` for pictures) | Settings, "Suspend games": where they go, with a stand-in for `/sys` (`FERESTRE_SYS_DIR`) that makes the drive below the test an NVMe drive, a SATA SSD, a hard disk, a USB drive or an unknown one: the default, each warning, memory only, a folder chosen in the folder browser, one that is gone, and that `ferestre suspend-to` says and sets the same |
| `gui_friends.py` (also `--narrow`, `--controller`, `--by-accident`, `--sign-out`) | the Friends page with two invented accounts (`fake-social-v2.py`) and a stand-in browser: requests, favourites, chats, cards, questions, a search for other players and a friend request to one, Xbox's page, a Player change that leaves nothing behind, slow and failing answers, messages that are there at once and once, also with an older client, 500 friends, one page at a time, a controller only, presses at the moment when what has the focus goes, which answer no request, and a slow, a failing and an early sign-out during which nothing of the account is read or kept and the in-game bar can see who leaves |
| `gui_in_game_bar.py` | Settings, "In-game bar": on by default, one notification about it with a button that leads there, no question about the shortcut until the player asks for one, that on X11 and from a stand-in portal that refuses and then grants it, the reason where the bar cannot work, and that turning it off is kept and ends a call in a bar that runs (a stand-in for the bar) |
| `gui_launch.py`, `gui_running.py` | the launch spinner, the running state, Return to game and Stop |
| `gui_suspended_sidebar.py` (`--pictures DIR`) | the pause sign over suspended games in the sidebar, wide and compact, with stand-in games that something else than the window suspends, resumes and ends: how soon it is there, that it does not flicker, that the focus and the scroll position stay, where the focus goes when its game leaves the list while another window is in front, that a game off the end of the list is put on it, and that a game kept over a restart is there too |
| `gui_shutdown_guard.py` (`--pictures DIR`) | the warning before a shutdown while games are suspended, with stand-in games and a stand-in for whoever ends the session (`fake_session_end.py`: logind on a bus of its own, and GNOME's session manager, one like Plasma's through libSM, or none): what the locks say and when they are let go and taken again, the window's answers, a game resumed elsewhere meanwhile, games ended one after the other before logind goes on, a guard that is killed, one that hangs, a second one, and no display; also what the window offers if a game can be saved to the disk first, a save that fails, one that takes long and one that nobody answers for |
| `gui_lost_press.py` (`--only activate`, `menu` or `pointer`) | what is pressed while the page is about to be drawn anew: Play and a game's menu through the accessibility bus, whose press takes GTK 250 ms like Enter's, and a slow mouse click; that the page is drawn right after that, also under a button that is held down for long, and not under an open menu |
| `gui_start.py` | the options of the window (`--fullscreen`, `--windowed`, `--maximized`, `--page`, `--play`): a new window opens like that and what was saved stays, an open one does it and stays the only one, wrong options are refused, and the shipped `AppRun` sends each to the window or the command line |
| `gui_play.py` | `ferestre bar play`, by which the in-game bar has the window play a title: with no window open, with one open (there stays one), with one from before the action (the desktop says why not), with one that is about to close, a title that is not installed, and accounts that load late |
| `gui_already_running.py` | Play on a title already running in its prefix, started elsewhere: Leave It Running, Close It and Close and Start Again, against a fake game, `wine` and `wineserver`, with a second fake game in another prefix that must be left alone; and the editor's Reset to defaults |
| `gui_wine_tools.py` (`--pictures DIR`) | Wine configuration and Winetricks in Edit launch settings, with stand-ins for Proton, winetricks and zenity: the prefix, runtime and environment they get, a prefix that is made first, no second tool and no launch while one is open, the window closed meanwhile, unsaved changes, a program that runs in the prefix, winetricks missing, failures, and the keyboard |
| `gui_notifications.py` | notifications stack: three fired together are all on screen at once in a 1280x900 window, newest at the bottom; Dismiss notification, a failed launch replacing its own "Starting", and F6 then Escape from the keyboard |
| `gui_transfers.py`, `gui_update_existing.py`, `gui_update_resume.py` | the install/update queue |
| `gui_memory.py` (`--only editor,accounts`) | the memory of the window does not grow when a page is drawn again (My Library, Home with tiles that wait for a cover), when the sidebar is folded and opened, or when a dialog, the page of a game while its trailer plays, the Accounts window or the account menu is opened and closed, again and again. It finds a control that keeps the dialog it is in, from about 0.1 MB for each time |
| `gui_sidebar.py` (also `--narrow`) | the arrow above Settings: it folds the sidebar and back, agrees with the switch in Settings, keeps the focus, turns round half way, is kept for the next start, does not animate where the desktop does not, and is not there in a narrow window |
| `gui_trailers.py` (also `--unable`, `--broken`, `--controller`; `--pictures DIR` keeps pictures) | trailers on a game's page, from a made-up Store with a made-up clip (`fake_store.py`, `fixtures/trailer.zip`): nothing of a trailer is fetched before play is pressed, and never a size too large; pause, seek, mute and full view; that its process ends with its end, another picture, another tab, the page, a hidden window and the start of a game; a trailer that is gone, a slow one, one that points to another server, a player that crashes; that the page stays where it is when full view closes, and that the wheel scrolls it over the slider; a game without trailers; a system without GStreamer's plugins, and one whose decoder does not work (needs `cc`); and a controller only. Needs `xdotool` and `gstreamer1.0-plugins-good gstreamer1.0-libav`, the plugins also for `gui_memory.py` |
| `gui_move.py` | moving an installation between drives |
| `gui_controller*.py` | controller navigation, glyphs, focus, the on-screen keyboard; and that the window ignores the controller while the in-game bar is open over a game |
| `gui_artwork.py`, `gui_library_error.py`, `gui_client_deps.py`, `gui_runtime_selection.py`, `gui_updater.py`, `gui_window_controls.py` | as named |

The fixtures they use are `fake_store.py`, `fake_packagekit.py`, `https_fixture.py`,
`account_roles_fixture.py`, `related_license_fixture.py`,
`store_catalog_fixture.py`, `license_token_fixture.py` and `ws_server.py`. Each
one is a local stand-in and documents itself.

### The in-game bar as a service

`Service` in `tests/test_bar_launch.py` checks the overlay started by the
login's systemd: that it outlives its launch without being its descendant, gets
only the listed environment, and that a crash is told from "cannot be shown
here". The test starts a `systemd --user` and a session bus of its own, with
units of its own. It runs only in a container with systemd, dbus and Python, as
an ordinary user, in a cgroup tree that user may write:

```sh
cargo build -p ferestre-cli
docker run --rm --init --network none --cgroupns private --cap-add SYS_ADMIN \
    --security-opt apparmor=unconfined --security-opt seccomp=unconfined \
    -e FERESTRE_TEST_SYSTEMD=1 -v "$PWD:/src:ro" -w /src IMAGE sh -c '
        mkdir -p /run/systemd/system
        umount /sys/fs/cgroup && mount -t cgroup2 none /sys/fs/cgroup
        mkdir /sys/fs/cgroup/tests && chown -R 1000:1000 /sys/fs/cgroup/tests
        echo $$ > /sys/fs/cgroup/tests/cgroup.procs
        exec setpriv --reuid 1000 --regid 1000 --clear-groups env HOME=/tmp \
            python3 tests/test_bar_launch.py'
```

CI does not run it.

### The Xbox button, with virtual gamepads

**`tests/bar_pads.py`** checks that one press of the Xbox button is one action.
The real window, the overlay's own code (`bar_stand_in`) and real SDL all watch
up to three virtual gamepads, one of them with the ids of Steam Input's. It
covers the button changing hands when a game starts and ends and when the
overlay is killed, a press held meanwhile, and the other combination.

It makes the gamepads through `/dev/uinput`, so other programs on the machine
see them while it runs: use a machine nobody is playing on. It never makes a
keyboard or a mouse. It runs only as root in a container that has SDL 2,
Openbox, Xvfb, xdotool and the window's libraries:

```sh
cargo build -p ferestre-cli -p ferestre-gui
cargo build -p ferestre-trigger --example bar_stand_in
docker run --rm --init --network none --device /dev/uinput \
    --device-cgroup-rule 'c 13:* rmw' -v "$PWD:/src:ro" -w /src IMAGE \
    xvfb-run -a --server-args='-screen 0 1280x720x24 -noreset' \
    dbus-run-session -- python3 tests/bar_pads.py
```

CI does not run it.

### The controller in the bar, and what the game gets of it

**`tests/overlay_pads.py`** checks that a controller steers the bar and that the
game gets nothing of it meanwhile, whatever Wine or Proton runs the game. It
starts the login's real bar in a private X11 session. Virtual gamepads open it
and go through every widget. The game is `tests/overlay/pads.c`, which shows what
it sees through XInput, DirectInput and raw input, and a plain reader of the
gamepads' event devices stands for every other program. The checks:

- `everywhere`: a stick, triggers and buttons that are held while the bar opens,
  each widget, and the press that closes the bar.
- `closing`: with the button that opened it and with a stick that never rests,
  many times in a row, with a trigger that does not come all the way back, and
  with a button that never comes up.
- `pinned`: the game has the pad while only a pinned widget shows.
- `lost`: a bar whose main loop hangs, one that is killed, and a locked screen.
- `others`: a second pad that comes and goes, one that another program has for
  itself, and Steam Input's copy of a pad.
- `layouts`: a pad with its triggers where others have the right stick, held
  while the bar opens.
- `raw_hid`: a pad that the game reads through hidraw, which the bar must not use.

At the end it prints how long each of these took. It needs a build of
`ferestre-overlay` and the image of `tests/overlay/Dockerfile`, and runs only as
root in a container. As above, other programs on the machine see the gamepads:

```sh
hidraw=$(awk '$2 == "hidraw" { print $1 }' /proc/devices)
docker run --rm --init --network none --device /dev/uinput --device /dev/uhid \
    --device-cgroup-rule 'c 13:* rmw' --device-cgroup-rule "c $hidraw:* rmw" \
    --shm-size 1g -v "$PWD:/src:ro" -v PROTON/files:/wine:ro -v WORK:/work IMAGE sh -c '
        x86_64-w64-mingw32-gcc -O1 -Wall -Werror -o /work/pads.exe \
            /src/tests/overlay/pads.c -lxinput -ldinput8 -ldxguid -lgdi32
        python3 /src/tests/overlay_pads.py --overlay /work/target/debug/ferestre-overlay \
            --wine /wine/bin/wine64 --program /work/pads.exe --out /work/out'
```

Some Protons have only `bin/wine`. A runtime with `input.bar-suppress` keeps the
pads from the game by itself: `--suppresses` checks that the bar then leaves them
alone. Without `--wine` a picture stands in for the game, which takes about two
minutes. Names of checks run only these, after `everywhere`. CI does not run it.

### The in-game bar over a fullscreen game

**`tests/run-overlay-sessions.sh`** runs `ferestre-overlay` over a fullscreen
Wine window on KWin, Sway, GNOME Shell and X11 (Openbox, and Xfwm4 for one
run), each headless in a container of its own. It needs Docker; the image is
`tests/overlay/Dockerfile`.

```sh
tests/run-overlay-sessions.sh                    # everything
tests/run-overlay-sessions.sh gnome kwin-mixed   # only these; --list names them
SLOW=2 tests/run-overlay-sessions.sh             # on a busy machine
```

The game is `tests/overlay/game.c`: it hides and confines the pointer, and logs
window messages, raw input and polled state. `tests/overlay_session.py` sends
input through each compositor and checks after every step what the panel and
the game got. The four plain runs do 20 open and close cycles (Esc, Back to game with
the mouse and with Enter, a click outside), and watch that the controller's
heartbeat never gets old while the panel is open. Then come a key held while
opening, a quick close and open, a crash and a hang of the overlay, switching to
another X11 or Wayland program with the panel open, logind's lock and sleep
signals (from a private bus), a chat that dies while it has the keyboard
(`tests/overlay/fake_chat.py`; the game has to go on drawing), and the end of the
game. The X11 run also locks the screen with i3lock over the open panel, which
takes over a minute. The
others do 4 cycles with mixed or fractional scaling, a game that recentres the
pointer (`-look`), exclusive fullscreen Direct3D 9 (`-d3d9`), and no
layer-shell library. Reports and screenshots go to
`/var/tmp/ferestre-overlay-test/out/<name>`.

Some runs are known to fail. `tests/overlay/known-failures.json` says why and
which checks; one more or one less fails the script. A game in exclusive
fullscreen Direct3D 9 minimizes itself when the panel takes the focus; the
`-d3d9-keep` runs show what works instead.

These use Ubuntu's Wine. The runtime's own holds on to the pointer longer, and
a bar that opens over the one can fail over the other. So the four `-runtime`
runs do the plain ones again with its Wine, if `RUNTIME` names an unpacked one:

```sh
RUNTIME=/path/to/ferestre-runtime-… tests/run-overlay-sessions.sh x11-runtime gnome-runtime
```

On X11 they also check that the game gets no raw mouse input while the panel is
open, which needs a runtime with `input.bar-suppress`.

The `wayland-` runs are over a game whose window belongs to Wayland, which only
KWin 6.8 and newer tells the bar about. `tests/overlay_wayland.py` puts the same
game on Wine's Wayland driver (`wayland-wine`) or inside Gamescope
(`wayland-gamescope`, which needs a graphics card), in an image with such a KWin
(`tests/overlay/Dockerfile.arch`). It does the cycles, the crash and the hang as
above. Then it starts the bar as a launch does, and checks:

- pinned widgets, and that they hide behind another window and come back;
- that a window with the game's title but from another process is refused, and
  one of a program that the game started, also beside a game with an X11 window;
- a game that hides its window and shows it again, which is another window then;
- another desktop, minimizing, a game that minimizes itself, the lock and sleep
  signals, the chat and the end of the game;
- that a bar set up for a game that minimizes itself goes back to layer-shell for
  a Wayland window;
- that nothing of a killed bar stays in KWin.

`wayland-none` is on Ubuntu's older KWin, where the bar has to say that it finds
no such windows. The frame rate, HDR on a real screen and controllers are not
part of these runs.

There is no real monitor, mouse or graphics-heavy game, so it does not replace a
try on a desktop.

### The in-game bar over a game that is a Linux program

**`tests/overlay_native.py`** has the real `ferestre run` start a local game whose
wrapper runs a small Linux program in place of Wine, on the same new KWin. The
program is `tests/overlay/native.c`, with a window of Wayland's or X11's and no
toolkit. Each runs on its own and in a sandbox: `bwrap --unshare-all --clearenv
--new-session`, and for Wayland a connection of its own (security-context
protocol), which `native context` makes. The login's bar is steered with a
virtual gamepad. The checks, for each of the four:

- the Xbox button opens and closes the bar, and the gamepad and the keyboard are
  the game's before and after, and not meanwhile;
- a pinned widget, and what Performance says about the frame rate;
- a browser that the game started, as large as the game, and a program with the
  game's title that Ferestre did not start: the bar does not open over either;
- Stop, with a game that stays open and with one that closes.

`launcher` is a small launcher that stays beside the game it started. Names of
games run only those. As with `tests/bar_pads.py`, other programs on the machine
see the gamepad, so use one nobody is playing on. It runs only as root in a
container with the image of `tests/overlay/Dockerfile.arch`, which needs these
rights for bubblewrap:

```sh
cargo build -p ferestre-cli -p ferestre-overlay    # in the same image
docker run --rm --init --network none --shm-size 1g --tmpfs /tmp/.X11-unix:mode=1777 \
    --device /dev/dri/renderD128 --device /dev/uinput --device-cgroup-rule 'c 13:* rmw' \
    --cap-add SYS_ADMIN --security-opt seccomp=unconfined --security-opt apparmor=unconfined \
    --security-opt systempaths=unconfined -v "$PWD:/src:ro" -v WORK:/work -w /src IMAGE \
    python3 tests/overlay_native.py --overlay /work/target/debug/ferestre-overlay \
        --ferestre /work/target/debug/ferestre --out /work/out ['wayland, sandboxed' ...]
```

It takes about two minutes. CI does not run it. Which process belongs to which
launch has unit tests in `crates/ferestre-core/src/bar/native.rs`.

### The in-game bar's widgets

**`tests/run-overlay-widgets.sh`** starts private Sway and X11 sessions in the
same container, with a picture in place of the game and the network off, and
gives `ferestre-overlay` made-up data on its standard input.

```sh
tests/run-overlay-widgets.sh          # the checks, and what the closed bar costs
tests/run-overlay-widgets.sh shots    # a picture of every widget in every state
tests/run-overlay-widgets.sh friends  # one of every page of Friends
tests/run-overlay-widgets.sh games    # one of Games in every state
CHECKS="chat pinned" tests/run-overlay-widgets.sh checks   # only some
SLOW=3 GSK_RENDERER=cairo tests/run-overlay-widgets.sh checks   # on a busy machine
```

`tests/overlay_checks.py` does what a player would: goes everywhere with a
controller (`tests/overlay/fake_sdl.c` in place of SDL, no real or virtual
device), keyboard and mouse, clicks quickly while the page changes, moves, pins
and closes widgets, stops the game, and uses Discord's window, on-screen
keyboard and call buttons with `tests/overlay/fake_chat.py` in place of
`ferestre-chat`. It reads the focus and the names from the screen reader's
interface, and looks at what the picture under the bar received. `SESSION=kwin`
runs the checks on KWin and `SESSION=gnome` on GNOME Shell. What the bar and the
chat said during a check that failed is in `failed-NAME.txt` beside its picture.

Some checks run the login's own bar, as `ferestre run` starts it:

- `service`, `minimizing`, `desktops`, `two_players`: made-up launches, one or
  two at once, and a game that minimizes itself without the focus. On KWin and
  GNOME that takes a restart of the bar. `minimizing_call` does it during a call,
  which has to go on.
- `next_game`: a call that goes on in the next games, of the same Player and of
  another one. Each shows that the microphone is on before the bar is opened.
- `change` (`tests/overlay_games.py`): from one game to the next with the bar's
  Games. `ferestre run`, the bar and Ferestre's window are the real ones, the
  games stand-ins: the player thinks better of it, the game stays open, it closes
  and the window plays the other one, both run and the other one comes to the
  front, and with both running each is to make room for a third. The last takes
  the bar closed: the desktop's notification says that nothing was started. On
  KWin a game that needs the bar to start again comes in between. `games` in the
  same file is the list itself, with made-up data.
- `signed_out`: what Ferestre's window tells the bar when an account signs out
  and when the bar is turned off, both during a call. After the sign-out the chat
  does not start in the account's other game either.
- `workers`: two games of two Players. A stand-in for the Xodus client
  (`crates/ferestre-core/tests/fixtures/fake-social-client.sh`) gives the
  friends, the achievements and the unlocks. The lists have to be read before the
  bar is opened, and the pictures are on the disk already. The bar is opened by
  the Xbox button, by `ferestre bar toggle` and, on X11, by the shortcut. With an
  older client neither list has a place on it, also after a sign-out, until a
  game starts with a newer one. It has to end by itself after the last game.
- `friends_…` (`tests/overlay_friends.py`): the pages of Friends, with the
  stand-in for the client's `social` commands (`fake-social-v2.py`) and a script
  in place of the browser. `friends_pages` uses all of it with a controller
  alone, `friends_hands` with keyboard and mouse, `friends_chat` goes there and
  back with the bar's Chat, which must never start Discord, and the others look
  at a focus that has to stay with its person, slow and failing answers, messages
  on their way and ones that are stuck (`friends_send`), long chats, none, one
  and 500 friends, two Players and a sign-out, games and bars
  that start during a sign-out (`friends_leaving`), a press at the moment when
  what has the focus goes (`friends_by_accident`), a game without a Player that
  follows who is chosen (`friends_own_games`), a closed bar that asks for
  nothing, and Xbox's page.
- `kept`: a game that starts without a network shows the lists of the last time.
- `sound` (X11): the volume of a program under Wine
  (`tests/bar_audio/tone.c`) on a private PipeWire that plays into nothing.
- `launched`: `ferestre run` itself, from its start to Stop in the bar's menu,
  with the stand-ins of `tests/test_bar_launch.py` for the game, Proton and
  Wine.

The checks also lock the screen: `locking`, and `unlocking` during a call, with
`tests/overlay/fake_logind.py` on a private system bus, the first also with the
X11 screen saver, and `lockers` with i3lock and `tests/overlay/locker.py`, which
nobody announces, over the open bar and over what is pinned. `locked_calls` (X11)
locks with i3lock during a call: with the bar closed, something pinned, from the
chat and without a game. `microphone` looks for the sign that is there while a
call is on and the bar closed, and `kept_out` for what the bar says of a call over
a game that has to keep the focus. The checks also go to another desktop or
program with the bar or the chat open, change the Player during a call, show one
controller twice as Steam Input does, and use the bar for more than half a
minute with a controller alone, also with its stick stuck. `resized` starts a
game in a small window that then takes the whole screen. On X11
`unanswered` checks that the bar is painted although the compositor never says
that a frame is on screen, which GNOME forgets at times, and `hung` holds the main
thread of the open bar, which then has to end as in a crash and give the input
back. In `rested` the player comes back from the chat with the controller after
half a minute: a screen locker has to get the input then, and the bar stays.
`idle` measures processor time and wake-ups of the closed bar for half a
minute each: with nothing pinned, with the counter, after opening the bar many
times, and of the login's bar in a game, which waits for the controller's
button. `shots` judges nothing; look at the pictures in
`/var/tmp/ferestre-overlay-test/out/shots`.

### The in-game bar's chat

**`tests/run-chat-tests.sh`** runs `ferestre-chat` ([CHAT.md](CHAT.md)) in
containers without a way to the internet. `tests/chat/sites.py` answers for the
real site's name, with a certificate made for the run. It needs Docker. Most runs
use a build with a made-up second site (`--features second-site`), as one site
must not get at another; `kwin`, `sway`, `gnome`, `x11` and the `-mixed` ones
have the chat as it is shipped.

```sh
tests/run-chat-tests.sh                   # everything
tests/run-chat-tests.sh call-arch rules   # only these; --list names them
```

- `units`: the crate's unit tests, formatting and lints. The crate is a
  workspace of its own, so `cargo test --workspace` does not include it.
- `rules*`: addresses, redirects, frames, windows, downloads, permissions,
  storage, and a site that is down. `rules-devices` is a build with WebKit's
  made-up camera and screen. Without those WebKit refuses them before the chat
  is asked.
- `call-arch`: a WebRTC call to itself, with a fake microphone in a private
  PipeWire. It listens at the far end: every mute is checked with a pitch that
  was never spoken before. It locks the screen in every way the chat listens to,
  with a stand-in for logind and with a program that is called swaylock, and
  tries to unmute until the lock is over. It also stops the window's main thread:
  nobody may be heard then, and the window has to end when it is told to.
  `ends-arch`: calls that the page ends, mutes that have to outlast them,
  hanging up and a lost display with a busy page.
  `ends-forgets-arch` is the same with a sound server that does not remember a
  mute. `safety-arch` and `safety-forgets-arch`: a page that records when nobody
  said it may, two sites at once, of which only one may be heard, and a `pactl`
  that is slow or answers nonsense. The page sends its server everything it
  records from the first sample on, and every sample has to be silent. After a
  mute the voice changes its pitch, so that what is still on its way can be told
  from a leak.
  `no-webrtc` is the same on a WebKitGTK without calls.
- `no-webkit`, `no-window`, `no-layer-shell`, `no-sandbox*`, `no-bubblewrap`:
  what it says when that is missing. The other runs have WebKit's sandbox, for
  which their containers get Docker's `unconfined` options, and an Ubuntu host
  needs the AppArmor profile `bwrap-userns-restrict`. `rules` looks into the
  page's process from outside.
- `focus-kwin`, `focus-sway`, `focus-gnome`, `focus-x11`: that the page gets the
  keys, when the chat says `blurred`, and that a list its page opened goes away
  with the window, with Escape and with B. An open list has the keyboard: no
  other window gets it, so a test that leaves one open sees no `blurred`. On KWin
  also that the window waits for a bar that is slow to take the keyboard, and on
  X11 that it is painted although the compositor never says that a frame is on
  screen, which GNOME forgets at times.
- `kwin`, `sway`, `gnome`, `x11` and the `-mixed` ones: the bar with the real
  chat over a fullscreen Wine game, and going to another window from the chat.
  `BAR_REPO` names another checkout to take the bar from.

All of it takes about 45 minutes, and on a busy machine twice that. The tests
wait long for what must come, so load makes them slow and not wrong. The
exception is the bar itself, which closes if the desktop takes too long to give
it the keyboard: `and leaves the bar open` can fail for that reason alone.

It does not contact Discord, and does not show that it works.

### A preview, before anybody installs it

**`tests/run-preview-tests.sh PREVIEW`** tries the folder that
[`packaging/preview/build-preview.sh`](../packaging/preview/README.md) made: the
AppImage and the runtime as they would be handed out, and not a build tree. It
needs Docker. Nothing in it reaches this machine's Ferestre or its desktop.

```sh
tests/run-preview-tests.sh ~/ferestre-preview                # everything
tests/run-preview-tests.sh ~/ferestre-preview install kwin   # only these; --list names them
```

- `install`: the commands of `INSTALL.md` in a zsh that asks before it
  overwrites, twice where that must do no harm, and Undo. In between, which
  runtime a launch would take.
- `bare`, `bare-unpacked`: Ubuntu 24.04 without GTK, WebKitGTK, layer-shell and
  PulseAudio, with FUSE and without. The command line works, and launches go on
  with the bar on and off (with the stand-ins of `test_bar_launch.py`).
- `kwin`: on Arch, which lacks only `gtk-layer-shell` there. The installed
  AppImage starts the program of the overlay tests with the test runtime's
  Proton. The bar opens over it, then its chat, then a page in WebKit's sandbox.
  `/proc` tells which files each of them has loaded, and that nothing is left
  running or mounted but the helper that keeps the screen on.
- `sway`: the same on Ubuntu 24.04, with only what
  [DEPENDENCIES.md](DEPENDENCIES.md) asks for. Its Sway 1.9 is too old for the
  chat in the bar, which has to say so. The chat is then started without the bar,
  over the game, and opens its page there.
- `frames`: the same program with Direct3D 9, whose frames the bar's Vulkan layer
  counts.

The other tests here look at the bar itself more closely. This one is for what
packaging can get wrong. On a very busy machine the bar can close again at
first, because it gives itself five seconds to appear; the test then opens it
once more.

### Suspend games

**`tests/suspend_session.py`** starts a stand-in game with the real `ferestre
run`, and suspends, resumes and ends it with the real commands. The game is a
small GTK window, on X11 and on Wayland, that counts, holds 200 MB with a
checksum and saves when it is asked to close.

```sh
cargo build --workspace
python3 tests/suspend_session.py                              # the game and the commands
python3 tests/suspend_session.py --window /var/tmp/shots      # the window's buttons, with screenshots
python3 tests/suspend_session.py --close /var/tmp/shots       # Ferestre closed and opened again, with screenshots
python3 tests/suspend_session.py --close /var/tmp/shots --images OLD,NEW   # the same with two AppImages: see below
python3 tests/suspend_session.py --close /var/tmp/shots --no-card # with graphics and normal memory out, in a container: see below
python3 tests/suspend_session.py --taskbar /var/tmp/shots     # the icons of games in Plasma's taskbar, with pictures of it
python3 tests/suspend_session.py --back                       # when the window comes to the front after a game
python3 tests/suspend_session.py --cover /var/tmp/frames      # the game's picture meanwhile, frame by frame
python3 tests/suspend_session.py --lost                       # games that cannot go on, and are started again
python3 tests/suspend_session.py --lost --window /var/tmp/shots   # the same with the window, with screenshots
python3 tests/suspend_session.py --mixed                      # what happens in the middle of a suspend or a resume
python3 tests/suspend_session.py --native                     # a game that is a Linux program, also in a sandbox
python3 tests/suspend_session.py --large                      # a game with 2.5 GB, which takes a while to come back
python3 tests/suspend_session.py --graphics                   # graphics memory, on the real card: see below
python3 tests/suspend_session.py --room                       # with games in a private room (`over-restart`), which needs ferestre-room
python3 tests/suspend_session.py --keep /var/tmp/logs         # keep the logs
python3 tests/suspend_session.py --only two_come_back_in_any_order   # some of its tests, by name
```

On a slow machine `FERESTRE_TEST_SLOW=4` lets it wait four times as long.

It checks that the game's scope holds the game and nothing of Ferestre, that it stands
still with its window minimised and most of its memory out, that what is held for it
goes and comes back, and that bringing its window back wakes it. It is refused with
anti-cheat, on another desktop, with something else in its prefix or another program's
window in its scope. Then come the ways it can end or lose something: with and without
a save, `ferestre run`, its script or the game itself killed, a state folder that
cannot be written, a record that is gone, closed from the taskbar, and a sign-out:
KWin closing its windows, the session's target stopped, and KWin gone while the
login's systemd stays. The stand-in also takes on what real games were seen to do: one
that brings its window back when it loses the focus (Stardew Valley), one that closes
only while its window is shown (Minecraft for Windows), and one that ends itself after
a pause (Minecraft Dungeons II), and one that keeps the mouse to itself, as Wine does for
many: no other X11 program would get it while the game stands still. Two games are suspended and resumed in both orders.
The bar's Suspend is sent to a real launch through a socket held by the test, and
clicked in the real bar, if `ferestre-overlay` is built. Where there is Gamescope and
a graphics card, a game is also suspended in the Gamescope that Ferestre starts for
it. A game is suspended in memory only: its memory must stay where it is, and nothing be written.
Then it goes to a chosen folder, and must be there and nowhere else. The choice is changed
while it is suspended, the folder is taken away, and `ferestre run` is killed with either
choice: the game must go on with all its memory. `ferestre suspend` is also killed just after the freeze, a game that is slow to
save is suspended as it closes, and one is told to end several times just after it was
resumed. A game that a wrapper starts is stopped again and again while it starts, and nothing may be left of it. One that runs, below a script that ends first and with a Wine server that cannot be found, must still save. It takes about four minutes.

Another program of yours must not be able to trace the game, read or write its memory, or
take its files, while it runs and while it is suspended, and no user namespace may be made
for it. That is checked where the system forbids it as such (`ptrace_scope` 1 or more).

A resume must read the game's memory back in while it still stands still, and go on
without that where the system forbids it (the test kills `ferestre run`, which alone may).
It must also wait for a suspend that has only just begun. A game whose graphics stayed on
the card must go on, and close with a save, though its launch is stopped or its socket is
gone. While another resume holds the game, which the test plays, it is resumed a second time, woken from
the taskbar, stopped, closed, signed out of and ended, and the other resume dies. `--large` does it
with a game of 2.5 GB: `ferestre resume` is killed half-way, run twice at once, and the
game is ended meanwhile. It allows its unit 5 GB of memory, so have about 4 GB free,
with swap. How long a disk takes shows only on a computer that swaps to one.

`--native` (`tests/suspend_native.py`) does it with a game that is a Linux program, started by
its recipe's wrapper: on its own, and in a sandbox made with bubblewrap, with process numbers of its own
and a connection to the desktop that a helper opened (`tests/overlay/native.c`). The game
(`tests/suspend_native.c`) draws in a Wayland window without a toolkit, plays a tone through PipeWire
and looks at the clock. Its memory must go to the disk. It must stand still, go on drawing and playing with its memory as it was, change places with
another game, and end with and without a save. Another program's tone is recorded meanwhile and must have
no gap. A browser beside the game refuses, and a game without a window is starting. In the window its card
must say that it runs, though the sandbox takes from it all that it was known by. It needs a C compiler,
`wayland-scanner`, `wayland-protocols`, PipeWire with its headers, WirePlumber and `bwrap`, and no graphics card.
In a Docker container it needs `--security-opt seccomp=unconfined`: Docker's own filter answers for `io_uring` in a way
that Ferestre takes for a game that uses it.

`--window` (`tests/suspend_window.py`) does it with the window's buttons, and
closes the window meanwhile. Settings is opened with stand-ins for each kind of
graphics card and an older Linux (`FERESTRE_DRM_DIR`, `FERESTRE_KERNEL_RELEASE`), and
must say where graphics memory goes: look at the `2-settings-*` pictures. Another game
is played in place of the first, from the window and from the real bar, with the
setting on (no question) and off (one). The other one must not start if the first is not suspended after all, nor before its
memory is out, and the first goes on if the player cancels. It also suspends a game
just as it is being stopped, starts another while one is still saving, lets one end
itself after a pause, kills its launch, tries to sign its account out, and closes
Ferestre with two games suspended, which ends them here. One change at a time: Play is pressed while the
memory of the first game still moves, and the first game is wanted back while the
other one starts. With five games suspended, one is resumed in place of a sixth that
runs. The window is also closed in the middle of a change, a game is suspended while
the close question is there, and the desktop signs out. That is a stand-in for
Plasma's sign-out: KWin closes the windows, and the test takes the name that Plasma's
own program has then. The bar also finds that it cannot open the window, changes
from one game to the other without Ferestre's window between, and has Suspend and
Stop bring that window to the front. It takes about nine minutes. After a failure it says
what each game does and what is known of it, with the screen in `failed.png`.

`--close` (`tests/suspend_close.py`) starts the window in a service, as Plasma does, and
closes it with two games suspended: with each answer, the default one by a real press of
Enter. Nothing of the window may be left, a new window must show both, on their cards, in the
sidebar and on their page, and each must go on with all its memory, in place of the other,
and close with a save. A game that runs is asked about as before and goes on. The window
is also killed and its service stopped, and ended by SIGTERM. With no window open, a stand-in for
Plasma's sign-out must be held up and the question be answered. With `--images OLD,NEW` the
window runs from an AppImage (this needs FUSE). Games that OLD has suspended must go on in NEW, which
has replaced it, as must those of NEW after another replacement, after its window was
killed, and after their launches were. One that OLD has lost with its service is started
again by NEW. All of it must end with the desktop, and no mount may be left. OLD can be the last release. It takes about ten minutes, and
says nothing about graphics memory. For that, `--close DIR --no-card` has two games with 95 MB of
graphics memory and some hundred MB of normal memory, one as a Windows game with buffers of `/dev/udmabuf` and one a
Linux program in a sandbox. All of it must be out on the disk while the window is closed, killed, its service stopped and,
with `--images`, its AppImage replaced, and each byte be there with the same checksum when they come back in a new window. One
whose launch is killed meanwhile is over, and the other one is not. The stand-in for the driver makes the graphics device an ordinary
file, so this is only for a container with the options that [`suspend_linux.py`](#the-memory-of-a-suspended-linux-game)
needs, and `--device /dev/udmabuf` (and `/dev/fuse`), which the test's user may use. Start the driver first, as there.

`--lost` (`tests/suspend_lost.py`) has the game not go on. What was saved is overwritten or
cut off, a helper of the game is killed, or its launch together with the process that would
put its memory back. The stand-in crashes as it goes on, does nothing any more, or is only
busy for long. Each time another game must run in its place, once, with nothing of the first
one left, and the player must be told once; the slow one must be let alone, and one that
only waits for the player must not be ended without a question, nor before it has saved. With too little
memory (the test lowers the limit of the game's scope) it must stay suspended, and what is
asked is answered, as a stand-in for the desktop's notifications presses the buttons, also
one of a question that is over: that must not touch what was saved since. A
damaged game that the player ends, closes or stops must not be started, nor one that is
ended while somebody resumes it, nor one whose program has gone, nor one that is closed just
after a resume and ends with an error, nor any as the session ends. Suspending is turned off
before a resume, and a launch is held at the moment when it has let go of its game, and then
stopped, or the player starts the game first. One whose launch has gone is killed, or stopped as
at a sign-out, while others look at the list of games: that is told once, and nothing is started. Forty times something is killed at a random moment of a resume: the
launch, the game, all of it, or the `ferestre resume`. `FERESTRE_SUSPEND_STILL_S` shortens
the time that a game may do nothing. A card that refuses, and the limits themselves, are
covered by unit tests only (`suspend/again.rs`, `ferestre-vram/src/broken.rs`). It takes
about twenty-five minutes.

`--back` (`tests/suspend_back.py`) looks at which window has the focus after a game,
on X11 and on Wayland. Ferestre's window must be in front, with the focus on the
game, after it was closed, stopped, suspended or crashed in front. It must stay away
when the game was minimised or behind another program, when another game is in front
then, when another program is chosen just after the game closed or was suspended, and
when the bar changes the game. The game's window and its launch also end apart: a
launcher ends or closes its window and the game goes on, and a launch ends seconds
after the window, with another program in use, or while real key presses move the
focus in Ferestre: to another card, in a dialog, in the search. A new window does the
same for a game of an earlier one, and once the window has closed nothing of it is
left in KWin. Your controllers cannot be read in any of these tests. It takes about
five minutes.

Everything runs in one unit of your login's systemd, `ferestre-suspend-test-<pid>`,
with at most 2 GB of memory (5 with `--large`): a D-Bus session, a systemd user
manager of its own, and KWin on a virtual display. Nothing outside of that unit is
frozen. The memory goes to files below `/var/tmp`, and what stays to whatever this machine swaps to,
about 250 MB at a time. Without KWin 6, or in a container without systemd, it exits with status 77; CI
does not run it. It says nothing about a graphics card's memory or a slow swap; for
real games there is `tools/headless-suspend.py`, below.

### The normal memory of a suspended game

**`tests/suspend_memory.py`** moves the memory of a stand-in program
(`tests/memory_kinds.c`) to a file and back with the same code as Ferestre
(`crates/ferestre-vram`). It uses no graphics card.

```sh
cargo build --release -p ferestre-vram --features faults --examples
python3 tests/suspend_memory.py --mover target/release/examples/vram_move
python3 tests/suspend_memory.py speed --sizes 1 4 8 --mover target/release/examples/vram_move --folder DIR
```

The program has plain memory, huge pages, pages that it may not read or not write, changed
pages of mapped files, memory shared with another process, which also writes into it from
outside as Wine's server does, locked and watched memory (`userfaultfd` as Wine uses it, and
soft-dirty), guard pages, thousands of small pieces, and threads that go on changing their
stacks and heaps, wake each other and read files. After each move it looks at every byte, at
what the kernel says of the watched pages, and at whether each thread still knows its
processor. It is done with 300 threads and 200 times in a row, each call to the kernel fails
once, and whoever holds the memory is killed at random moments: the program must go on with
all it had, stand still with all of it, or be ended. Where any program may trace any other,
another one brings it back. Several launches are killed at once with room for one game, another
program takes the memory meanwhile, a file that is mapped is cut, and what is on the disk is
damaged. `buffers` has `/dev/udmabuf` open, as many games do through Mesa, and buffers made with it:
the program's memory goes, and the test, which has such a buffer too, sees and draws the same in it all the
time. It needs that device (`--device /dev/udmabuf` in a container), and else is skipped. The `windows` cases do it with a program in Wine, also with 32-bit code and with Direct3D 11. They need `--wine`, mingw-w64 and `Xvfb`, and for Direct3D a Vulkan
driver such as Mesa's software one. `swapped` needs free swap. `drive-fails` has the drive give
errors or not answer; it needs root and `dmsetup`, so use a virtual machine, never your own
computer.

It also runs in a container, as root, if that has a control group of its own that it may
write to: `docker run --security-opt writable-cgroups=true --security-opt seccomp=unconfined`.
What it cannot show is a game that has lent memory to a graphics card.

### The memory of a suspended Linux game

**`tests/suspend_linux.py`** moves normal and graphics memory of a stand-in for a big game that is a
Linux program (`tests/linux_game.c`): in a sandbox (bubblewrap) with users and process numbers of
its own, an empty environment and `--die-with-parent`, with 130 threads, 60,000 mappings, 400 graphics buffers
and 12 pictures that a stand-in for the desktop outside has too. After each move it looks at every
byte and says a checksum of it, and the desktop must see what it draws.

Without an AMD card, `tests/vram_no_card.c` stands in for its driver. It makes the graphics device an
ordinary file, so that is only for a container, as root for its start and then as an ordinary user with a control group of
its own (`--help` says with which options). Start it first, as root, and leave it running:
`gcc -DDRIVER -o /usr/local/bin/vram_no_card tests/vram_no_card.c && vram_no_card &`. It refuses what the kernel's driver refuses,
which its first lines list: a buffer is mapped only from its start, and also the calls that the mover has the game make are looked
at. It shows that each byte and each mapping comes back, not what a real card
does with its caches, packed pictures or work that takes its time. For that:

```sh
cargo build --release -p ferestre-vram --features faults --examples
python3 tests/suspend_linux.py --card --mover target/release/examples/vram_move     # the real card
```

That has the dangers of `suspend_vram.py`, below, and the same care is taken: it starts nothing while a
game runs or is suspended, and ends at the first graphics error. The driver writes "bo ... va ... conflict with ..." to the
kernel's log for an address that a copy asked for and that a sparse area has. That is no error: it takes the next one.

| Case | What it checks |
|---|---|
| `in-a-sandbox`, `on-its-own`, `first-of-its-sandbox` | five or three moves, with the same checksums and as many mappings after each |
| `many-pieces` | the same with 12,000 graphics buffers and 74,000 pieces of them, as many as a big game was seen to have: mappings that were taken apart, with parts replaced, given back, closed or only to be read |
| `places-on-the-card` | the game has buffers where the copies of older versions went, areas of addresses without a buffer (sparse resources) in the middle of every gap, one buffer in 2000 places, or hardly any room: all of that is as it was after each move. With no room for a copy its graphics memory stays, and the log says why and what is where |
| `another-takes-over` | where any program may trace any other, whoever brings the memory back is killed at any moment, twice, and another one goes on. A container that lets nobody have users of its own needs `setpriv --inh-caps +sys_ptrace --ambient-caps +sys_ptrace` |
| `a-node-that-tells-nothing` | the game has the card's first node (`card0`) open too, which refuses to list what it has: its memory comes back all the same, also by another helper |
| `with-vulkan` | only with `--card`: `tests/sparse_game.c`, a program that uses Vulkan with the system's own driver, with 3000 buffers and sparse resources. Needs the Vulkan headers |
| `another-name-for-the-card` | the sandbox calls the graphics device something else |
| `what-stays` | io_uring, also where nothing shows it, a filter for system calls, a ban on new code, memory lent to the card, something unknown that is open, another graphics driver, no address space to try the way back: what is in doubt stays, and the game goes on |
| `many-mappings` | the game has as many mappings as the system allows, but for 0 to 26 (`vm.max_map_count`), and pieces of a buffer in the opposite order: its graphics memory stays, or goes and comes back |
| `no-room` | the disk has no room for one kind of memory, or for both. Needs `--small DIR` |
| `a-disk-that-fails-late` | not with `--card`: a disk that is only reached through the page cache, and does not take, or does not end to take, what was written there: the game keeps all that it had, and goes on in time |
| `every-failure` | every call to the kernel fails once, on the way out and on the way back |
| `helper-dies` | whoever moves or holds the memory is killed at any moment |
| `nothing-grows` | 40 moves leave no more descriptors, mappings or memory than five |

What the stand-in takes for granted about mappings is asked of a real kernel by **`tests/drm_pieces.c`**, with any graphics
driver, as it gives the card no work:

```sh
gcc -O2 -Wall -Wextra -o drm_pieces tests/drm_pieces.c && ./drm_pieces /dev/dri/renderD128    # Intel
FERESTRE_TEST_DRM=/dev/dri/renderD128 cargo test -p ferestre-vram pieces_of_a_buffer          # the mover's own code
```

It takes 74,000 pieces of buffers away and puts them back, compares each, and says how long that took. Intel's driver takes
a piece from the middle of a buffer, AMD's does not. Nearest to that is `qxl`, in a virtual machine
(`qemu-system-x86_64 -device qxl-vga`, as root there, with `/dev/dri/card0`). Drivers that use the kernel's
`drm_gem_shmem_helper.c` (`vgem`, `virtio`, `bochs`, `vkms`) show the wrong part of a buffer in every piece, also without
Ferestre: the first program says so, and the second fails there.

### The warning before a shutdown, on real desktops

`gui_shutdown_guard.py`, above, uses stand-ins and runs in CI. What the desktops
themselves do was tried with **`tests/shutdown_desktop.py`**, which suspends one to three stand-in
games, presses the window's buttons and lists logind's locks. The computer really shuts
down in this test, so it runs only in a container that has a systemd of its own, and
refuses to start anywhere else. The container needs Plasma (or GNOME, or Sway) with this
repository and its build in it, a writable cgroup tree and a user whose session is started
by the systemd in there, then as that user, with the session's environment:

```sh
python3 tests/shutdown_desktop.py begin 2                    # games, all suspended
busctl --user call org.kde.Shutdown /Shutdown org.kde.Shutdown logoutAndShutdown
python3 tests/shutdown_desktop.py press "Resume Tiny Farm"   # or Cancel, "Shut down or sign out anyway"
python3 tests/shutdown_desktop.py show                       # what runs, and the locks
```

`logout` and `logoutAndReboot` are the other two. On GNOME it is `Shutdown`, `Reboot` or
`"Logout u 0"` of `org.gnome.SessionManager`. After "anyway" the container must have ended,
or the desktop in it for a sign-out. Without Plasma the games are only frozen programs with
a record, since Ferestre suspends none there. Last done on 28 December 2026 with Plasma
6.8.4, GNOME 51, Sway and systemd 262.

### The trial for suspended games that survive a reboot

**`native/card-notes/build.sh OUT test`** tests the library that notes what a game asks of the card
(sparse ranges, lent memory, priorities, shared syncobjs) with 8 threads and no card.

**`tests/card/`** gives running programs a new card file with all that they had in the old
one. `tests/card/README.md` tells how to try it with a stand-in for the driver, in a
container, and in which stages on a real card, **which it can reset**.

### The graphics memory of a suspended game

**`tests/suspend_vram.py`** moves the graphics memory of stand-in programs to a file
and back, with `crates/ferestre-vram`. It uses the real graphics card, so it is not in
CI, and **a mistake in what it tests can hang the card and take the desktop along**.
It starts nothing while a game runs or is suspended on the computer (exit status 75),
and ends at the first graphics error in the kernel's log (3). Close what matters to you
all the same. The programs have no window and no sound.

```sh
cargo build -p ferestre-vram --features faults --examples
python3 tests/suspend_vram.py --list
python3 tests/suspend_vram.py                     # all, about 11 minutes
python3 tests/suspend_vram.py moves every-failure # some of them
```

`--cover` (`tests/suspend_cover.py`) records what KWin shows, through its screencast and
PipeWire, while games that fill the screen are suspended, resumed and changed, also through
Ferestre's window. The desktop is magenta there, and neither that nor black may be seen
between two games for more than two frames or a tenth of a second, nor between a game that
cannot go on and its new start. Where the picture's file is kept is looked at with each
[place](SUSPEND-GAMES.md#where-suspended-games-go). With the setting off
the desktop must be seen, or the recording would prove nothing. It also kills whoever
suspends or resumes, ends a game that comes back, crashes the picture's own process, and
types over it. It has the picture come too late for the suspend, changes pictures faster
than their controllers are read (with `tests/overlay/fake_sdl.c`, so it needs `gcc`), and
has games that stay black. `COVER_ONLY=wayland COVER_PART=late COVER_ROUNDS=12` in its
environment runs a part of that, more often. Each frame is in the folder afterwards. It needs GStreamer's PipeWire
plugin, WirePlumber, NumPy, Pillow and a graphics node: KWin makes no pictures of windows
without one. It does not see the colours of HDR, or how smooth a real screen is.

`--mixed` (`tests/suspend_mixed.py`) is about these parts at the same time. With each place
for the memory, and the picture on the screen, it does something at a random moment of a
suspend and of a resume: `ferestre run`, whoever asked or the picture's process is killed,
the game is stopped, ended, wanted back or woken from the taskbar, or logind (a stand-in)
shuts down. The game must then run, be suspended or have ended, once, with a guard against a
shutdown if it is suspended, and without a picture, a program or a file left behind.
`MIXED_ONLY=is_killed MIXED_PLACE=ram MIXED_ROUNDS=9` runs a part of it, more often. Only `ferestre
run` is killed there, not the process that puts the game's memory back after that: without both, a
game whose memory was on the disk is lost.

**`python3 tests/suspend_session.py --taskbar DIR`** (`tests/suspend_taskbar.py`) runs Plasma's own
panel in that session and reads the games' icons from pictures of it, which are kept in DIR: before
a game, playing, suspended and resumed, with a window that has no icon, one that has its own, one
from a sandbox, two games with the same program, a game that Ferestre starts from an AppImage, one
that is kept in the taskbar, and one whose entry cannot be written or whose launch is killed. It needs `plasmashell`, and for the sandbox what `--native` needs.
Wine is not in it. The sign for a window without an icon that Wine draws is known by its colours
(`crates/ferestre-core/src/taskbar/look.rs`): look at a real game without an icon after an update
of Wine that changes that picture.

**`python3 tests/suspend_session.py --graphics`** (`tests/suspend_graphics.py`) does it with
Ferestre itself, in the private session above, with the same precautions: it does not
start, and ends, when somebody plays. A program that hashes every picture that it draws
belongs to the stand-in game. That is suspended and resumed 20 times, and also from the
taskbar, by two at once, with whoever asks for it or `ferestre run` killed (which must end
the game and say so, if `ptrace_scope` is not 0), with the launch's script killed, with a file
that cannot be read for a while, with the memory lost, beside a second game, and in
Gamescope. It is also resumed right after whoever suspends it was killed, resumed while its
launch cannot be asked, and `ferestre run` is killed at several moments of a resume: the
game must go on, or be ended and said to be lost. In the end the pictures must be the ones
that the program draws without that. If `vkcube` is there, a window that the card draws is
suspended too. With the headers of GTK 4 and epoxy, `tests/vram_window.c` opens a Wayland
window with 3 GB in 6000 mapped buffers, which is suspended and resumed while the test's
own mouse moves over it far faster than a real one: KWin would end it if it stayed on the
screen meanwhile. It takes about twelve minutes, and up to 8 GB of memory are allowed to it.

A Windows program is tried with `--proton DIR --exe "FILE ARGUMENTS"`: any that writes
"number hash" for each picture to its output, with `{frames}` in the arguments for how many.

`examples/vram_move.rs` is the program that moves the memory: it starts the stand-in in
a control group of its own, takes orders on its standard input, and with the feature
`faults` lets any one call to the kernel fail. `tests/vram_buffers.c` is the stand-in for
all but the pictures: a few hundred buffers that it writes to and looks at all the time.

| Case | What it checks |
|---|---|
| `moves` | five moves each of one process, two with a device each, two that share one, one whose main thread runs 32-bit code, and one that shares some buffers with another process, which have to stay |
| `many-mappings` | three moves of a program that has 5,000 buffers mapped, with the time that each takes |
| `refusals` | what cannot be moved is refused with a reason and goes on: a process with another one's memory mapped, a device that a process outside the game has too, user queues, a thread that does not stop, one that asks where to map a buffer for ever, and a kernel without the two calls (made to refuse them with seccomp) |
| `children` | a program that starts others all the time, which end while they are being stopped |
| `between-asking-and-mapping` | a thread that has asked where a buffer is to be mapped, but has not mapped it yet |
| `every-failure` | every call to the kernel fails once, on the way out and on the way back |
| `patience` | a way back that fails is tried again |
| `helper-dies` | the program that holds the memory is killed while it does: the game is ended at once. As where any program may trace any other (it is in a user namespace for that), another one takes the game over |
| `helper-dies-as-it-moves` | the same at any moment of a move, 12 times each way: the game goes on, is ended, or comes back where another may take it over. Then without the care that is taken for that, where it may be lost, but must be known to be |
| `game-dies` | the game is killed while it is held |
| `full` | the game comes back while another program has filled the card. Once that has ended, all of the game is on the card again |
| `full-for-good` | the card stays full after the game is back: the file is gone at once, and the game's device once the game itself has closed it |
| `comes-and-goes` | a game that makes graphics buffers and lets go of them all the time: each time its normal memory goes too, for it has not lent any. With 1500 of them it takes no longer |
| `busy` | a game that always has work waiting for the card: it is suspended at once, also again after it came back, and on a full card, and its normal memory goes each time |
| `nothing-grows` | 50 moves each of three programs leave no more descriptors, mappings, threads, children, buffers or memory than five |
| `opengl`, `vulkan` | every picture of a run with six moves is that of one without: `tests/vram_gl.c`, and ffmpeg with Vulkan filters |
| `other-kernels` | the same with `tests/vram_old_kernel.c` loaded into the mover, which has the kernel answer as older ones do: GPU addresses without their upper bits, and alignments in pages. With answers that nobody knows the memory has to stay on the card |
| `video` | a program that has the card decode video is refused |

The unit tests of the crate need no graphics card. They stop and resume `sleep`, which
needs a system that lets a program trace its own children.

### Wine configuration and winetricks, for real

`tests/wine_tools_real.py` opens both from Edit launch settings with real
runtimes and the winetricks of the system, sets the Windows version and turns a
DLL off in the one, installs a font in the other, and checks that prefix, the
other prefixes and what a small Windows program then sees. It clicks at fixed
places, so it needs an X server of its own of 1280x900 with openbox, never a
desktop, and a network for the font. Its head says what else and how to build
the program. `--variables` sets what a careless AppImage would, `--appimage`
runs a packaged Ferestre, and `--close` closes the window while winetricks is open.

### Suspended games over a restart

`crates/ferestre-room` has tests of its own, which make real private rooms where
the system lets a program do that and say `not tried` where not; `suspend/restart.rs`
in `ferestre-core` tests what the commands and the window do with a kept game.

**`tests/restart/`** does it with virtual machines that really restart, Arch and
Ubuntu 26.04. It needs `/dev/kvm`, Docker, 8 GB of memory and 25 GB of disk, but no
graphics card, and nothing of it touches this computer's session. `WORK` is a new
folder below `/var/tmp`:

```sh
packaging/criu/build.sh WORK/criu-out          # see docs/SOURCES.md
CARGO_TARGET_DIR=WORK/target cargo build --release -p ferestre-cli -p ferestre-room
cp -r scripts titles sources.lock.json WORK/src/   # for the trial `ferestre`
tests/restart/start.sh WORK
docker exec -it ferestre-restart bash          # the rest is in there
./prepare.sh arch arch.qcow2 /s/RUNTIME.tar.xz
./cycle.sh arch check64.exe game/check.log 3 reboot
GAMEENV=PROTON_USE_WOW64=1 ./cycle.sh arch win32.exe game/win.log 3 cut
GAMEENV=LIBGL_ALWAYS_SOFTWARE=1 ./cycle.sh arch "judge.exe 200" game/judge.log 3 reboot
./trials.sh arch wrong moved image cutting ferestre
./trials.sh arch update                        # the last one: the machine is newer then
```

A cycle keeps a program that runs, restarts the machine (`cut`: takes its power
away right after the save) and lets the program go on. `check.c` has eight threads,
which check 32 MB each, and most kinds of Windows objects; `win.c` draws with GDI,
plays a tone and reads a controller; `judge.cpp` draws with Direct3D 11 on the
processor and has a secret that only the memory knows. `verify.py` judges their
logs: no line missing, none twice, no error. Each program has its own X server in
its room. With the window on a real desktop it is done by `tests/restart/desktop/`, below.

| Trial | What it does |
|---|---|
| `wrong` | damages each part of a save, or changes what it depends on: each must be refused with its reason |
| `moved` | the game and its prefix are in another folder after the restart |
| `image` | the program that started the game ran from an AppImage, which is gone |
| `cutting` | the machine loses its power while the save is written: there is a whole save or none |
| `update` | every package is updated in between, the kernel, the C library and Mesa too, and the runtime is replaced |
| `ferestre` | all of it by `ferestre run`, `suspend`, `suspended`, `resume` and `end` in a headless KWin, with a stand-in window that lets go as Wine does; also newer progress and a damaged save, with which the game must start from its last save |

**`tests/restart/desktop/`** does it as a player would: in Plasma or GNOME as Arch has
them, with the desktop's own login, a restart in between, and every press in Ferestre's
window (`ui.py`, through the desktop's accessibility service). It needs a runtime whose
Wine lets go of the desktop, a release build of all four programs in `WORK/target`, CRIU
in `WORK/criu-out` and 30 GB of disk. In the same container:

```sh
cd desktop
./start.sh kde /s/RUNTIME.tar.xz               # or gnome; installs the desktop, about 1 GB
./all.sh kde                                   # each program over a restart, then all at once
./refuse.sh kde                                # saves that cannot be used, now or ever
./later.sh kde                                 # what passes, and what must not get in the way
./end.sh kde                                   # Plasma's own shutdown, restart and sign-out, with a game in memory only
./play.sh kde All LOCAL-ALL 1 games/LOCAL-ALL/judge.log
./update.sh kde All LOCAL-ALL games/LOCAL-ALL/judge.log   # last: the machine is newer then
./push.sh kde app                              # after a new build
```

The programs draw with Direct3D 11 and 12, Vulkan and GDI on the processor and play a
tone; all check what they draw or hold themselves. `HOW=cut CACHE=writeback` takes the
power away instead of restarting. `refuse.sh` damages a save, makes the saved progress
newer and changes the game, after which it must start by itself once; and it fills the
memory and leaves a drive out, after which the game must be kept, say why, and go on once
that is put right. `later.sh` starts the game with `ferestre run` as Steam, a Gamescope session or
a terminal without a desktop would, stops the service for keys or makes it slow, takes away
the drive of the prefix or of a linked folder of saved progress, fills the memory before a
resume from memory, kills the helper that brings the game back (`killed`: once, and the game is
kept; twice, and it starts from its last save), puts the game on exFAT, adds a second graphics card (`card`, which needs
the machine to be started again), and checks that the player's own Gamescope and an older
runtime are left as they were. It installs Gamescope and exfatprogs in the machine.
`end.sh` suspends a game while the disk is full, so that it is in memory only, has Plasma shut
down, restart or sign out, and answers the window that comes: it saves, cancels, closes the game or waits
for the time to run out. The game must then go on, or be gone. It also fills the disk again in between, makes the
drive so slow that the save takes minutes, and looks at a game that is on the disk already and at
the setting turned off. `machine.sh shot kde NAME` pictures the screen.

**`tests/restart/real/real-restart.sh`** is for a person at their own computer with an AMD card: it
is the only test that restarts that one, and the person does it. `before` starts two small
programs (`tests/card/frames11.cpp` and `frames12.cpp`, built by `tests/card/build-windows.sh`)
through a packaged Ferestre with settings, state and prefixes of its own, notes the sum of all that they draw,
starts them again, suspends them in the middle and says when to restart. `after` brings them back and
says `GOOD` if the sums are the same, and `clean` removes it all but the results. It needs no
`sudo`, uses no account or keyring, and refuses while a game runs or is suspended, with less than 10 GB
free, or after an update of the kernel. Beside it must be `kernel-log.sh` from `tests/card`, the
programs in `programs/`, and a runtime that lets go of the desktop in `runtime/TEST-restart`;
`REAL_RESTART_PREVIEW` is the folder that `build-preview.sh` made. Rehearse a change of it in a
machine of `tests/restart/desktop`, with `REAL_RESTART_ANY_CARD=1`.

What a game has on a graphics card is not in there: `tests/card/in-room.sh`, with the
`away-...` stages of `tests/card/trial.sh`, keeps programs that use an AMD card, ends them and
brings them back **on the real card, which it can reset**. `tests/card/trial-when-away.sh` waits for
a moment when nobody is there. `tests/card/lets-go.py` and `kernel-files.c` need a card but do not
stop or change anything, and run on an Intel one too. Without any card, `tests/card/run-fake.sh` tries the
same with a stand-in for the driver, which refuses what the kernel refuses. See `tests/card/README.md`.

### Xbox cloud saves

[Xbox cloud saves](CLOUD-SAVES.md) are tested without Xbox, an account or a real
save. **No test may talk to Xbox's storage, not even to read.** From small to
whole:

| | Covers |
|---|---|
| `cargo test -p ferestre-core cloud_saves` | the save folder read strictly and cut off at every byte, the choice of folder, the table of decisions, backups, an end at every step, and a model: several PCs, Players and a cloud do random things, also with prefixes deleted and old copies put back. No save may be lost without a backup, and none replaced in the cloud that this prefix has not had or the player has not decided against. `FERESTRE_SEEDS=5000` or `200-400` runs other rounds of it |
| `tests/test_cloud_saves.py` | the real `ferestre`, with scripts for the client and the game. In CI |
| `tests/gui_cloud_saves.py` | the window. In CI, see section 3 |
| `tests/cloud_saves_end_to_end.py` | the real client too, against the stand-in service in the client's sources: two PCs in turn, without a connection and at once, the connection cut at every request of a sync, all saves deleted on one of them, parts that come compressed, and that `look` and `copy` send nothing but GET. By hand, about eight minutes |
| `tests/cloud_saves_wine.py` | the shipped runtime too: a Windows program (`cloud_saves_wine.c`) reads through XGameSave what Ferestre wrote into a prefix that Proton has not seen, changes it, and Ferestre uploads that. By hand |

The two that are run by hand say at their top what they need. The client for the
first is built with `--features saves-test-server`: it signs in nobody and never
talks to Xbox. Build the program for the second as `run-tests.sh` builds
`xgr_tests.c`. Both belong before a release that changes how saves are read,
written or decided on.

### README screenshots

**`tools/readme-screenshots.py`** regenerates `docs/screenshots/*.png` from
the GUI fixtures above. It is not a test, and CI does not run it. Each picture
runs in its own user, mount, hostname, network and PID namespace. In it, `/home`,
`/tmp`, `/run/user`, `/run/media`, `/media` and `/mnt` are empty, the home folder is
`/home/player`, the hostname is `ferestre-demo` and the account is the
synthetic "Player One". The GUI runs in
a private virtual KWin session with the default renderer, so the dialog blur
appears as it does for users. The
script refuses to start the GUI if the real home folder is reachable. The
fullscreen pictures preload a small library that reports a handheld's screen
width, since the virtual screen has a desktop monitor's.

Friends and their chats come from `fake-social-v2.py`. Their gamertags are
longer than Xbox allows, so nobody has them. The games do not exist: their
artwork is drawn by `tools/readme_art.py`, which with a folder as its argument
writes all of it there to look at. The in-game bar opens over a game
that does not exist, with the session and the stand-ins of
`tests/overlay_widgets.py`, and never over a real one. The scenes look for
buttons and texts by name, not by place or icon. After a change of a name the
picture fails and says what it was looking for.

```sh
CARGO_TARGET_DIR=/var/tmp/ferestre-readme-target nice cargo build --release --offline -p ferestre-gui -p ferestre-overlay
nice python3 tools/readme-screenshots.py                       # all of them, into docs/screenshots
python3 tools/readme-screenshots.py --only home --out /var/tmp/shots   # one, for a look first
```

It also runs as root in a container that has the programs named at its top and
libadwaita. Root's home must not be `/root`, which the script would take for a
real one:

```sh
docker run --rm --init --network none --cap-add SYS_ADMIN --cap-add SYS_NICE \
    --security-opt seccomp=unconfined --security-opt apparmor=unconfined \
    --security-opt systempaths=unconfined --shm-size 1g \
    -v "$PWD:/src:ro" -v WORK:/work IMAGE sh -c '
        sed -i "s#:/root:#:/home/root:#" /etc/passwd
        python3 /src/tools/readme-screenshots.py --out /work/shots \
            --binary /work/target/release/ferestre-gui'
```

A picture is kept only if **`tools/readme_check.py`** finds nothing in any text
that was on the screen, and nothing in the file but pixels. By itself it checks
the README and the pictures there are:

```sh
python3 tools/readme_check.py --private ~/my-names.txt   # one word or name on each line
```

It knows e-mail addresses, XUIDs, home folders, private network addresses,
tokens, and the names of the computer and its user. It cannot know a gamertag, so
put yours and your friends' in a file outside the repository and give it to both
tools with `--private`. With tesseract installed it reads the pictures too.

Look at every picture before committing it.

**CI runs GTK 4.14 (Ubuntu 24.04).** AT-SPI naming and pointer behaviour differ
from newer GTK. Expect a GUI test that passes locally to fail in the `gui` job
now and then, and the reverse. To check before pushing, run `run_gui_ci.py`
in an Ubuntu 24.04 container with CI's packages (`libgtk-4-dev
libadwaita-1-dev at-spi2-core gir1.2-atspi-2.0 python3-gi openbox xdotool
gstreamer1.0-plugins-good gstreamer1.0-libav xvfb dbus-x11`, plus Rust to
build). Run the tests as an ordinary user, not root (`gui_updater.py` refuses
root, as the updater does), and give the container `--shm-size=1g` or more
(`gui_move.py` moves 70 MB into `/dev/shm`, and Docker's default is
64 MB).

### What CI runs on a pull request

`.github/workflows/rust.yml` runs every job on a push to `main`. On a
pull request it runs only what the change can affect, decided by
`.github/scripts/ci-changes.sh` in the hosted `preflight` job, which also
checks formatting:

| Job | Runner | On a pull request |
|---|---|---|
| `preflight` | hosted | always: rustfmt, and which jobs below the change needs |
| `test` | self-hosted, one build slot (`FERESTRE_RUNNER_LABELS`) | always: clippy, the workspace tests and every offline script test, in a build directory that outlives the job |
| `msrv` | hosted | when `crates/`, `Cargo.toml` or `Cargo.lock` change; `cargo +1.88 check --all-targets` instead of the full test run |
| `gui-build`, then `gui` ×4 | hosted | when the crates, `titles/`, `tests/fixtures/`, the GUI tests, their drivers, `run_gui_ci.py` or `gui_ci.json` change; built once, tested in four shards at once |
| `bar` | hosted | when the chat's crate, `native/`, `packaging/layer-shell/` or the frame counter's tests change: the chat's clippy and tests and its check with Rust 1.88, the frame counter for 64 and 32 bits against its stand-in driver, and the layer-shell libraries |
| `sources` | hosted | when `sources.lock.json`, `.gitmodules`, `third_party/`, `scripts/check-sources.sh`, `scripts/source-pins.py`, the license fixtures or the core's `bar/social` change: the client's own tests, and the core's friends and chats against it |
| `ci-ok` | hosted | always, last: fails unless `preflight` and `test` passed and every other job passed or was skipped; the one check to require |

The workflow and `.github/scripts/ci-*.sh` switch all of them on. A newer push
cancels the pull request's older run; runs on `main`, tags and manual
runs are never cancelled. `guards.yml` cancels the same way, and also
cancels an older push to a branch other than `main`. A test that
hangs is killed with everything it started (`run_gui_ci.py` runs each in its
own session); a shard job stops after 25 minutes. A skipped job is not a pass: when a change needs a
job the filter does not see, add the path to `ci-changes.sh` and to
`tests/test_ci_changes.py`.

Measured locally on four cores (2026-11-22): the `test` job's cargo work
takes about 66 s from an empty build directory and 20-35 s warm, alone or with
a second pull request's `test` running at once; the GUI shards take
117-139 s each in the GTK 4.14 container. Before this layout a pull request
took about 42 build-slot minutes and 20-34 minutes of wall clock with two
pull requests open; it now takes one slot for a few minutes.

The runtime and release workflows run on hosted runners only; how a runtime
tag reuses `main`'s build is in docs/RELEASING.md ("Runtime promotion").
`scripts/build-runtime.sh <work dir> --until clone` clones the locked Proton
graph and checks it against `sources.lock.json` locally in a few minutes,
without Docker.

## 4. Runtime suites (Wine DLLs under Wine)

`tests/run-*.sh` compile a small Windows test program, then run it under the
built Wine against the DLL being tested. They need the Proton build tree
(`XODUS_BUILD_DIR`, see `scripts/xodus-env.sh`) and Docker for the
cross-compiler.

| Script | DLL / area |
|---|---|
| `run-tests.sh` | xgameruntime: saves, Store, task queues, licences |
| `run-account-roles-tests.sh` | xgameruntime: Store/Player account roles, async completion callbacks |
| `run-xnetworking-tests.sh` | XNetworking certificate checks against a loopback HTTPS fixture |
| `run-gameinput-tests.sh` | gameinput (`GAMEINPUT_ARCH=i386` for 32-bit) |
| `run-ntdll-tests.sh`, `run-appmodel-tests.sh`, `run-concrt-tests.sh` | ntdll, kernelbase package identity, concrt140 |
| `check-runtime-modes.sh` | display modes, inside the SDK with its own headless compositor |
| `check_runtime_media.py` | that a built runtime has every library its VP8, VP9, Opus and Vorbis plugins need, except the ones every desktop has, with the licences, and no FFmpeg. It reads files and runs nothing, so it needs neither the build tree nor Docker |

Most suites accept `REBUILD=1` to rebuild the DLL first, plus overrides for
testing a DLL from elsewhere: `BUILD_DIR`, `TOOL_DIR` (a runtime to copy
Wine from) and a per-suite `*_TEST_DLL`/`*_TEST_UNIXLIB`. Read the header of
each script for its own.

`tools/in-container.sh` runs the compiler in the Proton SDK image. With a
local Docker it mounts the trees. With a remote one (a `docker context` or
`DOCKER_HOST` that is not a local socket) it streams the sources in and the
binary out, which covers every suite's compile step. It refuses `REBUILD=1`'s
`make`, which needs the build tree mounted: run that build on the host.

`tests/stage-runtime.sh SRC DEST` makes an independent copy of a runtime to
patch for a test, so a test never writes into an installed one.

## 5. The in-game bar's frame counter

`native/bar-layer` is a Vulkan layer that times a game's frames, and
`crates/ferestre-core/src/frames.rs` reads what it writes. The reader's
arithmetic, stale detection, hand-over between processes, damaged files, the
launch variables and the anti-cheat rule are unit tests:
`cargo test -p ferestre-core frames`.

**`tests/run-frames-layer-tests.py`** builds the layer and checks it from the
other end, against real Vulkan drivers and a program that presents a known
number of frames at a known rate:

```sh
cargo build -p ferestre-core --example frames
python3 tests/run-frames-layer-tests.py --reader target/debug/examples/frames \
    --device llvmpipe --device Intel        # parts of Vulkan device names
```

| Part | What it checks |
|---|---|
| `frames_layer_mock.c` | the layer against a stand-in driver, 64-bit and, where gcc can, 32-bit: files it must refuse, failed presents returned and not counted, several windows, devices, threads and forked processes, and who gets the file when two processes present at different rates (on a clock of its own, so without waiting) |
| `frames_present.c` | on each `--device`: every present counted at 30, 60, 144 and 500 Hz and unlimited, the rate within 2%, nothing new from the Khronos validation layer, a 60 Hz game measured beside a larger window of another process at 1.25 and 0.8 Hz, and that the loader finds the layer only when asked and leaves the player's own layers alone |
| `--wine DXVK` | the same count from a Direct3D 11 program (`frames_d3d11.c`) under Wine with an unpacked DXVK release |
| `--cost` | unlimited presents with and without the layer, 40 runs of each in turn; wants a quiet machine |

Run it in a container. It needs a Vulkan driver, the Vulkan and xcb headers,
the Khronos validation layer and Xvfb, and for `--wine` also Wine and mingw-w64.
It presents to a headless surface, or to an Xvfb of its own where the driver
has none, and never to the desktop. Give the container `/dev/dri/renderD128`
and its group to test a real GPU. Run it in an Ubuntu 20.04 container as well,
without `--reader`: its Vulkan loader (1.2.131) is from before several of the
variables newer ones know. On a busy machine a failed "the test program kept
it up" means that the rate was not reached, not that it was measured wrongly.
CI runs only the first part, with `--only mock`, which needs a C compiler and
the Vulkan headers and no Vulkan driver.

That the Gamescope a launch starts does not load the layer is checked in
`tests/test_game_session.py`.

`cargo run -p ferestre-core --example frames -- read DIR 10` shows the
readings of a running launch, given its `FERESTRE_BAR_DIR`.

### The bar's volume, friends and achievements

`bar/audio.rs` and `bar/social.rs` in `ferestre-core` have no window. The rules
for whose stream is whose, and everything about friends and achievements, are
unit tests: `cargo test -p ferestre-core bar::`. The latter run
`crates/ferestre-core/tests/fixtures/fake-social-client.sh` in place of the
Xodus client, with every answer and failure it can give; no account and no
network is involved.

For the client's `social` commands (`bar/social/people.rs`) that script hands
over to **`fake-social-v2.py`** beside it, which needs Python 3 and has two
accounts with invented people, requests, chats, parties and invites. To use both
in a test of a view, make a folder for the run and in it

- a link `client` to `fake-social-client.sh`: that is the client's program,
- `capabilities` with `"social-v2","send-message-v1","social-search-v1",
  "add-friend-v1","chat-session-v1"`; without the last one it is an older client,
  which has no process for an open chat,
- `profiles` with
  `{"id":"abababababababababababababababab","label":"Anna"},{"id":"cdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcd","label":"Ben"}`.

A change is kept, so who is accepted is a friend in the next answer. `social.json`
in that folder, which can be written at any time, makes answers slow or wrong, for
all or for one account, and `world.json` is what there is: `{"friends": {"wait":
2.5}, "accept": {"code": "timeout"}}`. `asked` has a line for each call, with what
came in on stdin. The head of the script says it all. By hand:

```sh
echo '{"xuid":"2500000000000002"}' | ./client --profile abababababababababababababababab social person
```

**`real-social-client.py`** beside it puts the client's own code in the place of
`fake-social-v2.py`, for the same tests, to see that the two agree. It runs the
client's test program, which has a stand-in for the sign-in and sends each request
to a small server that the script starts on this computer. The shipped client
cannot be pointed anywhere else, so its sign-in, the real addresses and
`account-profiles` are not part of this. Build the test program in a checkout of
the Xodus client that has `social`, and name it:

```sh
cargo test -p xodus-cli --no-run        # prints the program's path
FERESTRE_TEST_XODUS=/path/to/xodus_cli-... cargo test -p ferestre-core --lib social::people
```

`gui_friends.py` and `overlay_friends.py` take the variable too. After a change to
either side run all three. CI runs the first, in the `sources` job.

The tests of `bar/xbox_page.rs` use scripts for browsers. One test is left out
unless it is asked for, because it opens the real browser of the machine. Run it in
a container with Chromium, an X server and no network:

```sh
cargo test -p ferestre-core --lib -- --ignored --nocapture a_real_browser
```

**`tests/run-bar-audio-tests.sh`** checks the volume control on a private
PipeWire, WirePlumber and pipewire-pulse in a container without a network. A
game under Wine (`tests/bar_audio/tone.c`) plays beside another game, a call and
a music player that the first game opened, and a program that claims the game's
process number. It checks with `pw-dump` that only the game's streams change,
while they come and go, when the sound server restarts, and after the launch
ended. A game that a launcher (`tests/bar_audio/starter.c`) starts with an odd
command line is found too, and so is a Linux program in a sandbox with process
numbers of its own, played through PipeWire and through PulseAudio's interface.
The script uses the image of
`tests/overlay/Dockerfile`, which `tests/run-overlay-sessions.sh` makes. Run it
with `FETCH=1` once, so that the build can download its crates. It takes about a
minute. CI does not run it.

## 6. Real titles, end to end

These use the installed launcher, the signed-in account and real game files.
They prove that a title launches and runs, which nothing above can.

**`tools/headless-title.sh <product-id> [seconds]`** runs one installed title
through `ferestre run` in a headless gamescope, in its own systemd scope. It
samples which game executables are alive every 30 s and takes a screenshot
each time. Afterwards it stops only what it started and prints a private
output directory containing `summary.txt`, `shot-*.png`, `launch.log` and
`game.stderr`. A title passes if its executable is still listed at the last
sample, the screenshots show the game rather than an error dialog or a
black screen, and `game.stderr` shows no crash before the final stop.
`FERESTRE=` picks a different AppImage, such as a preview build.
`INPUT=<script>` plays a `tools/wine_input_bot.c` script into the game at
`INPUT_AT` seconds, from inside the game's prefix, to get past title screens
and menus. For example, `focus Batman`, then `key 0D` with waits between the
presses. `close` asks the focused window to close, as its close button
would, to check what a title does on a normal quit: with `focus Stardew`,
`wait 1000`, `close` at `INPUT_AT=60`, Stardew Valley's launch log ends in
`=== exited rc=255, this title's normal exit ===` (see `normal-exit-codes` in
`titles/SCHEMA.md`). The script header says how to build the bot.

**`tools/headless-suspend.py start|do|stop DIR`** suspends real, installed
titles off-screen. It makes a private KWin session on the graphics card, with
its own D-Bus, systemd user manager, `/tmp` and a silent PipeWire sink, and
works on copies (reflinks) of the titles, their prefixes and Ferestre's state,
so no save or setting of yours is touched. Only the client's programs get the
real session bus, for the sign-in: it refuses to start unless a keyring is
unlocked there, because a client on a private bus makes a wallet ask for its
password. Friends see the title being played. It ends its games when somebody
starts a game or Ferestre, or when less than 8 GB of memory are free. PlayFab
saves (Forza Horizon) upload when the game closes, also from a copy: do not use
it for those. `DIR` is created for you alone. One that exists already is refused,
by every verb, if it is a link, not yours or open to other users, and so are
`home`, `games`, `client` and `shots` in it: anybody can make a folder in
`/var/tmp`, and what is in this one is run. `chmod 700` those of an earlier
version, if you made them.

```sh
tools/headless-suspend.py start /var/tmp/suspend --client CLIENT_DIR &   # "ready"
tools/headless-suspend.py do /var/tmp/suspend add 9MWR1NC6VQ6L
tools/headless-suspend.py do /var/tmp/suspend launch 9MWR1NC6VQ6L
tools/headless-suspend.py do /var/tmp/suspend cycle 9MWR1NC6VQ6L 10 5    # times, memory
tools/headless-suspend.py do /var/tmp/suspend shot after                 # look at it
tools/headless-suspend.py do /var/tmp/suspend end 9MWR1NC6VQ6L
tools/headless-suspend.py stop /var/tmp/suspend
```

`CLIENT_DIR` holds `xodus-cli` and `xodus-service`, as in an extracted AppImage
(`usr/lib/ferestre/client`). Suspend a title for a few seconds, for 65 seconds
and for more than five minutes: Minecraft Dungeons II goes on after 55 seconds,
and ends itself after 62, which its recipe says (`suspend-problem` in
`titles/SCHEMA.md`). To suspend it all the same, put a recipe without that line in
`DIR/home/.config/ferestre/titles`. The script's own help lists the other verbs.

**`tools/wait-for-install.sh`** blocks until the install queue finishes
another title, then prints `installed: <ID>.json`, or `queue empty`. Run it
in the background and follow it with `headless-title.sh`.

```sh
tools/wait-for-install.sh            # background; wakes when a title lands
tools/headless-title.sh 9MWR1NC6VQ6L 120
```

Some titles have drivers that go past the menus without a person. They are
older, and they drive the live desktop's KWin and input, so use them only when
the person has said so:

| Script | Title |
|---|---|
| `tools/drive-fh5.py` | Forza Horizon 5, through its welcome screen |
| `tools/drive-aoe.py` | Age of Empires DE, into a match |
| `tools/auto-join.py` | Minecraft Bedrock server-join freeze reproduction |

They keep their output private through `tools/private_out.py`.

## 7. Diagnostic tools

Use these when a title fails and the log does not say why.

| Tool | Use |
|---|---|
| `tools/pe-inspect.py`, `tools/peek-image.py`, `tools/peek-fault.py` | read a decrypted, memfd-only game image while a launch is in flight (entry point, TLS, bytes at a faulting address) |
| `tools/pe-holes.py` | find elided call sites in a PE image |
| `tools/wgs_dump.py`, `tools/wgs_selftest.sh` | inspect, and exercise the writes of, a Gaming Services save folder |
| `tools/xsts_probe.py`, `tools/msa_probe.py`, `tests/endpoint_suite.py` | which service tokens and endpoints a title can reach. Never prints token material |
| `tools/*.c` probes | small Windows programs for one API each, built with `tools/in-container.sh` |

For a launch problem, start with `ferestre doctor`, then
`~/.local/state/ferestre/launches/<id>.stderr`. After that, look at the
title's `<slug>-launch.log` in the games directory. A known failure has a
`log-match` in its recipe's `[[issues]]`.
