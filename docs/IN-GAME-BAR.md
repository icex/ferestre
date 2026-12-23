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
in the desktop's settings. On X11 you type them in Settings.

**No shortcut service?** Some desktops, Sway among them, do not have one for
programs. Settings says so. Bind the command it shows to a key yourself. In
Sway's configuration, for example:

```
bindsym Mod4+Shift+g exec /home/me/Ferestre.AppImage bar toggle
```

## Where it works

- Settings says why when it cannot be used: a Gamescope session, a desktop with
  neither layer-shell nor XWayland, or a missing gtk4-layer-shell library.
- Games started with Steam's overlay kept do not get the bar.
- With a runtime that cannot hold the controller back from the game
  (`input.bar-suppress`), the controller opens the bar and you use it with the
  mouse and keyboard. The same happens for one launch when Wine from an earlier
  launch still runs in the game's prefix. Ferestre waits a few seconds for it
  and never ends it.
- The frame rate comes from a small Vulkan layer. It is not loaded into games
  with anti-cheat, and your own Vulkan layers stay as they are.

## If something is wrong

The bar cannot stop a game from starting. If it crashes, it is started again up
to twice while the game goes on. Its messages are in
`~/.local/state/ferestre/overlay.log`.
