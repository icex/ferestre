# Roadmap: from patches to a launcher

The goal is something a person can install and use: sign in, see the titles they
own, download one, keep it updated, and play it — the role mcpelauncher plays
for Bedrock on Android, for Microsoft Store titles on Linux.

## Current qualification

Release 0.2.0 pairs with runtime 11.0.20261231.1. It adds the in-game bar, Xbox
friends and chats, and, off by default, suspended games. What was tried with
real games, and what only with stand-ins, is in its
[release notes](RELEASE-0.2.0.md). The releases from 0.1.28 to 0.1.37 have
notes of their own in this folder.

Release 0.1.27 pairs with runtime 11.0.20261124.1. Games Steam installed join
the library and start through Steam, with experimental neural rendering; every
tile and game details page shows how well the title runs; launch settings and
details are tabs, and handhelds get their own layout. The client service
matches endpoint paths with or without a leading slash. The runtime builds DXVK from a
fork with GE-Proton's DXGI fixes, caps the reported video memory budget, and
keeps a Wayland top-level surface its client surface still needs. See
[release qualification](RELEASE-0.1.27.md).

Release 0.1.26 pairs with runtime 11.0.20261122.2, the first release that
publishes it; 0.1.24 was never published and its changes shipped in 0.1.25.
0.1.25 added local games (added by hand or imported from Steam's non-Steam
shortcuts, launched without the Xbox client) and experimental neural rendering
through DLSSNR-AMD on Radeon RX 9000 cards; see its
[release notes](RELEASE-0.1.25.md).

The 0.1.24 changes, which shipped in 0.1.25: Hogwarts Legacy, Batman:
Arkham Knight, Control, Crash Bandicoot N. Sane Trilogy and Dead by Daylight
play, each checked by a person; Death Stranding Director's Cut plays its
opening offline, checked headless. The runtime waits, with a time limit, for
the completion callbacks Hogwarts Legacy reads straight after a blocking
XAsync wait; opens saves for a null configuration id; returns the Store's
Collections ID key, which the client service now issues; reports every package
chunk as ready, which Death Stranding needs before it loads anything; and
WinHTTP accepts Dead by Daylight's repeated first web socket receive. The
window was reworked for speed and around the art: cached off-thread artwork,
fewer redraws, a Home carousel and shelves, an Installed sidebar with a compact
mode, stacked notifications and blur behind dialogs. A title runs once per
prefix: Play on a running title asks first, and `ferestre run` exits 4 for a
second copy. The launch settings editor has Reset to defaults. See
[release qualification](RELEASE-0.1.26.md).

Release 0.1.23 pairs with runtime 11.0.20261122.1. Gears 5 (Xbox PC) plays,
campaign and multiplayer, with Easy Anti-Cheat. Two gaps stood in the way. The
runtime lacked the legacy GDK XPackage interface Gears 5 asks for at startup,
and the Xbox PC package ships only EAC's Windows library: unlike the Steam
build, it has no `easyanticheat_x64.so` for Proton's EAC bridge, and Epic
serves no Wine module for the game. Ferestre now downloads that generic legacy
EAC client library, keeps it only if its SHA-256 matches the pinned value, and
shows it in the game's EAC folder through a read-only overlay in the launch's
private namespace; the installed package is not changed. It also fetches
Valve's EAC and BattlEye runtimes the way Lutris and Heroic do, for titles that
ship that anti-cheat. Gears of War: E-Day reaches its Xbox PC services over
WinHTTP HTTP/2. The install dialog chooses among mounted drives, downloads use
up to eight verified ranges, and pressing Play on a title the runtime cannot
start explains why and offers another runtime. See
[release qualification](RELEASE-0.1.23.md).

Release 0.1.13 pairs with runtime 11.0.20261018.2, the first signed runtime.
It adds separate Store and Player accounts (#9), controllers in GDK titles --
PlayStation pads through SDL, Steam Input layouts from Steam shortcuts,
GameInput gamepads (#10) -- an offer to install WebKitGTK when the client's
sign-in cannot start (#8), online status for games started through Ferestre,
signed releases, package headers checked against Microsoft's signature, Add
All to Steam, and the fixes from a review of the whole codebase. See
[release qualification](RELEASE-0.1.13.md).

Release 0.1.8 keeps runtime 11.0.20261010.2. A recipe that names no install
directory now uses the one the launcher recorded at install time, so titles
downloaded under their product id no longer need a personal recipe copy, which
had hidden later changes to the shipped recipe. Goat Simulator 3 is
player-confirmed playable online. See [release qualification](RELEASE-0.1.8.md).

0.1.7 keeps runtime 11.0.20261010.2 and sets
`HKLM\Microsoft\GamingServices\ServiceRetryTimeout` to 0 in each prefix. PlayFab
Party otherwise waits up to a minute for Gaming Services, which Wine lacks, every
time it looks for `gameplatformservices.dll`; that was Goat Simulator 3's online
stall and its Quit Game hang. Online mode now loads, plays and saves, and Quit
Game exits. See [0.1.7 qualification](RELEASE-0.1.7.md).

0.1.6 and runtime 11.0.20261010.2 added Retro Classics (player-confirmed)
through the vkd3d-proton allocator-lifetime patch and the IXGameSaveImpl4 save
interface, which also makes Goat Simulator 3 keep its saves. Titles without a
recipe that ship Retro's Ultralight/WebCore engine get the backend setting
automatically. See [0.1.6 qualification](RELEASE-0.1.6.md).

0.1.5 and runtime 11.0.20261010.1 added Halo campaign support; Halo gameplay and
saving have live confirmation, and Dungeons saving was confirmed after its
tutorial. See [0.1.5 qualification](RELEASE-0.1.5.md).

## Where the work already is

Three layers are implemented.

| Layer | Does | State |
|---|---|---|
| Client | Microsoft sign-in, licences and content keys, MSIXVC download and decrypt | Exists upstream (Xodus), plus local fixes |
| Runtime | Patched Proton/Wine + `xgameruntime.dll`, the GDK implementation | Exists here. ~1.4 GB installed |
| Launcher | Library, install, update, configure, launch | CLI and GTK4 GUI shipped |

One constraint shapes everything: a title's executable is encrypted on disk and
only exists decrypted inside a memfd passed to Wine. Nothing can start a title
except the client's `run` path, so the launcher has to drive the client rather
than treat it as an optional extra.

## Phase 0 — foundations

- [x] Repository with no personal data, licences, and a clear statement that
      users must own their games
- [x] Replace prose recipes with a **declarative per-title manifest** (product
      id, executable path, prefix layout, environment, DLL overrides, required
      GDK features, known issues). The launch surface turns out to be small —
      `scripts/launch-gdk.sh` is 75 lines and most of it is undoing environment
      that Steam injects — so this is a modest schema, not a framework.
      `titles/*.toml`, `titles/SCHEMA.md`, validated in CI.
- [x] **A runtime publishes what it provides, and proves it.** Every capability
      in `titles/capabilities.toml` carries `verify` markers — a file inside the
      installed runtime and a string that is only there once the patch is — and
      `scripts/write-capabilities.sh` checks them against the real tree and
      writes `files/share/ferestre/capabilities.json`. `install-xodus-proton.sh`
      runs it. The manifest is therefore measured, not asserted, and
      `validate.py` refuses a capability with no way to check it. Before this,
      probing found 4 of 12 and every title carried "may not start" wording it
      did not deserve.
- [x] CI, sized to what each check costs. Per push: the Rust workspace, `cargo
      fmt`, `clippy`, the AT-SPI end-to-end GUI test, recipe validation, and
      **`scripts/check-sources.sh --remote`** — all five public fork commits,
      nested repository URLs and gitlinks verified against `sources.lock.json`,
      followed by offline client tests.

      The synthetic C suites (`tests/run-*.sh`) are deliberately **not** per
      push and the roadmap should stop implying they could be: they need the
      built Wine tree, which is 26 GB and about an hour. What they test is the
      DLL's behaviour, which only changes when the runtime is rebuilt, so they
      belong to the runtime's release train rather than to every launcher
      commit.

      The patch check is the cheap substitute and it has earned its place three
      times already: two client patches exported from a dirty tree carried their
      predecessor's changes and could not apply in order, and the Ferestre
      rename leaked `FERESTRE_HC_TRACE` into a patch describing the
      *xgameruntime* project's own source, where the variable is `XGDK_HC_TRACE`
      and is not ours to rename. Nothing else would have caught that.

## Phase 1 — ship the runtime

The runtime is the big artefact and it changes far less often than a launcher
would, so the two version independently and the launcher fetches runtimes. This
is the Proton-GE / ProtonUp-Qt model, which people on this platform already
understand.

- [x] **Slim the build, strip it, and package it.** All three were measured
      long ago and none was implemented; `scripts/package-runtime.sh` now does
      them, from an installed runtime, without touching it — everything happens
      in a staging copy.

      Measured on this machine: **1416 MB installed → 968 MB, 187 MB
      compressed.** Dropping `wine-gecko` (208 MB) and `wine-mono` (226 MB) is
      most of it; a native GDK title needs neither, and `--full` keeps them for
      one that turns out to. Stripping the 82 ELF shared objects is the rest.
      Only the ELF objects: Wine resolves a builtin DLL through data a strip can
      remove, so the PE builtins are left alone deliberately.

      Verified rather than assumed: the slimmed tarball was extracted, pointed
      at with `XODUS_PROTON_DIR`, and Minecraft launched and rendered on it.

      One trap, because it cost a silent two-thirds of the saving: **the runtime
      ships its libraries read-only** (`-r-xr-xr-x`), and `strip` works by
      writing a copy alongside, so it failed with "Permission denied" on 73 of
      82 files and reported nothing. It took noticing "stripped 9" against a
      known 82 to catch it.

      The script also asserts the release contract in `packaging/aur/README.md`
      rather than trusting it — one top-level directory, a
      `compatibilitytool.vdf` naming the tool `ferestre`, the `close_fds=False`
      patch, a real `xgameruntime.dll`, and the capability manifest — because
      each of those has been shipped broken by hand before, and each looks like
      the title crashing rather than like a packaging mistake.

## A constraint that rules out the obvious approach

Modern Linux launchers (Heroic, Lutris) run Proton through
[umu-launcher](https://github.com/Open-Wine-Components/umu-launcher), which
executes inside a Steam Runtime container via pressure-vessel. **That cannot
work here**, and it was tested rather than assumed: the entry point was invoked
directly, bypassing umu's downloader so the result is about pressure-vessel
itself, and **inherited file descriptors do not survive the container layer**.

A GDK title's executable only exists decrypted inside a memfd passed to Wine as
an inherited fd. Lose the fd, lose the executable — for every title, not as an
edge case. So the launcher must invoke the runtime directly, and the runtime
tarball must carry what it needs (a full ffmpeg included) rather than relying on
a container to supply it.

## Phase 2 — the launcher

Shape: a **CLI core with a GUI over it**, the split legendary/Heroic uses. The
CLI subsumes the thirteen shell scripts in `scripts/` into one binary with
subcommands, which is also the only way CI can test a launch path at all.

The largest genuinely missing piece is **enumerating what an account owns** —
minting a token for the collections relying party and joining entitlements
against product ids. Everything else exists in some form.

Smallest useful version, in order:

1. Sign in and list what the account owns
2. Download with resume, and detect updates
3. Install into a predictable layout, one Wine prefix per title
4. Launch using the title's manifest
5. Save management, then uninstall

Three decisions worth stating up front:

- **Shell out to the client, do not link it.** Xodus is GPL-3.0. Linking its
  crates makes the launcher GPL-3.0 too; running `xodus-cli` as a child process
  is aggregation and leaves the licence free. That is also the practical shape:
  the decrypt-and-launch path lives in the *binary* crate, not a library, so
  linking would mean lifting code out of a fork that cannot be upstreamed and
  rebasing it forever.

- **Steam integration is a toggle, not a policy.** By default the launcher runs
  an isolated runtime and strips Steam's injected environment, because the
  overlay, Fossilize capture and `STEAM_COMPAT_*` collide with a Proton instance
  we start ourselves. The default keeps the shortcut's game identity
  (`SteamAppId`, `SteamGameId`, `SteamClientLaunch`), so its Steam Input
  controller layout applies without opting in. The overlay and Remote Play
  ride on what is stripped -- `LD_PRELOAD` and Steam's Vulkan layers -- so
  keeping that environment (`run --steam`) must be an option per title rather
  than something the launcher decides.
- **The client is carried, not assumed.** Because launching requires the
  decrypt path, "install Xodus separately" is not a real option for an end user.

### Per-title configuration as data

Adding a title today means editing five places, which is what caps this at three
titles. Replace it with one `titles/<store-product-id>.toml` per title — the
product id is the identifier a user actually has, since it is in the Store URL.

Do **not** pin a Proton version per title. Ship a generated capability list with
the runtime (`loader.memfd-main-image`, `appmodel.package-identity`, and so on)
and have a title declare the capabilities it needs. That way a title keeps
working across runtime updates instead of being frozen to one build.

Turn the twelve symptom/cause/fix rows in `docs/RECIPES.md` into a
fingerprint file the runner consults automatically on a failed launch, so a new
title diagnoses itself rather than needing someone who remembers.

### The window

The GTK4 window exists and launches titles. Most of what this section once listed
as missing is now built; what remains is at the bottom, and the hardest of it is
honestly marked as unproven rather than planned.

- [x] **Real names and cover art for owned titles.** Collections returns product
      ids and nothing else — no name, no image — so a library of 100+ titles
      currently reads as a list of twelve-character codes. The names and art
      come from DisplayCatalog (`displaycatalog.mp.microsoft.com/v7.0/products`),
      which is anonymous: no token, no account, so it can be called for a title
      nobody owns and cached on disk without touching auth. Batch the ids, cache
      per product, and never block the window on it.

- [x] **Pagination for the owned list.** A hundred rows in one `AdwPreferencesGroup`
      is neither usable nor fast. Pages plus a search box; search matters more
      than the pager once names exist.

- [x] **A login flow, and the signed-in account on screen.** Today signing in is
      a side effect of asking for the library. It should be explicit: a
      Sign in / Sign out control, the gamertag and gamerpic in the header, and a
      window that says plainly when nobody is signed in. The client has `login`
      and `logout`; the gamertag and picture come from
      `profile.xboxlive.com/users/me/profile/settings`, which needs an XSTS
      token for `http://xboxlive.com` rather than the licensing relying party
      the library uses.

- [x] **Updates.** Working end to end. The key is the catalog's `ContentId`,
      and the installed build is read from the package header the client leaves
      at `<install>/.xodus-streaming.msixvc` -- its VDUID *is* the ContentId, so
      a title installed before this launcher existed is adopted exactly, from a
      4 KiB read, with nothing assumed and nothing to ask.

      The launcher asks authenticated `GetBasePackage` for the offered version.
      Its Update action uses the same resumable streaming path as install: it
      compares package segment hashes, retains matching data and downloads only
      changed segments. The Wine prefix, WGS saves and settings are outside the
      package tree and are untouched; after a successful delivery the new
      package version is recorded.

      Two things had to be right or it would have been worse than useless.
      **The catalog set is filtered to `Windows.Desktop`**: most titles ship an
      Xbox package beside the desktop one with its own content id, and comparing
      against the union reports a permanent update that no download clears --
      measured, that was wrong on two of the three titles installed here. And
      **"cannot tell" is worded differently from "up to date"**, because the row
      and the button are identical in both, so silence would read as
      reassurance.

- [x] **A recipe editor.** The catalog will list a hundred titles with three
      recipes between them, so the common case is a title nobody has described.
      Someone should be able to fill in an executable path and a couple of
      environment variables in the window, try it, and hand the result back as
      an issue — not learn a TOML schema first. Edits go to
      `$XDG_CONFIG_HOME/ferestre/titles/` and win over the packaged recipe, so an
      upgrade never reverts them and "what did I change" stays answerable.
      An edit replaces the whole packaged recipe, its status included, so the
      install directory is not kept there: a recipe that names none uses the
      directory the launcher recorded at install time.

- [x] **Add to Steam.** A non-Steam shortcut for the overlay, controller
      configuration and Remote Play. Writing `shortcuts.vdf` means rewriting a
      file full of shortcuts that have nothing to do with this launcher, so it
      round-trips the whole document and keeps every field it did not write.
      Steam rewrites that file from memory on exit, so the launcher has to
      refuse while Steam is running rather than write an edit that vanishes.
      **Add All to Steam** in the Installed list does every installed title
      in one pass, reading and writing each shortcuts file once; two titles
      sharing a name get a shortcut each.

- [x] **A sidebar, and a layout that survives a hundred titles.** One flat
      preferences page was right for three recipes and is wrong for a library.
      Library / Installed / Updates / Runtime as sidebar sections. Since then
      the window is laid out around the art: Home is a carousel, quick links,
      Jump back in and shelves; the sidebar lists every installed title with
      its state, or folds into a rail of icons (Compact sidebar); results stack
      in a corner instead of queueing one at a time; and the window blurs
      behind dialogs where the renderer can afford it.

- [x] **One copy of a title at a time.** A second copy started into a prefix
      that already runs the title exits at once with a code nobody can read.
      Play now offers to leave the running copy, close it, or close it and
      start again, and `ferestre run` refuses with exit code 4, holding
      `<prefix>/.ferestre-run.lock` from before it changes the prefix until the
      title ends, so a Steam shortcut and the window a moment apart cannot
      both get through. Steam shows neither stderr nor the exit code, so the
      refusal also goes to the launch log and a desktop notification.

- [x] **A library you can find seven titles in.** Measured on the development
      account: of 102 owned games and apps, **7** ship as MSIXVC and the other
      95 are UWP — 31 AppxBundle, 25 MsixBundle, 20 Appx, 13 with no PC package
      at all, and the rest Msix or encrypted variants. Listing all of them in
      one alphabetical run is a list where the working seven cannot be found, so
      the ones this runtime cannot open are held back behind a switch that says
      how many there are and why. Held back, not hidden: the switch shows them,
      each naming its own container, and a title the catalog says nothing about
      is never held back — "we could not ask" is not "no".

      Two things that went with it, both reported from real use: a paged list
      drew product ids because nothing fetched the names of the rows the pager
      had put on screen, and install started a download the moment it was
      clicked. Installing now asks first, with the size, the free space, and an
      editable destination.

- [x] **What a subscription makes installable.** A library that lists only what
      was bought outright misses most of what can actually be installed.
      `catalog.gamepass.com` answers anonymously, so the PC Game Pass catalogue
      -- 524 titles in this market -- is its own section, with the sizes and the
      same "this runtime cannot open that container" filter the library uses.

      What it deliberately does not do is claim entitlement. Tier names have
      been renamed and re-sliced, catalogues differ by market, and entitlement
      lists carry revoked subscriptions beside live ones. The section states
      what the catalogue includes and which subscriptions the account holds; the
      licence request at install time decides, and already says why when it
      refuses.

- [x] **A download size for every title.** Thirteen of 101 owned products had
      none, for three unrelated reasons: Windows 8 store apps (a PC platform the
      parser did not count), console-only titles (no PC download exists, which
      is an answer rather than a gap), and bundles (no packages of their own,
      only children). All three now resolve, and the count of products with no
      size and no reason is zero.

- [x] **Progress and a time remaining.** The client draws a terminal bar that
      hides itself when stderr is not a terminal, so a window had nothing to
      read. Patch 0006 adds machine-readable progress behind
      `XODUS_PROGRESS=json`; rate and estimate are smoothed over twenty seconds
      here, because an unsmoothed one flips between four seconds and nine
      minutes several times a second. A stalled download says so instead of
      estimating.

- [x] **Removing a title.** There was no uninstall at all: a title that failed
      to install left a record claiming it was there, a directory with a partial
      container in it, and no way to say otherwise. `ferestre uninstall
      <product-id>` removes the files and the record, and the window offers it
      on any installed row. Reinstalling is then the ordinary Install button.

      The path is checked rather than trusted before anything is deleted -- a
      record is a JSON file anybody can edit, and `remove_dir_all` on a bad path
      is the one thing here that cannot be undone.

- [x] **Separate Store and Player accounts.** The account that owns a game or
      Game Pass is chosen separately from the Xbox account that plays it, each
      Player gets its own save prefix, and a running game keeps its pair.
      Needs the 11.0.20261018.1 runtime; older runtimes refuse a split pair.

- [x] **Controllers.** PlayStation pads reach XInput through SDL rather than
      raw HID, Steam Input layouts apply from Steam shortcuts, GameInput v2
      reports XInput pads, and Steam sees a game exit because the Xbox service
      no longer holds the AppImage open.

- [x] **Sign-in without WebKitGTK.** The window notices that the client cannot
      load WebKitGTK and installs it through PackageKit, or shows the command.

- [x] **Online status.** While a game started through Ferestre runs, friends
      see the Player playing it, reported with the game's own identity. On by
      default, switched per Player in the account menu; the dot by the name
      says Online or Offline as Xbox reports it. Nothing is reported while no
      game runs. See [PRESENCE.md](PRESENCE.md).

- [x] **Signed releases and checked downloads.** Releases are signed with
      minisign in a publish job that alone sees the key, and the launcher
      installs only runtimes signed with it. Game package headers are checked
      against Microsoft's signature with a key the client fetches from
      Microsoft on first use and pins by fingerprint; nothing ships the key.
      See [RELEASING.md](RELEASING.md) and
      [PACKAGE-SIGNATURES.md](PACKAGE-SIGNATURES.md).

- [x] **Neural rendering (experimental).** DLSSNR-AMD, built from a pinned
      upstream commit, installed per game into the executable's folder with
      the model taken from the person's own `nvngx_dlssnr.dll`; backed up and
      reversible, gated on anti-cheat and re-checked before every launch. See
      [NEURAL-RENDERING.md](NEURAL-RENDERING.md).

- [ ] **Fetch `nvngx_dlssnr.dll` from an installed Xbox package** through
      `xodus-cli streaming --only <path>` (needs the `icex/xodus` fork
      change). Today discovery only reads the files an install already
      decrypted, so a DLL kept encrypted on disk is skipped.

- [ ] **Appx and Msix packages.** This runtime opens MSIXVC, the container Xbox
      GDK titles ship in. The rest of a Store library is `Appx`, `AppxBundle`,
      `Msix`, `MsixBundle` and their `E`-prefixed encrypted variants, and the
      window holds all of them back behind a switch that says why.

      **What it is actually worth, measured.** This used to say "95 of 102 owned
      titles", which is true and misleading: on the development account the
      non-MSIXVC set is 106 of 114 distinct products, and almost all of it is
      *utilities* -- Windows Terminal, Python, iTunes, Netflix, the Ubuntu WSL
      images, Lenovo and MSI tooling. The games in it are few and worth naming,
      because they are the whole return on this item:

      | Game | Format |
      |---|---|
      | Forza Horizon 4 (and its demo, and the Forza Motorsport 7 demo) | `EAppxBundle` / `EAppx` |
      | Asphalt 8, Microsoft Solitaire Collection, Microsoft Sudoku | `MsixBundle` |
      | Hill Climb Racing, Perfect Piano | `AppxBundle` |
      | Candy Crush Saga, Minecraft (the old UWP one), Forza Motorsport 6: Apex | `Appx` |

      So the prize is Forza Horizon 4 plus a handful of casual titles -- not a
      95% expansion of the library. Forza Horizon 5 now plays using the separate
      MSIXVC launch path; that does not establish UWP compatibility for these
      Appx titles.

      **Downloading them is a different service, not a different file
      extension.** Measured: `packagespc.xboxlive.com/GetBasePackage/<contentId>`
      answers `{"PackageFound": false, "PackageFiles": []}` for Forza Horizon 4.
      That service only ever serves XVD containers. Appx and Msix come from
      Windows Update's delivery service, addressed by the `WuCategoryId` the
      display catalog carries per SKU (`DisplaySkuAvailabilities[].Sku.
      Properties.FulfillmentData.WuCategoryId`) -- so the work is the FE3 SOAP
      flow (`GetCookie`, `SyncUpdates`, `GetExtendedUpdateInfo2`), not another
      arm on the existing download path.

      **And that service is behind a private PKI.** `fe3.delivery.mp.microsoft.com`
      presents `*.delivery.mp.microsoft.com`, issued by `Microsoft Update Secure
      Server CA 2.1`, issued in turn by `Microsoft Root Certificate Authority
      2011` -- which is not in any public CA bundle, so the TLS handshake fails
      before a single request is sent. `openssl verify -partial_chain -trusted`
      against the intermediate says `OK`, so the chain is sound and the only
      missing piece is trusting that root deliberately for that host. Worth
      knowing up front: it presents as a certificate error, which reads like a
      broken machine rather than like a design decision.

      **One thing blocks it even earlier.** `get_content_id` in the client
      accepts only a package whose `PlatformDependencies` name `Windows.Desktop`.
      A UWP product declares `Windows.Universal`, so it never reaches the
      delivery step at all -- it falls through to an interactive picker, which
      in a launcher's non-interactive context fails as "Selection failed". The
      launcher's own catalog code already knows the wider set
      (`catalog::PC_PLATFORMS`); the two disagree.

      **Running them is a second, separable half**, and it splits in a way the
      format does not show. A package whose manifest says
      `EntryPoint="Windows.FullTrustApplication"` is an ordinary Win32
      executable in Store packaging -- the desktop bridge -- and this runtime
      already provides most of what it needs, package identity included. A true
      UWP app expects the app model: an activation host, WinRT brokers, the app
      container. The first group is close; the second is a project.

      So, in order: widen the platform check, trust the update root, implement
      FE3 far enough to fetch one unencrypted `AppxBundle`, unpack it (it is an
      OPC zip), and classify it from its manifest. That answers "which of these
      are Win32 in disguise" with evidence instead of estimates, and it is the
      point at which the size of the remaining work is knowable.

- [x] **Differential updates — answered.** The roadmap said not to promise this
      until two builds of one large title had settled it. That experiment turned
      out to be unnecessary: Microsoft publishes the patch plans themselves, and
      26 real ones across three titles were fetched and parsed. Verdict:
      **possible, and worth doing — but as "check whether a patch plan exists
      for your exact build and say the byte count before starting", never as
      "updates download only what changed".**

      The three questions, answered against the containers on this machine:

      - **Hashes: yes**, and better than needed. A four-level Merkle tree of
        24-byte entries, one per 4096-byte page, at file offset `0x4000`, and
        **entirely inside the retained prefix** — 14 / 265 / 897 MiB for the
        three titles. The decisive measurement: *the prefix's tree indexes the
        whole package*, not just the prefix. Pages of `ForzaHorizon5.exe` at
        container pages 1,290,859–1,332,814 verify against a prefix that ends at
        page 260,341.
      - **Ranges: yes.** Every install already depends on them — the client
        sends a bounded `Range` and gates on `206` with no fallback.
      - **Alignment: no, and it does not matter.** The layout is stream-ordered,
        so one file growing shifts everything after it: in a real plan, 37.0M of
        38.1M reusable blocks sit at shift +45 and another has *zero* at shift 0.
        A fixed-offset comparison would report ~100% changed. What rescues it is
        that identity here is per-(file, page-in-file): the XTS data unit is
        **per-file, not positional** (49/49 and 41/41 file boundaries show no
        continuity), which is why Microsoft can copy 97.6% of a 149 GiB volume
        to new offsets.

      **Measured savings**, as this launcher's real payload:
      Minecraft 2.32 GiB — 318 MB (12.8%) from the previous build;
      Expedition 33 44 GiB — 1.65 GB (3.5%) for 1.5.5.0 → 1.5.6.0;
      Forza Horizon 5 149 GiB — 2.76 GB (1.7%) from 3.688.44.

      **And the finding that stops this being a promise:** coverage is a
      publishing policy, not a property of the content. Microsoft ships a
      template full-download fallback, and for 10 of FH5's 12 published source
      versions — *including the build immediately before the current one* —
      that is all there is. So the same title is a 2.8 GB update from one build
      and a 160 GB one from the next. The feature must therefore announce the
      exact number before transferring anything, and say "full download" when
      that is what it is.

      Two further findings worth more than the feature:

      - **Do not implement this per-file.** On the real Expedition 33 plan,
        page-granular costs 1.65 GB and per-file costs 45.78 GB — 28× worse, and
        96.8% of a full download, because the largest single file is 12 GB.
        Per-file is what `xodus-cli` does today.
      - **The update key is the version, not the content id** — see below. That
        was a defect in the shipped code, not a future concern.

      The full specification — every offset, the plan format, the algorithm and
      its verification step — is in the workflow transcript rather than here;
      what belongs in a roadmap is the decision, which is: implement it, gated
      behind an honest byte count, after update detection works at all.

## Phase 3 — packaging

- AUR first: the development platform is Arch-based and it is the cheapest way
  to get real users.
- AppImage or Flatpak for everyone else. Whether a public Flatpak remote is
  appropriate is a posture decision, not a technical one — see below.
- The runtime is downloaded, never bundled into the launcher package.

Three independently versioned release trains: the launcher (small, frequent),
the runtime (300 MB compressed, when Wine or the GDK DLL changes), and title
recipes (continuously, community-contributed).

**CI is affordable.** Measured against the upstream Proton fork's own workflow:
**CI cost, now measured rather than quoted.** The figure here used to be "~35
minutes warm, ~1h12m cold", taken from the upstream Proton fork's own workflow.
Building this runtime on a free four-core runner takes **2h09m** and produces a
**300 MB** tarball. Every run is cold: `--enable-ccache` is passed but nothing
carries the cache between runs. That is affordable for a train that only moves
when Wine or the GDK runtime does, and it is not affordable per push -- which is
why `scripts/check-sources.sh` and `scripts/check-werror.sh` exist. A
self-hosted runner is a nice-to-have for a GPU smoke test, not a requirement to
build at all.

- [x] **The launcher's release pipeline.** `.github/workflows/release.yml`.
      Proven: a dispatch run built a 3.2 MB AppImage that FUSE-mounts and runs
      on the runner, plus the tarball and checksums.
      A `v*` tag runs the test suite against the exact tree being shipped, then
      publishes three things: an AppImage, a tarball laid out the way an
      installed copy is (`usr/bin` beside `usr/lib/ferestre`, so it exercises
      the same path-resolution code a packaged install does rather than a
      second one only the tarball uses), and `SHA256SUMS`. A
      `workflow_dispatch` run builds all of it and publishes none of it, which
      is how to find out whether a release would build before committing to a
      tag.

- [x] **The runtime's release pipeline.** `.github/workflows/runtime.yml`.
      Proven: run 34083526031 built it end to end in 2h09m and packaged a
      300 MB tarball with 18/18 capabilities verified against the built tree.
      A `runtime-*` tag clones `xodus-gaming/Proton` **by commit, recursively**
      -- the submodule pins carry the exact Wine and xgameruntime commits the
      patch series targets -- applies the series, builds, re-applies the Proton
      script patch, and writes the capability manifest *from the built tree*
      before packaging. Two things a naive version would get wrong: a stock
      runner has ~25 GB free and a Proton tree is ~26 GB, so it clears the
      preinstalled toolchains first (presenting otherwise as a link error, not
      a disk error); and the tarball's inner directory name is what
      `ferestre-runtime-bin`'s PKGBUILD looks for.

      The three sources are pinned by commit rather than branch. A runtime
      nobody can reproduce is a binary blob with a changelog.

## Phase 4 — showing it works

The claim invites scepticism, so the evidence should be hard to wave away:

- A compatibility matrix that says exactly where each title stops.
- A demo produced by `tools/auto-join.py`, which launches the game, drives the
  menus and screenshots the result without anyone touching the keyboard.
  `tools/drive-aoe.py` is the same idea for Age of Empires, and exists because
  that title's failure was on the way *into* a match: the main menu drew
  correctly for weeks while starting a game faulted, so a launch-and-look check
  would have called it playable and been wrong.
- The write-ups in `notes/`. The best of them: a stubbed callback made
  libHttpClient believe the machine had no network, so it refused every
  WebSocket connect — while plain HTTP kept working, which hid it — and its
  failure path then used a destroyed object, which surfaced as the game
  freezing.

## Open decisions

These are judgement calls, not engineering ones:

1. **How public, and hosted where.** A private repo, a public repo, and a
   Flatpak remote are three quite different levels of visibility for a tool that
   signs in to Microsoft accounts and decrypts packages with the user's own
   licence. The technical work is the same; the exposure is not.
2. **Name.** Something that does not imply endorsement by Microsoft, Mojang,
   Valve or Xodus.
3. **How the client is carried** — vendored, submodule, or a maintained fork —
   given upstream will not take these changes. Since 2026-09-14 it is a
   submodule (`third_party/xodus-cli`). Both it and Proton
   (`third_party/xodus-proton`) now use maintained `icex` forks, with immutable
   commits and nested source pins in [sources.lock.json](../sources.lock.json).
   Builds verify the pins and do not apply patch files. See [SOURCES.md](SOURCES.md).

## Known gaps, stated plainly

- **Gears 5's EAC library comes from one download location.** The Xbox PC
  package lacks `easyanticheat_x64.so`, and no publisher offers it at a public
  address without a store login, so the launcher fetches a copy from a single
  link and checks it against a pinned SHA-256. If the link goes away, Gears 5
  stops at Easy Anti-Cheat again until the location is updated;
  `FERESTRE_EAC_LINUX_LIBRARY` can name a local copy meanwhile. The lasting fix
  is the publisher shipping the library in the Xbox PC package, as it did for
  Steam in 2023.

- **Gears of War: E-Day can still crash on a loading screen.** It happened
  once more entering Bootcamp with 0.1.23 and did not recur on the next
  attempt. The faulting thread was in a native library loaded from memory, and
  Wine's fault handler then faulted too, so the game closed without a message.
  The library has not been identified.

- **Age of Empires Definitive Edition — resolved.** It now boots, opens a
  custom game and plays. Two gaps, both the same shape: the title asks for
  something, is handed a stand-in, and does not check what it got back.

  `Windows.Foundation.Diagnostics.LoggingOptions` was the missing third class.
  The title activates LoggingChannelOptions, then LoggingChannel, then
  LoggingOptions; the third failed, and it dereferenced the pointer it had not
  received -- the `mov rbx,[rcx+0x38]` fault with `rcx = -1` that this section
  used to describe as an open question. It was not a teardown path and not an
  ABI defect; it was a class nobody had implemented.

  Then libHttpClient's error path completed a third async block it had never
  initialised -- observed arriving as NULL, as `0xfffffffffffffffe`, and as
  `0x0000090b32e048a4`, that last one with result `0x80190190`, which is HTTP
  400 as an HRESULT. Completing a block means writing into it, so the runtime
  faulted on the first store. `XAsyncComplete` now refuses a block
  `XAsyncBegin` never started, and says so in the log.

  Worth recording what did *not* find this: a 67-agent adversarial audit
  confirmed twelve ABI defects and flagged eight as possible causes. Three were
  fixed and none was it. What found it was one line of the title's own log --
  `Failed to find library for L"Windows.Foundation.Diagnostics.LoggingOptions"`
  -- two lines above the fault.

- **An install can fail while the client exits zero.** A title the account is
  not licensed for prints `not entitled to this content` and returns success,
  leaving a directory holding a partial container. The launcher used to believe
  the exit code and record an install that never happened. It now checks the
  destination before recording, and a record for a directory that holds no
  install is treated as stale -- but the underlying behaviour is the client's,
  and this is a check around it rather than a fix.

- **Page-granular XSP plans remain an optimisation.** Delivery already compares
  encrypted file segments and keeps unchanged data. Microsoft also publishes
  `.xsp` plans that can reuse individual 4 KiB pages; applying those plans can
  reduce transfer sizes where the publisher provides a non-fallback plan. The
  parser exists, but the streaming path deliberately keeps its proven
  segment-level recovery and verification until a page-plan writer provides the
  same interruption safety.
