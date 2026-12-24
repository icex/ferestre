# The in-game bar

A panel that opens over a running game, from the controller or the keyboard:
the game's volume, its frame rate, your achievements and friends, and chat.
It is experimental, and it is on. To do without it, turn it off in **Settings,
In-game bar (experimental)**. The setting counts for games started after that:
a game that is running keeps the bar until it ends, but its chat ends at once,
and a call in it.

## Opening it

| With | |
|---|---|
| Controller | the Xbox or PS button, on any connected controller |
| Keyboard | on X11 Super+Shift+G, on Wayland the keys you set up in Settings |
| A command | `ferestre bar toggle` |

While a game with the bar runs, the Xbox button opens the bar and nothing else.
At any other time it brings Ferestre's window to the front.

**Another button.** Steam may take the Xbox button for itself, and some
controllers have none. Choose **View + Menu**, pressed together, or **Both
sticks**, pressed in. The Xbox button then brings Ferestre forward, also during
a game. If Ferestre's own window is in front, View and Menu also act in it.

**The keyboard shortcut** on Wayland is your desktop's to give. Press
**Set up…** in Settings: the desktop decides the keys and may ask you.
**Change…** opens the place where you can change them. On X11 you type the keys
in Settings, and a change counts at once, also during a game. Each Wayland
desktop you use has to be set up once.

- KDE and GNOME give shortcuts only to programs in their application menu. Run
  the AppImage once with `--install` to add Ferestre; Settings says so too.
- If you say no, you are not asked again until you press **Set up…** in
  Settings. KDE itself asks only once: after that the button opens its shortcut
  settings, where you type the keys.

**No shortcut service?** Some desktops, Sway among them, do not have one for
programs. Settings says so. Bind the command it shows to a key yourself. In
Sway's configuration, for example:

```
bindsym Mod4+Shift+g exec /home/me/Ferestre.AppImage bar toggle
```

## Using it

The buttons at the top open and close the widgets, and lead to the menu and the
bar's own settings. The line at the bottom names the keys for what you are doing.

| | Controller | Keyboard | Mouse |
|---|---|---|---|
| Go around, choose | D-pad or left stick, A | arrows, Enter | click |
| Next widget | LB, RB | Ctrl+Tab | |
| Scroll a list | LT, RT | Page Up, Page Down | wheel |
| Pin a widget | X | the pin in its title | the pin in its title |
| Move a widget | Menu, then the D-pad, then A | Ctrl+M, then the arrows, then Enter | drag its title |
| Close a widget | Y | the cross in its title | the cross in its title |
| Menu | View | the button at the top | the button at the top |
| Back, close the bar | B | Esc | click beside it |

- The names are those of an Xbox controller. The bar shows those of yours.
- **A pinned widget** stays on screen after the bar closes. Clicks go through it
  to the game, and it hides while another window is in front. Chat cannot be
  pinned.
- **The bar remembers** what is pinned and, for each screen size, what is open
  and where. **Put widgets back in place** in the menu undoes the moving. On a
  small screen there is one widget at a time, and it does not move.
- The game goes on while the bar is open, unless it pauses by itself when it
  loses the keyboard.

## What is in it

- **Session**: the game, the Player, the time played, and Stop, which asks the
  game to close and never ends it by force.
- **Audio**: the volume of the game alone.
- **Performance**: the frame rate. Pin it for a counter while you play.
- **Achievements** (Xbox games): the game's list. While you play, a notice says
  what you just unlocked.
- **Friends**: who is online and what they play. They are the friends of the
  Player that the game was started with.
- **Chat**: Discord or Xbox chat, see [below](#chat-and-calls).

The two lists and their pictures are fetched when an Xbox game starts, and the
lists are read again while you look at them. For the notices your unlocks are
also checked until the game ends. If a list cannot be read, offline for
example, the widget shows the last one and how old it is, or says why there is
none. Both need an Xodus client that knows them. With an older one the bar
leaves them out and its Settings says so; after an update of the client they
are there from the next game on.

Friends' pictures and achievement icons come from Xbox's picture servers,
without your account, and are kept in `~/.cache/ferestre/bar-pictures`, 128 MB
at most. The last lists are in `~/.cache/ferestre/bar-lists`, in a folder for
each Player that only you can read. Signing out of an account in Ferestre
deletes its lists and all of the pictures. If you signed out with the client in
a terminal, they go when Ferestre's window next looks at your accounts.

While the screen is locked nothing of the bar is shown, and it does not open.

## Chat and calls

**Chat** opens the web pages of Discord and Xbox. It is new: it was tested
against stand-ins for the two sites, and not yet with real accounts. Whether
Xbox's page offers party chat here is not known.

- **Sign in** on the page. Discord and Xbox each have a sign-in of their own
  there, apart from your browser and from the account Ferestre plays with.
- **Each Player has their own.** In a game of another Player the chat is that
  Player's. Games without a Player, such as those you added yourself, share one:
  whoever plays them sees the same signed-in chat.
- **Signing out** of an account in Ferestre also ends its chat and deletes its
  sign-ins here. For the one that games without a Player share, sign out on the
  page.
- **With a controller** the left stick moves a pointer and A clicks. Y shows a
  keyboard on the screen, and B leaves the chat.
- Links to other sites open in your browser. Files, camera and screen sharing do
  not work in the chat.

**Calls** need a WebKitGTK that has them. Arch's does; Ubuntu's does not, and
there the chat has messages only and says so.

- A site has to ask for the **microphone** first. Ferestre remembers a yes for
  this Player and site.
- During a call the bar has **Mute** and **Hang up**. Muted means that the site
  gets silence, whatever its page shows.
- While you can be heard and the bar is closed, a small **microphone** at the
  top of the screen says so. Open the bar to mute. A notification has the two
  buttons as well, but most desktops hold those back during a fullscreen game.
- **Locking the screen** or going to sleep mutes the call. It stays muted until
  you unmute it. swaylock, hyprlock, i3lock and other common lockers are noticed
  however they were started. On Wayland any other one has to be started through
  the system, with `loginctl lock-session` and swayidle for example, or nothing
  says that the screen is locked.
- When the game ends, a call goes on in a small window with the same two
  buttons, and in the next game as before. Hang up ends it, and so does signing
  out, turning the bar off or a crash of the chat.
- One site is heard at a time.
- Some older games, those in exclusive fullscreen with Direct3D 9, minimize
  themselves as soon as another window has the keyboard. The chat cannot open
  over them. A call that you are in goes on, and the bar has its two buttons.

How it works, and what each site may do, is in [CHAT.md](CHAT.md).

## Where it works

- Settings says why when it cannot be used: a Gamescope session, a desktop with
  neither layer-shell nor XWayland, a missing gtk4-layer-shell library, or a
  package of Ferestre that comes without the bar. Games then start as with the
  bar off.
- What it needs from your system, and what happens without it, is in
  [DEPENDENCIES.md](DEPENDENCIES.md#the-in-game-bar-optional).
- Games that Steam or the Epic Games Launcher starts do not get the bar, also
  when you start them from Ferestre's Library. Nor do games started with Steam's
  overlay kept.
- On Sway before 1.10, which Ubuntu 24.04 has, there is no chat. That Sway would
  show it under the bar.
- Controllers work in the bar with every Proton. A runtime with
  `input.bar-suppress` keeps them from the game by itself. With another one, such
  as GE-Proton, the bar takes them from the game while it is open and gives them
  back once it has closed and their buttons are up. It cannot take a controller
  that the game reads as raw HID, as some Protons do with PlayStation controllers
  and with some that are connected over Bluetooth. Such a controller still opens
  the bar, which then says that you cannot use it in there.
- When Wine from an earlier launch still runs in the game's prefix, Ferestre
  waits a few seconds for it and never ends it. That launch then counts as one
  with another runtime.
- On an X11 session a game with such a runtime also notices the mouse while you
  use it in the bar: in a game with mouse look the view turns.
- On KDE Plasma the taskbar comes up over a fullscreen game while the bar is
  open.
- The frame rate comes from a small Vulkan layer. It is not loaded into games
  with anti-cheat, and your own Vulkan layers stay as they are. A 32-bit game
  shows none where the package has only the 64-bit layer.

## If something is wrong

The bar cannot stop a game from starting. If it crashes, it is started again up
to twice while the game goes on. Its messages are in
`~/.local/state/ferestre/overlay.log`.

The bar stays for about ten seconds after the last game. It runs as a user
service (`app-io.github.icex.ferestre@….service`), apart from the game, so
Steam sees the game end when it does. On a system without systemd it belongs
to the game that started it and closes with that game, as does whatever is
open in it. If another game has the bar, a new one starts for it.
