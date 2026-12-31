# Ferestre 0.2.0

Pairs with runtime 11.0.20261231.1. It keeps the controller and the mouse from the game while the in-game bar is open. A game or a default that you set to a certain runtime stays on that one: choose the new one there, or **Automatic**.

Ferestre now goes with you into the game: a bar that opens over it, and your Xbox friends and chats, in the window and in the bar. You can also put a game aside, play another and go on later. The bar is experimental, and it is on: **Settings → In-game bar (experimental)** turns it off. Putting games aside is experimental too, and off.

**What changes for you at once:** while a game with the bar runs, the controller's Xbox or PS button opens the bar and no longer brings Ferestre to the front. To keep the button for Ferestre, choose **View + Menu** or **Both sticks** for the bar in the same place.

## The in-game bar

- **Open the in-game bar** with the Xbox or PS button, with Super+Shift+G on X11, or with `ferestre bar toggle`. On Wayland press **Set up…** in Settings once, and your desktop gives the bar its keys. KDE Plasma and GNOME do that only for programs in their application menu: run the AppImage once with `--install`.
- **What is in the bar:** the game and the time played, its volume, the frame rate, Xbox achievements with a notice when you unlock one, friends and chats, Discord, and the games you played last. Pin the frame rate for a counter while you play. Games with anti-cheat do not get the counter.
- **Discord** is its web page, with a sign-in of its own for each Player. Calls need a WebKitGTK that has them: Arch's does, Ubuntu's does not. The page is silent until you allow the microphone, and locking the screen mutes the call.
- **Use the bar with a controller, the keyboard or the mouse.** With the new runtime the game notices none of them while the bar is open. With another Proton, such as GE-Proton, the bar keeps the controller from the game itself, with the limits below.

It works on KDE Plasma, GNOME, Sway and X11, and over games of your own that are Linux programs. How to use it, and what it needs, is in [The in-game bar](IN-GAME-BAR.md). Refs [#61](https://github.com/icex/ferestre/issues/61)

## Suspend games (experimental, off)

Like Quick Resume on an Xbox: a suspended game stands still, and **Resume** goes on where it was. Turn it on in **Settings → Suspend games (experimental)**, for games you start after that.

> **Save first.** A suspended game is lost at a restart, shutdown or sign-out, unless the second setting below can keep it. Online play is disconnected.

- **Choose another game, and the one that runs is suspended.** Or press **Suspend** in the bar, on the game's card or on its page. Up to five can be suspended at a time; Settings changes that, from 1 to 10.
- **A suspended game makes room for the next one.** What it has in memory is written to a disk, encrypted. That is so from the start if you have an NVMe drive; without one the game stays in memory. **Suspended games go to** in Settings says where, and changes it. Each time, gigabytes are written, which counts towards what an SSD can take in its life.
- **Its graphics memory goes to the disk too**, on AMD cards from the RX 5000 series on, with Linux 6.18 or newer. On NVIDIA, Intel and older AMD cards it stays on the card, and the next game has less room there.
- **Linux games of your own can be suspended as well.** With some big ones the graphics memory stays where it is, and part of that can be the computer's own memory. They go on as usual, but less is freed for the next game.
- **Close Ferestre and keep them.** It asks whether suspended games stay or are closed. Open it again, and they are there to resume.
- **You are warned before a shutdown.** While a game is suspended, Ferestre holds up a shutdown, restart or sign-out and names the games, so that you can go back and save.
- **A game that cannot go on is started again** from its last save, and you are told why.

It needs KDE Plasma on Wayland. Games with anti-cheat cannot be suspended, nor can those that Steam or Epic starts, nor Minecraft Dungeons II and Age of Empires II: Definitive Edition, which end themselves after a pause of a minute or less. More is in [Suspend games](SUSPEND-GAMES.md).

### Suspended games after a restart (experimental, off)

- **A Windows game can survive a restart.** With **Keep suspended games after a restart (experimental)**, a second switch below the first, a suspended game is also written down so that it can go on after a restart or shutdown. If it cannot, it starts from its last save.
- **Native Linux games do not survive a restart** in 0.2.0, whatever you set. The game's page says so.
- **Save to the disk before a shutdown.** If a game that can be kept is only in memory, KDE Plasma's shutdown waits, and a window offers **Save to SSD and continue**, **Close games and continue**, **Resume** and **Cancel**. Each game is written down and read back before it counts as saved. If one cannot be saved, nothing is closed, and the window says why and asks again. Without an answer it saves what it can after two minutes, then goes on. On GNOME, cancel there first and save in Ferestre's window. Sway and others without a session manager offer nothing.
- **A game can come back with more graphics memory than the card has free.** The rest goes to the computer's memory. If there is too little of that too, the game stays on the disk, and Ferestre says how much is missing.

This is only for games that you start with that switch on. It needs the new runtime, a desktop with Wayland, systemd 256 or newer, and the AppImage or the release archive. What a game has on the graphics card can be kept on AMD cards only. With this switch on, games use Wine's Wayland window; if one has trouble with that, add `FERESTRE_NATIVE_WAYLAND=0` to its launch settings, and it is lost at a restart. **Keep relying on the game's own saves.**

No real game has been over a restart in our tests yet, only test programs of ours. None was saved from the shutdown window either.

## Age of Empires II: Definitive Edition

- **Age of Empires II: Definitive Edition starts and plays** against the computer. It said "Tampering detected" before, with most of the menu grey. Long matches, campaigns and online play were not checked. To host a game in your own network, your firewall has to let in UDP 9999 and TCP 27012 and 27212; that others can join was not tried. It was played with a test build that has the same repair; with this runtime it was started to its full menu, signed in. It cannot be suspended.

## Friends and chats

- **Friends** in the sidebar shows the Player's friends, requests, party invites and chats. Accept or decline a request beside its name.
- **Send Xbox messages** of up to 256 characters, from the window or the bar. A message is in the chat at once. One that failed stays there with **Send again** and **Take back**. Ferestre never sends one again by itself.
- **Find a player** who is not a friend yet: type a name in the search field and press Enter. **Add friend** is on their profile.

Ferestre is not an official Xbox app and sends messages with a sign-in that is not registered to Ferestre, so Xbox could restrict an account for it. If you do not want that, write on Xbox's page instead: **Open profile on Xbox.com**, on somebody's profile.

Party actions and that page open in your browser, with a sign-in of its own. It needs Chrome, Chromium, Brave, Edge, Vivaldi or Thorium, not from Flatpak or Snap. Signing out of an account also deletes its Discord and Xbox page sign-ins here, and the friends and achievements that were kept.

## Games and the window

- **Open the window the way you want from a shortcut:** `ferestre.AppImage --fullscreen`, `--windowed`, `--maximized`, `--page PAGE` or `--play ID`. More is in [Downloads](DOWNLOADS.md#open-the-window-from-a-command).
- **Trailers** play on a game's page, from the Store. They need your system's GStreamer; the page says what to install.
- **Wine configuration and Winetricks** open from **Edit launch settings**, for that game alone.
- **Full-screen games keep their shape** on ultra-wide screens, with black bars. **Stretch to the whole screen** in the launch settings brings the old look back. GE-Proton still stretches.
- **NINJA GAIDEN 4** has a recipe, from a player's report. We have not run it ourselves. Refs [#89](https://github.com/icex/ferestre/issues/89)
- **VP8 and VP9 videos play** without libraries added by hand. H.264 and AAC still need FFmpeg 4, from Steam or your system.
- **Ferestre comes back to the front after a game** on KDE Plasma, so that you can go on with the controller. An arrow above **Settings** folds the sidebar, **Act as a Steam Deck** is a new launch setting, and an update says what is new before you install it.
- **Each game has its own icon and name in Plasma's taskbar,** also while it is suspended. Before, some had a general sign or shared one entry. Games that Steam or Epic starts stay as they were, and so does GNOME.

**Resume** on a game that runs is now **Return to game**. **Resume** only means a suspended one.

## Fixes

- **Xbox downloads no longer wait for the slowest part.** Up to eight parts are fetched at a time without a pause between groups. How much quicker that is depends on your connection; we have not compared it with 0.1.37. Thanks to [@ExposedCat](https://github.com/ExposedCat).
- **An incomplete Microsoft sign-in is not saved over a good one.** It could leave an account that seemed signed in but could not download or renew its licences. Ferestre now asks Microsoft for the missing part, and says so if it does not come. Also by [@ExposedCat](https://github.com/ExposedCat).
- **Stop closes Store games properly.** Many never heard that they should close, and were ended by force after 15 seconds. They now close by themselves and can save.
- **View + Menu can be the bar's button without side effects.** Pressed together, they no longer open the navigation and a help window in Ferestre. That help is in Settings, under **Controller controls**.
- **Pressing a game that already runs takes you to it.** The sidebar only said that it was running.
- **Starting Ferestre again brings its window to the front.** It opened a second window, and with a controller the selection then moved two steps at a time. That happened with Moonlight, whose server starts Ferestre each time you connect.
- **Play is no longer lost** when the page is drawn anew just as you press it.
- **HDR games shown through Gamescope fill the screen.** They opened as a window.
- **Neural rendering's settings are kept** when a game starts once without a supported card, and more of them when it is installed again.
- **Launch logs and old updates no longer fill the disk.** A log stops at 64 MB, and the 25 MB that each update left behind are removed. Refs [#84](https://github.com/icex/ferestre/issues/84)
- **Notifications on the desktop appear,** for example when a game that you start from a shortcut is already running.

The Xodus client's licence (GPL-3.0) and the address of its exact source are beside it in the AppImage and the archive.

## Known limits of the bar

- Games that Steam or the Epic Games Launcher starts do not get it, nor does a Gamescope session such as Steam's Gaming Mode.
- Over games with a Wayland window of their own it needs KDE Plasma 6.8 or newer: Forza Horizon 6, any game with **Native Wayland**, and those shown through Gamescope. Elsewhere a notification says so for Windows games, and the Xbox button brings Ferestre to the front.
- With an older runtime or another Proton, some controllers, for example some over Bluetooth, are read by the game in a way that the bar cannot hold back. They open the bar, and then you need the keyboard or mouse. On an X11 session, a game that turns the view with the mouse also notices the mouse while you use it in the bar.
- On Ubuntu 24.04's Sway there is no Discord in the bar.
- New messages and invites are not announced while you play. They are there when you open the bar.

## Known limits of controllers and suspended games

- An Xbox (XInput) controller that was unplugged and plugged in again during a game may be missing when you next start a game. Unplug it and plug it in once more.
- Now and then a game is not suspended, and Ferestre says "Its window came back". The game just runs on: suspend it again.

## Tested

- The bar over a fullscreen Wine window on KDE Plasma, Sway, GNOME and X11, in automated sessions with a stand-in for the game, and the new controller code with virtual controllers. Not with a list of real games.
- Stop with Stardew Valley and Minecraft for Windows: each closed within a second.
- Suspend with real games, off-screen on one PC with an AMD card and KDE Plasma's window manager, all on earlier builds. With compressed memory: Stardew Valley went on after up to an hour, and Minecraft for Windows after some minutes, in its menus. With the memory going to the disk: two other Windows games, suspended 12 times, nine of them to the disk, and resumed 10 times. None was lost.
- A big Linux game was suspended on that PC with KDE Plasma. Its normal memory was cleared, 3.9 GB. Its graphics memory, about 20 GB, stayed: 12 GB on the card and 8 GB in the computer's memory. Test programs of ours had theirs moved to the disk and back.
- With this runtime, off-screen on that PC: Stardew Valley, Minecraft for Windows, Minecraft Dungeons II and Age of Empires II: Definitive Edition start to their menus. The first two went on after pauses of 65 seconds. The first two also start with Ferestre 0.1.37 on it.
- After a real restart of that PC, two test programs of ours, Direct3D 11 and 12, went on where they were, with every picture right. No real game has been tried.
- The shutdown window on KDE Plasma and GNOME, and the taskbar icons on Plasma, in automated sessions with stand-in games.
- Friends and chats against the client's own code, and three real messages between two accounts of ours. Each arrived once. That was before messages went out over a connection that stays open. It was not repeated with the final build.
- Not tested by us: NVIDIA and Intel cards, a sleeping computer with a suspended game, and Discord with a real account, neither messages nor calls.
