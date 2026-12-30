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
No test hooks are compiled into the binary. Build first, then run under a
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
| `gui_friends.py` (also `--narrow`, `--controller`, `--by-accident`, `--sign-out`) | the Friends page with two invented accounts (`fake-social-v2.py`) and a stand-in browser: requests, favourites, chats, cards, questions, a search for other players and a friend request to one, Xbox's page, a Player change that leaves nothing behind, slow and failing answers, messages that are there at once and once, also with an older client, 500 friends, one page at a time, a controller only, presses at the moment when what has the focus goes, which answer no request, and a slow, a failing and an early sign-out during which nothing of the account is read or kept and the in-game bar can see who leaves |
| `gui_in_game_bar.py` | Settings, "In-game bar": on by default, one notification about it with a button that leads there, no question about the shortcut until the player asks for one, that on X11 and from a stand-in portal that refuses and then grants it, the reason where the bar cannot work, and that turning it off is kept and ends a call in a bar that runs (a stand-in for the bar) |
| `gui_launch.py`, `gui_running.py` | the launch spinner, the running state, Return to game and Stop |
| `gui_play.py` | `ferestre bar play`, by which the in-game bar has the window play a title: with no window open, with one open (there stays one), with one from before the action (the desktop says why not), with one that is about to close, a title that is not installed, and accounts that load late |
| `gui_already_running.py` | Play on a title already running in its prefix, started elsewhere: Leave It Running, Close It and Close and Start Again, against a fake game, `wine` and `wineserver`, with a second fake game in another prefix that must be left alone; and the editor's Reset to defaults |
| `gui_notifications.py` | notifications stack: three fired together are all on screen at once in a 1280x900 window, newest at the bottom; Dismiss notification, a failed launch replacing its own "Starting", and F6 then Escape from the keyboard |
| `gui_transfers.py`, `gui_update_existing.py`, `gui_update_resume.py` | the install/update queue |
| `gui_move.py` | moving an installation between drives |
| `gui_controller*.py` | controller navigation, glyphs, focus, the on-screen keyboard; and that the window ignores the controller while the in-game bar is open over a game |
| `gui_artwork.py`, `gui_library_error.py`, `gui_client_deps.py`, `gui_runtime_selection.py`, `gui_updater.py`, `gui_window_controls.py` | as named |

The fixtures they use are `fake_packagekit.py`, `https_fixture.py`,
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
python3 tests/suspend_session.py --back                       # when the window comes to the front after a game
python3 tests/suspend_session.py --keep /var/tmp/logs         # keep the logs
python3 tests/suspend_session.py --only two_come_back_in_any_order   # some of its tests, by name
```

It checks that the game's scope holds the game and nothing of Ferestre, that it
stands still with its window minimised and most of its memory out, that what is
held for it goes and comes back, and that bringing its window back wakes it. It
is refused with anti-cheat, on another desktop, without enough memory, with
something else in its prefix or another program's window in its scope. Then come
the ways it can end or lose something: with and without a save, `ferestre run`,
its script or the game itself killed, a state folder that cannot be written, a
record that is gone, closed from the taskbar, and a sign-out: KWin closing its
windows, the session's target stopped, and KWin gone while the login's systemd
stays. The stand-in also takes on what real games were seen to do: one that brings
its window back when it loses the focus (Stardew Valley), one that closes only
while its window is shown (Minecraft for Windows), and one that ends itself after a
pause (Minecraft Dungeons II). Two games are suspended and resumed in both orders.
The bar's Suspend is sent to a real launch through a socket held by the test, and
clicked in the real bar, if `ferestre-overlay` is built. Where there is Gamescope
and a graphics card, a game is also suspended in the Gamescope that Ferestre
starts for it. `ferestre suspend` is also killed just after the freeze, a game that
is slow to save is suspended as it closes, and one is told to end several times
just after it was resumed. It takes about four minutes.

`--window` (`tests/suspend_window.py`) does it with the window's buttons, and
closes the window meanwhile. Another game is played in place of the first, from the
window and from the real bar, with the setting on (no question) and off (one). The
other one must not start if the first is not suspended after all, nor before its
memory is out, and the first goes on if the player cancels. It also suspends a game
just as it is being stopped, starts another while one is still saving, lets one end
itself after a pause, kills its launch, tries to sign its account out, and closes
Ferestre with two games suspended. One change at a time: Play is pressed while the
memory of the first game still moves, and the first game is wanted back while the
other one starts. With five games suspended, one is resumed in place of a sixth that
runs. The window is also closed in the middle of a change, a game is suspended while
the close question is there, and the desktop signs out. That is a stand-in for
Plasma's sign-out: KWin closes the windows, and the test takes the name that Plasma's
own program has then. The bar also finds that it cannot open the window, changes
from one game to the other without Ferestre's window between, and has Suspend and
Stop bring that window to the front. It takes about five minutes.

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
with at most 2 GB of memory: a D-Bus session, a systemd user manager of its own,
and KWin on a virtual display. Nothing outside of that unit is frozen. The
memory really goes to whatever this machine swaps to, about 250 MB at a time.
Without KWin 6, or in a container without systemd, it exits with status 77; CI
does not run it. It says nothing about a graphics card's memory or a slow swap;
for real games there is `tools/headless-suspend.py`, below.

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
libadwaita-1-dev at-spi2-core gir1.2-atspi-2.0 python3-gi openbox xvfb
dbus-x11`, plus Rust to build). Run the tests as an ordinary user, not root
(`gui_updater.py` fails as root), and give the container `--shm-size=1g` or
more (`gui_move.py` moves 70 MB into `/dev/shm`, and Docker's default is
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
command line is found too. The script uses the image of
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
