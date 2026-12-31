<img src="packaging/icons/hicolor/scalable/apps/io.github.icex.ferestre.svg" width="64" align="left" alt="">

# Ferestre

Play compatible **Xbox PC and Microsoft Store games on Linux** using your Microsoft account, purchases and Game Pass subscription.

<br clear="left">

**[Download the AppImage](https://github.com/icex/ferestre/releases/latest)** · [Compatible games](docs/COMPATIBILITY.md#the-matrix) · [Quick start](#quick-start) · [Report a problem](https://github.com/icex/ferestre/issues)

![Ferestre's Home: a featured-game carousel, quick links and a Jump back in shelf, with recent games and their status in the sidebar](docs/screenshots/home.png)

![The in-game bar open over a game: a row of buttons at the top, and widgets for the last played games, the game's volume, the frame rate, the session, friends and achievements](docs/screenshots/in-game-bar.png)

*The in-game bar (experimental) opens over a game with the Xbox or PS button.*

<table>
  <tr>
    <td width="50%"><img src="docs/screenshots/friends.png" alt="The Friends page: a party invite, friend requests, and who is online and what they play"><br><strong>See who is online and what they play</strong></td>
    <td width="50%"><img src="docs/screenshots/chat.png" alt="A chat with a friend, with a field for a message and Send"><br><strong>Chat with your Xbox friends</strong></td>
  </tr>
  <tr>
    <td width="50%"><img src="docs/screenshots/in-game-chat.png" alt="The same chat in the in-game bar, over a game"><br><strong>Answer without leaving the game</strong></td>
    <td width="50%"><img src="docs/screenshots/pinned-widgets.png" alt="A game with the frame rate and the friends pinned over it, and a notice of an unlocked achievement"><br><strong>Pin what you want to see while you play</strong></td>
  </tr>
  <tr>
    <td width="50%"><img src="docs/screenshots/library-handheld.png" alt="My games in the fullscreen handheld layout, with a top bar of tabs, compatibility labels, an Update badge and Xbox controller hints"><br><strong>Play from the couch with a controller</strong></td>
    <td width="50%"><img src="docs/screenshots/running-game.png" alt="A running game's card with Return to game and Stop"><br><strong>Switch between running games</strong></td>
  </tr>
  <tr>
    <td width="50%"><img src="docs/screenshots/install-game.png" alt="The install dialog with the download size, library folder and free space"><br><strong>Choose where each game installs</strong></td>
    <td width="50%"><img src="docs/screenshots/notifications.png" alt="My Library with three games starting and notifications stacked in the corner of the window"><br><strong>See every result at once</strong></td>
  </tr>
  <tr>
    <td width="50%"><img src="docs/screenshots/library.png" alt="My Library with a compatibility label on every game: Playable, Playable with issues or Untested"><br><strong>See how well each game runs</strong></td>
    <td width="50%"><img src="docs/screenshots/game-details.png" alt="A game's details with its compatibility label and its known issues as a warning"><br><strong>Know the issues before you install</strong></td>
  </tr>
</table>

<details>
<summary>More screenshots: a friend's profile, player search, chats in the bar, launch settings, Stop confirmation, compact sidebar, a game already running, ultrawide</summary>

![A friend's profile with their gamerscore, what can be done, and the games they played last](docs/screenshots/friend-card.png)

![Players found on Xbox by a search on the Friends page](docs/screenshots/player-search.png)

![The list of Xbox chats in the in-game bar](docs/screenshots/in-game-chats.png)

![The launch settings editor and its tabs](docs/screenshots/launch-settings.png)

![In-app Stop confirmation with Cancel selected by the controller](docs/screenshots/stop-confirmation.png)

![Compact sidebar with Game Pass and My Library counts and square recent-game artwork](docs/screenshots/compact-sidebar.png)

![A dialog offering to leave a game running, close it, or close it and start it again](docs/screenshots/already-running.png)

![Home in a 3440x1000 ultrawide window](docs/screenshots/home-ultrawide.png)

</details>

*The games, people and artwork in these pictures are made up. `tools/readme-screenshots.py` regenerates them.*

## Quick start

### 1. Install the system packages

You need **x86_64 Linux** and a GPU with working Vulkan drivers. AMD and Intel use Mesa, which every distribution below installs by default; on NVIDIA, install the proprietary driver with its 32-bit libraries. Then install the packages for your distribution. Each command installs everything Ferestre needs at once:

| Package | Why |
|---|---|
| libadwaita 1.5+ (brings GTK 4.10+) | The Ferestre window |
| WebKitGTK 4.1 | The Microsoft sign-in window |
| 32-bit glibc and libstdc++ | Wine's 32-bit helpers |
| SDL2 (or sdl2-compat) | PlayStation controllers |
| FUSE 3 | Opening the AppImage |
| FFmpeg 4 libraries, or Steam | Intro videos and cutscenes |
| Python 3, curl, unzip | Game fixes such as Minecraft's sign-in, and Easy Anti-Cheat |

<details open>
<summary><strong>Arch Linux, CachyOS, EndeavourOS, Manjaro</strong></summary>

On Arch, first enable the `[multilib]` repository in `/etc/pacman.conf`; CachyOS, EndeavourOS and Manjaro enable it already.

```sh
sudo pacman -Syu --needed libadwaita webkit2gtk-4.1 lib32-glibc lib32-gcc-libs sdl2-compat fuse3 ffmpeg4.4 python curl unzip
```

You can also use the [AUR packages](packaging/aur/README.md) instead of the AppImage.
</details>

<details>
<summary><strong>Fedora 42+, Nobara</strong></summary>

```sh
sudo dnf install libadwaita webkit2gtk4.1 glibc.i686 libstdc++.i686 sdl2-compat fuse3 python3 curl unzip
```

For videos, either install Steam, or enable [RPM Fusion](https://rpmfusion.org/Configuration) and run `sudo dnf install compat-ffmpeg4`.
</details>

<details>
<summary><strong>Bazzite, Fedora Silverblue and Kinoite</strong></summary>

These are image-based systems: download and install Ferestre first (step 2), then run `ferestre doctor`, which lists only what is missing. Bazzite usually has everything already. Add any missing packages to the image and restart:

```sh
rpm-ostree install libadwaita webkit2gtk4.1 glibc.i686 libstdc++.i686 sdl2-compat
systemctl reboot
```

`rpm-ostree` refuses a package the image already has. If it names one, leave that package out and run the command again. Steam (preinstalled on Bazzite) provides the video libraries.
</details>

<details>
<summary><strong>Ubuntu 24.04+, Linux Mint 22+, Pop!_OS 24.04+, KDE neon, Debian 13+</strong></summary>

```sh
sudo dpkg --add-architecture i386
sudo apt update
sudo apt install libadwaita-1-0 libgtk-4-1 libwebkit2gtk-4.1-0 libc6:i386 libstdc++6:i386 libsdl2-2.0-0 fuse3 python3 curl unzip
```

For videos, install Steam: these releases do not package the FFmpeg 4 libraries.

Older releases (Ubuntu 22.04, Linux Mint 21, Debian 12) ship a libadwaita that is too old for the window. The [command line](#command-line) still works there.
</details>

<details>
<summary><strong>openSUSE Tumbleweed</strong></summary>

```sh
sudo zypper install libadwaita-1-0 libwebkit2gtk-4_1-0 glibc-32bit libstdc++6-32bit libSDL2-2_0-0 fuse3 python3 curl unzip
```

For videos, install Steam.
</details>

<details>
<summary><strong>SteamOS (Steam Deck)</strong></summary>

Not supported yet. SteamOS has no WebKitGTK for the sign-in window, and its read-only system loses any package installed into it at the next update. Bazzite is the supported option for the Steam Deck.
</details>

[Dependencies](docs/DEPENDENCIES.md) explains each package in detail and covers optional ones, such as Easy Anti-Cheat and neural rendering.

### 2. Download and install Ferestre

Download `ferestre-<version>-x86_64.AppImage` from the [latest release](https://github.com/icex/ferestre/releases/latest), then install it from a terminal in the folder where you saved it:

```sh
chmod +x ferestre-*-x86_64.AppImage
./ferestre-*-x86_64.AppImage --install
```

`--install` copies the AppImage to `~/.local/bin/ferestre.AppImage` and adds **Ferestre** to your app menu with its icon. It needs no `sudo`. Afterwards, open Ferestre from the app menu and delete the downloaded file. In-app updates replace the installed copy.

Check that the system has everything a game needs:

```sh
ferestre doctor
```

`--install` also creates the `ferestre` command. If your terminal does not find it, use `~/.local/bin/ferestre` or add `~/.local/bin` to your `PATH`. `doctor` names the exact package to install for anything missing. If the window does not open, `doctor` also says which of its libraries are missing.

<details>
<summary>Run without installing, remove, or no FUSE</summary>

- **Run without installing:** `./ferestre-*-x86_64.AppImage` opens the window straight from the download.
- **Remove:** `ferestre --uninstall` removes the installed AppImage, the menu entry and the icons. Games, accounts and settings stay.
- **No FUSE** (some containers and hardened systems): `./ferestre-*-x86_64.AppImage --appimage-extract-and-run` runs it without mounting.

For a build from source, see [CONTRIBUTING.md](CONTRIBUTING.md). `scripts/install-desktop.sh` adds the menu entry for a source build.
</details>

### 3. Set up the runtime and sign in

Let Ferestre download its **signed runtime** when prompted. The AppImage includes the launcher and Xbox client; the Proton/GDK runtime is a separate download.

Open the profile menu and choose **Sign in**. If the sign-in window needs WebKitGTK, Ferestre offers the appropriate package installation or a command for your distribution.

In **Accounts**, choose the Microsoft account supplying purchases/Game Pass (**Store**) and the Xbox account you want to play as (**Player**). They can be the same account. See the [account guide](docs/ACCOUNTS.md) for separate accounts and saves.

### 4. Install and play

1. Open **My Library** for your account's games and local installations, or **Game Pass** to browse the current PC catalogue.
2. Choose a game, select **Install**, choose a library folder and confirm.
3. Follow progress in **My Library → Install queue**, or with the **Downloads** button in the sidebar. Choose **Play** when installation finishes.

Check the label on the game's tile (**Playable**, **Playable with issues**, **Untested** or **Not playable**) before a large download; **Game details** says what was tested and lists known issues. The [compatibility list](docs/COMPATIBILITY.md#the-matrix) has every tested game. Ferestre supports compatible **GDK/MSIXVC** games; many other Store apps use UWP/Appx/Msix formats that are currently unsupported. Game Pass access depends on your subscription, region and the title still being included. Microsoft checks the licence when installing or launching.

## Quick guides

### Find your way around

**Home** opens with a carousel of what is running, what you played last, games with updates and Game Pass titles. Below it are quick links, **Jump back in** with your installed games, and shelves of Game Pass and your library; **See all** opens the full list. The search at the top looks through your library and Game Pass.

The sidebar lists recently played games and their status. Press the arrow above **Settings**, or turn on **Compact sidebar** in **Settings → Appearance** or the account menu, for a narrow rail with count badges and square game artwork. Running games have a green bar beside their cover there. Ferestre remembers the choice.

Results such as "Starting…" or a finished install appear together in the bottom-right corner, newest at the bottom. The bell beside your account keeps this session's notifications for any you missed. Behind a dialog the window blurs; it only dims instead when your desktop turns animations off or the graphics are too slow for blur.

### See friends and chats

**Friends** in the sidebar shows your Xbox friends, who is online and what they play, friend requests, party invites and your chats. They are the friends of the Player account named at the top; **Change Player** leads to the accounts. Accept or decline a request beside its name, and open the menu beside a friend for their chat, profile and more.

To find another player, type a name in the search field and press **Enter** or **Search Xbox for "..."** below your own matches. Choose somebody to see their profile, and **Add friend** there to send a friend request. Nothing is sent to Xbox while you type.

Open a one-to-one chat in **Friends** in Ferestre or with **Chat** in the in-game bar. Type up to 256 characters and press **Enter** or **Send**. Your message is in the chat at once, marked **Sending…** until Xbox has it. If it fails, choose **Send again** or **Take back**. This uses the selected Player's Xbox sign-in. If delivery is uncertain, check the chat before trying again. Ferestre never resends automatically.

Ferestre is not an official Xbox app and sends messages with a sign-in that is not registered to Ferestre, so Xbox could restrict an account for it. If you do not want that, write on Xbox's page instead: **Open profile on Xbox.com**, on somebody's profile.

### Pause or resume a download

Open **My Library → Install queue** and choose **Pause** or **Resume**. The queue survives restarts and runs one transfer at a time. Resume keeps the saved destination and verified progress.

See [downloads and controls](docs/DOWNLOADS.md) for progress, reused data and recovery.

### Update a game

Open **My Library → Updates**, then choose **Update**. Ferestre updates the existing installation in its current folder. A paused update offers **Resume** and continues that update.

### Switch between games

Running game cards show **Return to game** and **Stop**. Return to game goes to the existing game window. Stop opens an in-app confirmation with **Cancel** selected first.

If a game is already running from somewhere else, such as a Steam shortcut, **Play** does not start a second copy. Ferestre asks instead: **Leave It Running**, **Close It**, or **Close and Start Again**. Closing asks the game to quit and ends it after 15 seconds if it has not, so unsaved progress may be lost.

During a game the controller's **Xbox/Home** or **PS** button opens the [in-game bar](#open-a-bar-over-the-game). With the bar turned off, or another button chosen for it, that button returns to the launcher: keep Ferestre open while playing. Then select another game, resume one already running, or stop it from its card.

### Use a controller or handheld PC

Use the header's fullscreen button or **F11** to enter the handheld layout. Button hints adapt to Xbox and PlayStation controllers. `ferestre.AppImage --fullscreen` opens it that way once, for a shortcut on a TV or handheld; see [more options](docs/DOWNLOADS.md#open-the-window-from-a-command).

| Action | Xbox | PlayStation |
|---|---|---|
| Move focus | D-pad / left stick | D-pad / left stick |
| Select | A | ✕ |
| Back / cancel | B | ○ |
| Game options, or the menu of a friend | Menu | Options |
| Friends or Chats, on the Friends page | LB, RB | L1, R1 |
| Return to Ferestre, or open the in-game bar during a game | Xbox/Home | PS |

Text entry, destination selection, installation, queues and confirmation dialogs work inside the app. PlayStation controllers need the [host SDL2 library](docs/DEPENDENCIES.md#sdl2-for-playstation-controllers).

### Open a bar over the game

Press the controller's **Xbox** or **PS** button during a game. On X11 **Super+Shift+G** opens the bar too; on Wayland set a shortcut up in **Settings → In-game bar (experimental)**. The bar has a button for each widget:

- **Session:** how long you have played, and **Stop game**.
- **Games:** what you played last. Choose another game, and the bar asks before it closes this one. Save first.
- **Audio** and **Performance:** the game's volume, and its frame rate.
- **Achievements** (Xbox games): the game's list. A notice says what you just unlocked.
- **Friends** and **Chat:** who is online, and your Xbox chats.
- **Discord**, the **#** button: Discord's web page, with its own sign-in. It is new, and was not tested with a real account yet.

Pin a widget, such as the frame rate or your friends, to keep it on screen after the bar closes. Games and Discord cannot be pinned.

The bar runs on KDE Plasma, GNOME, Sway and X11. Some games have a Wayland window, such as those with **Native Wayland** in their launch settings. Over these the bar needs KDE Plasma 6.8 or newer.

The bar is experimental and may not work over every game. To do without it, turn it off in the same place. See [the in-game bar](docs/IN-GAME-BAR.md) for its controls, how Discord and its calls treat your microphone and sign-ins, and where it does not work.

### Put a game aside and go on later

Turn on **Settings → Suspend games (experimental)** and start the game. **Suspend**, in its card's **More actions** or in the in-game bar, then puts it aside where it is, and **Resume** goes on there. Choosing another game suspends the one that runs, without a question. It is like Quick Resume on an Xbox, but a suspended game is lost at a restart, shutdown or sign-out. You are warned before that, but save first. You can close Ferestre and keep the game suspended. For now it needs KDE Plasma on Wayland, and games with anti-cheat cannot be suspended. See [Suspend games](docs/SUSPEND-GAMES.md).

### Sync saves with Xbox

**Settings → Sync saves with Xbox (experimental)** downloads your saves before a game starts and uploads them after it ends. It is off, and has only been tested against a stand-in for Xbox's service, never with a real account. If two different saves exist, Ferestre asks and keeps a copy of the other. See [Xbox cloud saves](docs/CLOUD-SAVES.md).

### Update Ferestre and its runtime

Open **Settings → Check for Updates**, then use the **Update** banner. Downloads are signature-checked; a writable AppImage is replaced with a backup kept for recovery. New runtimes install alongside previous versions, and a restart waits for current work to finish.

Existing per-game runtime choices remain selected. To change one, use the game's **More actions → Edit launch settings → Proton**. **Settings → Choose default runtime** sets the default; **Use default runtime** clears a game's override. Changes apply to the next launch.

See [signed updates and rollback](docs/UPDATES.md) for supported installations. Update package-managed installations through your package manager.

### Enable HDR

Enable HDR in your desktop's display settings, install the current Ferestre runtime, then enable HDR in the game's video settings when available. Tested recipes such as Forza Horizon 6 select native Wayland HDR explicitly. Other games use XWayland for compatibility; testing native Wayland requires `FERESTRE_NATIVE_WAYLAND=1`. See [desktop integration](docs/DESKTOP-INTEGRATION.md) for details.

Choose a suitable rendering resolution in the game. The runtime includes 4K and scaled ultrawide modes and preserves the display's native refresh rate. See [desktop integration](docs/DESKTOP-INTEGRATION.md) for detection, window controls and performance helpers.

### Change a game's launch settings

Open the game's **More actions → Edit launch settings**. See the [launch options reference](docs/LAUNCH-OPTIONS.md) for every tab and setting. Your changes are saved as your own copy of the game's recipe. **Reset to defaults** sets that copy aside as a `.toml.bak` file and returns the game to the settings Ferestre ships or detects.

### Move a game or add it to Steam

- **Move:** open the game's **More actions → Move location**, choose an existing library folder and confirm after the space check. Ferestre verifies the move, and keeps the original if it fails or is cancelled. Saves and prefixes retain their existing locations.
- **Steam:** close Steam, then choose **Add to Steam** in the game's menu. **Add all games to Steam**, in My Library's menu, adds all installed games. Shortcuts include available artwork and retain their identity when updated.

### Play games you already have

Windows games Ferestre did not install (GOG, other stores, Steam non-Steam shortcuts) can live in the same library as **local games**:

- **Add a game:** choose **+ → Add game…** in the library and pick its `.exe`; the name and folder are filled in and can be edited. Or `ferestre add /path/to/Game.exe`.
- **Import from Steam:** choose **+ → Import from Steam**, or `ferestre import-steam --dry-run` to see what would come in, then without `--dry-run`. Each non-Steam shortcut keeps its executable, launch options (environment, wrappers such as `gamemoderun`, arguments), Wine prefix, Proton build and grid art. Steam's files are only read; Ferestre's own shortcuts are skipped.
- **Games Steam installed** come in with the same import, marked **Steam game**. **Play** asks Steam to start them, so Steam's Proton, launch options, DRM and cloud saves stay as they are. A shortcut to a script or other Linux program of your own is imported the same way, as a **Steam shortcut**. Use **Properties** in Steam to edit launch options for either.
- **Import from Epic Games:** choose **+ → Import from Epic Games**, or `ferestre import-epic --dry-run`, then without `--dry-run`. It lists the Windows games the Epic Games Launcher installed, with their Epic artwork, marked **Epic game**. **Play** asks the Epic Games Launcher to start them, so Epic's sign-in, updates, anti-cheat and cloud saves stay as they are. Epic's files are only read.

Other local games start through Ferestre's Proton shim without any Xbox service, licence or account. **Remove from library** only forgets a local game: its folder and its Wine prefix are never deleted. A local game has no **Reset to defaults**: its settings are the game. Games with anti-cheat files are flagged in the library. See [local games in recipes](titles/SCHEMA.md#local-games-user-recipes-only).

### Screen and sleep while you play

While a game runs, Ferestre keeps the screen on and the computer awake, so playing with a controller does not dim, lock or blank the screen or suspend the machine. It asks the desktop (`org.freedesktop.ScreenSaver`) and logind, and lets go when the game ends. Every game from the Epic Games Launcher and every imported Steam game gets the same, even when started from its own launcher with Ferestre closed.

For that, an installed Ferestre starts a small background process at login (**Ferestre keep awake** in your desktop's autostart settings). `--install` sets it up, and so does opening the window once. Turn it off in those autostart settings; the window then does the job only while it is open. `FERESTRE_NO_KEEP_AWAKE=1` turns all of it off.

### Report a crash, a problem or a playable game

When a game crashes or cannot start, Ferestre asks whether to report it. **Report on GitHub** opens a new issue in your browser with the game, Ferestre's version, the runtime, your distribution, kernel, CPU and GPU, and the end of the launch log filled in. Your user name and home folder, gamertag, XUID, e-mail addresses and anything that looks like a token are removed first. Nothing is sent until you read it and press **Submit** on GitHub. **Report a problem…** and **Report playable…** are in every game's menu and on its details page; the playable report fills in the "it works" form so the game can be marked playable. Titles start with `[crash]` or `[playable]`, and the issue gets the `bug` or `playable` label. From a terminal, `ferestre report <product id>` (with `--playable` for a game that plays) opens the same report, and `--log` prints the cleaned log of the last run to paste yourself. The log is the game's own launch log, so Wine's errors are in it.

### Try neural rendering (experimental)

On an AMD Radeon RX 9000 card, a game can run NVIDIA's DLSS 5 neural rendering network through [DLSSNR-AMD](https://github.com/TheAutomatic/DLSSNR-AMD). Open **Edit launch settings → Neural rendering**, or `ferestre neural enable <id>`. It needs your own `nvngx_dlssnr.dll` (Ferestre ships no NVIDIA file), and in game the game's upscaler set to DLSS. **Ctrl+Y** opens the NR Control menu. Turning it off puts every replaced file back. See [Neural rendering](docs/NEURAL-RENDERING.md) for requirements, anti-cheat and troubleshooting.

### Refresh your library

Use the top-right **Refresh** button, or **Reload library** in the profile menu, after purchases or subscription changes. Lists open from cache for speed; refresh checks them again. A failed refresh retains the last complete library.

**My Library** contains account titles, local installations and transfers in progress. **Game Pass** is the separate public PC catalogue. A game leaving Game Pass can remain installed and manageable, but still needs a valid licence to play. The [compatibility list](docs/COMPATIBILITY.md#the-matrix) lists tested games independently of what your account owns.

## Troubleshooting

| Problem | Start here |
|---|---|
| Nothing happens when you open Ferestre | Run `ferestre doctor` in a terminal. It names the window's missing libraries and the package to install, usually libadwaita. |
| Sign-in will not open | Install the WebKitGTK package offered by Ferestre; see [host dependencies](docs/DEPENDENCIES.md#webkitgtk-for-sign-in). |
| A game is missing or access is refused | Refresh the library, check the selected Store account and current Game Pass coverage. A previous subscription download does not grant permanent ownership. |
| A game will not start | Check the game's **More actions → Edit launch settings**, especially compatibility overrides and the runtime under **Proton**. See the [launch options reference](docs/LAUNCH-OPTIONS.md) and the game's [compatibility notes](docs/COMPATIBILITY.md#the-matrix), and run `ferestre doctor`. |
| Videos are black or silent | Check [video-playback dependencies](docs/DEPENDENCIES.md#video-playback-with-current-runtimes). |
| Controller input is missing or PlayStation prompts are wrong | Check [SDL2 dependencies](docs/DEPENDENCIES.md#sdl2-for-playstation-controllers). For a PS4 DualShock 4 or PS5 DualSense, try **More actions → Edit launch settings → Compatibility → Controllers → Raw HID for PlayStation controllers**. Save and relaunch the game. If input stops working, turn the option off and relaunch again. Steam shortcuts can use Steam Input. |
| An update needs recovery | See [update backups and rollback](docs/UPDATES.md). |

When [reporting a problem](https://github.com/icex/ferestre/issues), include the game, Ferestre/runtime versions, Linux distribution and what happened. Review logs for personal information before sharing them.

## Command line

After `--install`, the `ferestre` command runs the installed AppImage. Without installing, use `./ferestre-*-x86_64.AppImage` in place of `ferestre`:

```sh
ferestre doctor
ferestre library
ferestre install PRODUCT-ID
ferestre run PRODUCT-ID
ferestre add /path/to/Game.exe
ferestre import-steam --dry-run
ferestre import-epic --dry-run
ferestre report PRODUCT-ID
ferestre neural status
ferestre updates
ferestre check-app-updates
```

Use `ferestre --help` for all commands. `run` refuses to start a game that is already running or still starting in its prefix, and exits with code 4; `run --help` lists the exit codes. The window and CLI use the same installation records and launch decisions. [Recipes and advanced setup](docs/RECIPES.md) cover custom paths and manual troubleshooting.

## Documentation and development

| Guide | Covers |
|---|---|
| [Game compatibility](docs/COMPATIBILITY.md) | Tested titles, limitations and verification dates |
| [Dependencies](docs/DEPENDENCIES.md) | Distribution-specific sign-in, graphics, video and controller libraries |
| [Launch options](docs/LAUNCH-OPTIONS.md) | Every per-game launch setting, its purpose and corresponding environment variable |
| [Downloads](docs/DOWNLOADS.md) | Install queues, pause/resume and progress |
| [Updates](docs/UPDATES.md) | Signed application/runtime updates and recovery |
| [Desktop integration](docs/DESKTOP-INTEGRATION.md) | HDR, scaling, refresh rate, window controls and performance helpers |
| [Accounts](docs/ACCOUNTS.md) | Sign-in, Store/Player selection, saves and sign-out |
| [Suspend games](docs/SUSPEND-GAMES.md) | Experimental, off by default: putting a game aside and going on later, what is lost and which games cannot |
| [In-game bar](docs/IN-GAME-BAR.md) | Experimental: opening the bar over a game, its controls, Xbox chats, Discord and calls, and where it works |
| [Xbox cloud saves](docs/CLOUD-SAVES.md) | Experimental, off by default: what is synced and when, the questions, backups, and what is not known yet |
| [Online presence](docs/PRESENCE.md) | What Xbox friends see while you play |
| [Neural rendering](docs/NEURAL-RENDERING.md) | Experimental DLSS 5 neural rendering on RX 9000 cards, per game |
| [Pinned source forks](docs/SOURCES.md) | Component repositories, commits and source verification |
| [Package verification](docs/PACKAGE-SIGNATURES.md) | Microsoft package signatures and download integrity |
| [Contributing](CONTRIBUTING.md) | Build, test and add game recipes |
| [Roadmap](docs/ROADMAP.md) | Current work and planned support |
| [Releasing](docs/RELEASING.md) | Release builds and signing |
| [Debugging notes](notes/) | Technical investigations |

Current releases: **[Ferestre 0.2.0](https://github.com/icex/ferestre/releases/tag/v0.2.0)** and **[runtime 11.0.20261231.1](https://github.com/icex/ferestre/releases/tag/runtime-11.0.20261231.1)**. Read the [0.2.0](docs/RELEASE-0.2.0.md), [0.1.37](docs/RELEASE-0.1.37.md), [0.1.36](docs/RELEASE-0.1.36.md), [0.1.35](docs/RELEASE-0.1.35.md), [0.1.34](docs/RELEASE-0.1.34.md), [0.1.33](docs/RELEASE-0.1.33.md), [0.1.32](docs/RELEASE-0.1.32.md), [0.1.30](docs/RELEASE-0.1.30.md), [0.1.29](docs/RELEASE-0.1.29.md) and [0.1.27](docs/RELEASE-0.1.27.md) release notes for tested scope.

## About the project

Ferestre began with a simple goal: let my son play the Windows Store version of Minecraft he already owned after moving to Linux. The launcher, catalogue and runtime support grew from that work.

It is a personal open-source project, with support as time allows. Reports, game recipes and pull requests are welcome. **Ferestre** is Romanian for **windows**, pronounced roughly *feh-RESS-treh*.

Ferestre uses a Microsoft Store/Xbox client for authentication and downloads, a Wine/Proton runtime with an implementation of the Xbox GDK, and this launcher. It signs in with your account and ships no game content. It is independent of Microsoft, Mojang, Valve and the upstream Xodus project.

## Licence

MIT for the original launcher, scripts and tests; LGPL-2.1-or-later for the Wine, xgameruntime and vkd3d-proton forks; GPL-3.0-only for the Xodus client; BSD-3-Clause for Proton's top-level components. [NOTICE](NOTICE) records component provenance and licences. The launcher invokes the client as a separate process.
