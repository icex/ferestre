# The in-game bar

A panel that opens over a running game, from the controller or the keyboard.
It is off until you turn it on in **Settings, In-game bar**. The setting counts
for games started after that.

## Opening it

| With | |
|---|---|
| Controller | the Xbox or PS button, on any connected controller |
| Keyboard | Super+Shift+G, or what your desktop gave it; Settings shows the keys |
| A command | `ferestre bar toggle` |

While a game with the bar runs, the Xbox button opens the bar and nothing else.
At any other time it brings Ferestre's window to the front.

**Another button.** Steam may take the Xbox button for itself, and some
controllers have none. Choose View and Menu together, or both sticks pressed
in. The Xbox button then brings Ferestre forward, also during a game. If
Ferestre's own window is in front, View and Menu also act in it.

**The keyboard shortcut** is asked for when you turn the bar on. On Wayland
your desktop decides the keys and may ask you; change them with **Change…** or
in the desktop's settings. If you say no, it is not asked for again until you
do it in Settings. On X11 you type the keys in Settings, and a change counts at
once, also during a game. Each desktop you use has to be set up once.

**No shortcut service?** Some desktops, Sway among them, do not have one for
programs. Settings says so. Bind the command it shows to a key yourself. In
Sway's configuration, for example:

```
bindsym Mod4+Shift+g exec /home/me/Ferestre.AppImage bar toggle
```

## What is in it

- **Session**: the game, the Player, the time played, and Stop, which asks the
  game to close and never ends it by force.
- **Audio**: the volume of the game alone.
- **Performance**: the frame rate. It can stay on screen when the bar is closed.
- **Achievements** (Xbox games): the game's list. While you play, a notice says
  what you just unlocked.
- **Friends**: who is online and what they play. They are the friends of the
  Player that the game was started with.
- **Chat**: Discord or Xbox chat, in a window of its own ([CHAT.md](CHAT.md)).

The two lists are read while you look at them. For the notices your unlocks
are also checked from the start of an Xbox game to its end. If a list cannot
be read, the widget says why. Both need an Xodus client that knows them. With
an older one the bar leaves them out and its Settings says so; after an update
of the client they are there from the next game on.

Friends' pictures and achievement icons come from Xbox's picture servers,
without your account, and are kept in `~/.cache/ferestre/bar-pictures`.

While the screen is locked nothing of the bar is shown, and it does not open.

## Where it works

- Settings says why when it cannot be used: a Gamescope session, a desktop with
  neither layer-shell nor XWayland, a missing gtk4-layer-shell library, or a
  package of Ferestre that comes without the bar.
- What it needs from your system, and what happens without it, is in
  [DEPENDENCIES.md](DEPENDENCIES.md#the-in-game-bar-optional).
- Games started with Steam's overlay kept do not get the bar.
- On Sway before 1.10, which Ubuntu 24.04 has, there is no chat. That Sway would
  show it under the bar.
- With a runtime that cannot hold the controller back from the game
  (`input.bar-suppress`), the controller opens the bar and you use it with the
  mouse and keyboard. The same happens for one launch when Wine from an earlier
  launch still runs in the game's prefix. Ferestre waits a few seconds for it
  and never ends it.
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
