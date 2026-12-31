# Compatibility

Which Xbox GDK / Microsoft Store titles have been run on Linux with this
project, and exactly where the ones that fail stop.

## Read this first

**Many titles remain untested, and an untested title may expose another runtime
gap.** The matrix below records the titles with checked-in recipes. The GDK runtime is written against the
*observable* behaviour of the API — task queues, async, users, storage,
networking, save games, packages — so each new title remains useful evidence.

There are two separate reasons a title fails, and telling them apart is most of
the value of a report:

- **A gap in this project.** The title asks for an API that is missing, stubbed,
  or subtly wrong, and says so in its own log. This is fixable, and the log line
  usually names the thing.
- **The title defending itself.** Some Store builds carry code protection, and
  it is tempting to stop there. Be slow to: Forza Horizon 5 looked exactly like
  that twice -- it dies in a static initialiser before reaching any runtime API,
  inside code whose direct calls have been replaced by deliberately invalid
  bytes -- and both times the real cause was this project telling it something
  untrue about itself. It now drives with a restored Windows profile and uses
  its online services. The fixes supplied the filename and image
  bytes its handler expected, then corrected the runtime's async return value
  and package identifier.

So: **a clear failure report is worth as much as a success report.** "Does not
launch" is worth nothing. "Exits with no window, last line is
`Failed to Register TaskQueue Monitor`" points at one function. If you own a
title nobody has tried, running it once and writing down where it stopped is a
real contribution even — especially — when the answer is that it does not run.

**Before you paste anything: a session log contains your gamertag, your XUID and
your save-folder ids.** See [Reporting a title](#reporting-a-title) below.

Current launcher: [0.2.0](RELEASE-0.2.0.md), using runtime **11.0.20261231.1**. The launcher shows these states on its tiles and in Game details. The [0.1.27 notes](RELEASE-0.1.27.md) say what was and was not tested on runtime 11.0.20261124.1; the [0.1.26 notes](RELEASE-0.1.26.md) describe the runtime fixes behind Hogwarts Legacy, Batman: Arkham Knight, Dead by Daylight and Death Stranding Director's Cut; the detailed [0.1.16 qualification](RELEASE-0.1.16.md) describes earlier launcher and controller fixture coverage. The title-specific results and dates below come from the recipes; they are not refreshed merely because the launcher changes.

## The matrix

<!-- BEGIN GENERATED MATRIX (.github/scripts/gen-compatibility.py) -->

| Title | Store id | State | Notes | Verified |
|---|---|---|---|---|
| Age of Empires II: Definitive Edition | `9NJDD0JGPP2Q` | Playable | Signs in, and a skirmish against the computer starts and can be saved. Long matches, campaigns and multiplayer were not checked. | 2026-12-29 |
| Age of Empires: Definitive Edition | `9NJWTJSVGVLJ` | Playable | Boots, starts a custom game and plays. | 2026-09-06 |
| Balatro | `9PK087LNGJC5` | Playable | Community report confirms 10 minutes of smooth gameplay without workarounds. | 2026-12-09 |
| Batman: Arkham Knight | `BSLX1RNXR6H7` | Playable | Signs in, creates its save and plays; checked by a person. | 2026-11-22 |
| Clair Obscur: Expedition 33 | `9PPT8K6GQHRZ` | Playable | Playable start to finish, with working saves and video. | 2026-09-06 |
| Control Standard Edition | `9PL1J8PJKH29` | Playable | Starts and plays; checked by a person. | 2026-11-22 |
| Crash Bandicoot N. Sane Trilogy | `9NJ2FD5HJ7SB` | Playable | Starts and plays; checked by a person. | 2026-11-22 |
| Crossout Remastered | `C0FZNGPNQQRQ` | Playable | Matches, garage and BattlEye work through the BattlEye launcher with the game files at their real paths. | 2026-12-21 |
| DOOM 64 | `9MXND4PQLK3W` | Playable | Plays. | 2026-09-06 |
| DREDGE | `9MSVVM5NS9L6` | Playable | Plays. | 2026-09-06 |
| Dead by Daylight Windows | `9NMS4SFNBGBH` | Playable | Signs in, loads its Store content and plays; checked by a person. Real-money purchases are not supported. | 2026-11-22 |
| Dune: Awakening | `9PJ6FV3130QZ` | Playable | Gameplay confirmed by the player. | 2026-10-13 |
| Fallout | `9N42CT1J5WGW` | Playable | Starts directly in borderless mode with the high-resolution patch's alternate mouse input. | 2026-12-07 |
| Forza Horizon 5 | `9NNX1VVR3KNQ` | Playable | Plays with a restored Windows career; title services and the live Festival Playlist load after generic authentication and endpoint-discovery fixes. Player confirmed the online fix. | 2026-09-07 |
| Forza Horizon 6 | `9NR1R1XWLCNB` | Playable | Gameplay and Continue with saved progress confirmed by the player. Also plays with separate Store and Player accounts: the Store account's Game Pass licence, the Player account's gamertag, profile and saves. The in-game store lists its content; purchases are unsupported. Online races and cloud saves after a crash are untested. | 2026-11-24 |
| Gears 5 | `C2KDNLT2H7DM` | Playable | Campaign and multiplayer play with Easy Anti-Cheat; the launcher supplies EAC's Linux library, which the Xbox PC package lacks. | 2026-11-21 |
| Gears of War: E-Day | `9N4PT8HGCDHQ` | Playable | Xbox sign-in and tutorial gameplay verified with HTTP/2. Online deployment was observed. An earlier intermittent lobby crash was reported resolved by the player on 2026-11-24. | 2026-11-21 |
| Goat Simulator 3: Windows Edition | `9PDS2N82QNXG` | Playable | Playable, confirmed by the player offline and online. New games save and resume across relaunches, and Quit Game exits. Peer joining and voice are untested. | 2026-10-11 |
| Halo Infinite | `9PP5G1F0C2B6` | Playable | Campaign, Academy training and multiplayer run; campaign save restoration was confirmed locally. The earlier intermittent offline display was reported resolved by the player on 2026-11-24. | 2026-10-10 |
| Halo: The Master Chief Collection | `9N6VPDLQDVT5` | Playable | Halo CE and Reach campaign content is detected and loads with the official Anti-Cheat Disabled executable. Local Save/Quit and clean game exit tested. | 2026-10-23 |
| Hollow Knight: Silksong | `9N116V0599HB` | Playable | Playable, confirmed by the player on the local Game Pass installation. | 2026-10-10 |
| Minecraft Dungeons II | `9P5786PJB9RP` | Playable | Account sign-in, Store licence verification and Squid Coast gameplay work with the matching updated runtime. A DualShock 4 over USB or Bluetooth drives it without Steam, and Steam Input pads work from a Steam shortcut. With separate Store and Player accounts, an online hero gets a party code and an online session. A second player can join by party code and play in the same world. Long sessions and cloud saves are untested. | 2026-12-19 |
| Minecraft for Windows | `9NBLGGH2JHXJ` | Playable | Signs in to Xbox Live, loads the profile, plays, and joins third-party servers from the in-game list. Also signs in as a separate Player account using the Store account's licence. | 2026-10-17 |
| Overthrown | `9MT5KSV3RCWD` | Playable | Plays. | 2026-09-06 |
| Retro Classics | `9MTVJ3HHTQGS` | Playable | Playable, confirmed by the player. Signs in, loads the catalogue and streams Tennis; broader game, controller and save-restore coverage is not separately qualified. | 2026-10-10 |
| RuneScape: Dragonwilds | `9P402RWR63H4` | Playable | Plays; more than an hour of play confirmed by the player. | 2026-11-29 |
| Stardew Valley | `9MWR1NC6VQ6L` | Playable | Plays. From a Steam shortcut, the shortcut's Steam Input controller layout applies, and Steam sees the game exit. | 2026-10-18 |
| DEATH STRANDING DIRECTOR'S CUT | `9NQGN8TGNT8P` | Playable, with issues | Reaches the title menu, starts a New Game and plays the opening into the world; online features fall back to Offline Mode. | 2026-11-24 |
| Hogwarts Legacy | `9MT5NJ5W7B8Z` | Playable, with issues | Xbox sign-in and two hours of play confirmed by the player with callback waits enabled. A first launch can close while it prepares shaders; see the issues below. | 2026-11-22 |
| NINJA GAIDEN 4 | `9P0SQ1S72G4J` | Playable, with issues | Community report: playable. The game's VP9 videos need a runtime newer than 11.0.20261223.1; not yet tried with one. | 2026-12-28 |
| Trailmakers | `9NSFGM8J6MBJ` | Playable, with issues | Single player and online multiplayer work; blueprints made on Windows or Xbox do not appear. | 2026-12-20 |

Generated from `titles/*.toml`. Each row's recipe is the file named after its Store id, and `titles/SCHEMA.md` says what is in one.

<!-- END GENERATED MATRIX -->

### What the states mean

| State | Meaning |
|---|---|
| Playable | Played far enough that nothing is known to be broken. |
| Playable, with issues | Plays, but something in the recipe's issue list is wrong or has to be worked around. |
| Starts, menus only | Reaches a menu and goes no further. |
| Does not run | Downloads and decrypts, never reaches a window. |
| Untested | A recipe exists. Nobody has reported running it. |

The vocabulary is defined in `titles/validate.py`, which rejects a recipe using
anything else — and rejects any state but `untested` that carries no date,
because a matrix entry without one is a rumour.

## Reporting a title

Two forms, both under
[New issue](https://github.com/icex/ferestre/issues/new/choose):

- **Title report: it works** — for a title that reaches gameplay. What is
  wanted is the recipe: the product id, the executable path inside the package,
  and anything you had to do that is not in `docs/RECIPES.md`. That becomes a
  `titles/<store id>.toml` and a row in the matrix above.
- **Title report: it does not work** — for everything else, including downloads
  that never start. Where it stopped and the last lines of the log are the whole
  report.

Before you open either one:

1. Read the troubleshooting table in
   [RECIPES.md](RECIPES.md#5-troubleshooting-every-error-we-actually-hit-and-its-fix).
   Most of the failures seen so far already have a cause and a fix there.
2. Reproduce with `WINEDEBUG=+debugstr`, which is by far the most useful channel
   for a GDK title: the game's own `[INFO]`/`[ERROR]` lines say which API failed.
3. **Redact the log.** Do not skip this.

### Redacting a log

A launch log contains, at minimum, your gamertag, your XUID, your save-folder
ids, and — if you turned up the logging — Xbox Live tokens. None of it helps
anyone read the report, and a token in a public issue is a live credential until
it expires.

```sh
sed -E \
  -e 's/\b[0-9]{16}\b/<redacted>/g' \
  -e 's/\b[0-9a-fA-F]{16}_/<redacted>_/g' \
  -e 's/eyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9._-]+/<redacted>/g' \
  -e 's/(XBL3\.0 x=)[^;" ]*/\1<redacted>/g' \
  -e 's/(Bearer )[A-Za-z0-9._~+\/=-]{12,}/\1<redacted>/g' \
  -e 's/YourGamertag/<gamertag>/gI' \
  ~/xbox-games/<title>-launch.log > /tmp/report.log
```

Replace `YourGamertag` with yours: that one cannot be guessed by a pattern, and
it is the field people forget. Then **read the result** before pasting it. A
regex catches shapes, not everything; a game that prints your account name in
its own format will still be in there.

Never attach a whole log file, a package, a `.msixvc`, a licence, a content key,
or a save. Fifty lines around the failure is what gets read anyway. If a
maintainer needs more they will ask.

If you have already pasted a token somewhere public, see
[SECURITY.md](../.github/SECURITY.md) — editing the comment is not enough,
revoke it.

## How this page is generated

Nothing in the table is typed by hand. `titles/*.toml` holds the recipes the
launcher runs from; `titles/validate.py --matrix` renders them, and refuses to
render a recipe that does not validate; `.github/scripts/gen-compatibility.py`
puts the result between the markers above. So the matrix cannot quietly
disagree with what the code does.

```sh
titles/validate.py                              # check the recipes
.github/scripts/gen-compatibility.py            # rewrite the table above
.github/scripts/gen-compatibility.py --check    # what CI runs on every change
```

Editing the table by hand will be undone by the next run, and CI will have
failed before then. Edit the recipe instead.

A title moves state when someone runs it, not when it seems likely to work.
