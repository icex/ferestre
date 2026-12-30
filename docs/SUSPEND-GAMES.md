# Suspend games

You can put a game aside in the middle of it, play another or do something else,
and go on later where you were. This is experimental and off until you turn it
on in **Settings → Suspend games (experimental)**. It counts for games started
after that. While it is on, choosing another game suspends the one that runs.

> **Save first.** This is like Quick Resume on an Xbox, but a suspended game is
> lost at a restart, shutdown or sign-out, and when you close Ferestre, which an
> Xbox's is not. It can also be lost when memory runs out.

> **Tried with only three games**, on one computer with an AMD graphics card, and
> not while the computer slept. [What came of it](#tried-with-real-games) is
> below. Another game may not go on, so try it first where little is at stake.

## Suspend and resume

- By playing another one: choose it in the **Games** of the
  [in-game bar](IN-GAME-BAR.md), or press **Play** or **Resume** in Ferestre's
  window. The game that runs is suspended at once, without a question.
- In the bar: **Suspend**, below **Stop game**.
- In the window: **More → Suspend** on the running game's card, or **Suspend** on
  its page.
- In a terminal: `ferestre suspend GAME`.

The game stands still, and its window is minimised: none of its programs get
processor time. Its memory is then moved out of the way.

If you were in the game, Ferestre's window comes to the front, if it is open: see
[After a game](DESKTOP-INTEGRATION.md#after-a-game).

To go on, choose **Resume** on its card, bring its window back from the taskbar,
or run `ferestre resume GAME`. `ferestre suspended` lists the suspended games.
Closing its window from the taskbar works too: after a few seconds the game wakes
and closes, as it does when it runs.

Closing Ferestre's window ends the suspended games, and what they have not saved is
lost. Ferestre names them and asks first. If a game is just being suspended, that is
finished before it asks. A change to another game is given up: the first one goes on,
and the other one is not started. The question changes with the games, and goes away
with the last one. If Ferestre crashes or is killed, they stay
suspended, and are there again when it is next opened.

Up to five games can be suspended at a time. **Settings → Suspended games at a time**
changes that, from 1 to 10. If you choose fewer than are suspended now, they stay
suspended, but no other game can be until enough of them are resumed or ended.

Of two games that both run, the one that you leave is suspended too, when you choose
the other one in the bar or press **Return to game**. If it cannot be, both go on.

If the running game is not suspended, because its window came back or too little
memory is free for example, it goes on, the other one is not started, and Ferestre
says why. It also goes on if you press **Cancel** when Ferestre's window asks about
memory, or if nothing starts for another reason that the window knows. For a game that
[cannot be suspended](#which-games-cannot), or with as many suspended as you allow, the bar
asks as it does without this setting: keep playing, or close the game. Ferestre's
window starts the other one beside a game that cannot. With as many
suspended as you allow it starts none, but one of them that you resume there changes places with the
game that runs. The first game also goes on if the bar cannot open Ferestre's window.

The other game waits until the memory of the first has been moved out. If that takes
more than two minutes, the change is given up, and the first game goes on. Ferestre's
window makes one change at a time: until the other game runs, or has ended, it starts
or resumes no further one and says so.

A game started from a terminal or a shortcut suspends no other; you are told if
suspended games leave it little memory. If you turn the setting off while a game
runs that can be suspended, Ferestre asks before it suspends that one for another.

**End game** on a suspended game asks how: **Resume and close it** lets the game
save as it closes, **End without saving** ends it at once. The commands are
`ferestre end GAME` and `ferestre end --without-saving GAME`.

A suspended game cannot be updated, moved or removed, and its account cannot be
signed out. Resume it or end it first.

## Where the memory goes

Settings says it for your computer:

- **Compressed memory (zram).** The quickest to come back from, but still in
  memory: how much is freed depends on the game. With the three games below it was
  between 0.5 and 1 GB, of the 1.3 to 3 GB that each had in memory.
- **A disk.** Frees the most. Coming back can take long for a big game, because
  its memory is read in small pieces: on one computer between 49 and 330 MiB
  arrived each second. Unless your swap is encrypted, what the game had in memory
  is written to the disk as it is.
- **Nowhere.** Without swap, or where the system cannot move the memory of one
  program, a suspended game only stands still. Its memory stays in use.

If less than 4 GB would be free with the game suspended, it is resumed again and
Ferestre says so. What a game has on the graphics card stays there, up to 1.7 GB
in the games below, until the next game needs the room and pushes it into the
computer's memory. So that counts too.

## Which games cannot

The button is grey then, and says why.

- Games with anti-cheat, which may take the pause for cheating. Ferestre looks for
  it in the game's folder and eight folders deep; one that it does not know is
  not found.
- Minecraft Dungeons II, which ends itself when it goes on after more than about
  a minute.
- Games that Steam or Epic starts, or that run with Steam's overlay.
- Games that run in a separate view of their files, such as Halo Infinite.
- Everything outside of KDE Plasma on Wayland, for now.
- A game that was started before you turned the setting on.
- A game that has another program with a window beside it, such as a browser it
  opened. Close that first: it would stop with the game.
- A game that you have asked to close: it is ended if it takes longer than 15
  seconds, and must be able to save until then.
- A game in a Gamescope of your own, from a wrapper, may not. One that Ferestre
  shows through Gamescope, for HDR or scaling, can.

## What to know

- **Online play is disconnected.** The server sees you leave.
- A game may not cope with the time that has passed, and end itself. If one ends
  just after you resumed it, Ferestre says so. Pause a game for some minutes once,
  after a save, before you rely on it.
- A game that runs through X11, as most do, can end if a mouse is connected or
  removed while it is suspended.
- While an X11 game is suspended and you play another X11 game, the desktop's X
  server (Xwayland) keeps the mouse movements for the suspended one, and needs more
  memory for it. By our calculation that is about 250 MB for an hour of steady
  movement with a common 1000 Hz mouse, and eight times that with an 8000 Hz one.
  It is free again once you resume or end the game. Ferestre does not count it.
- A program without a window that the game started stands still with it, and you
  are not told.
- Closing Ferestre ends a suspended game, after a warning.
- Signing out or shutting down ends it too. The desktop asks it to close first and
  wakes it for that, so this takes a few seconds longer, and a game that asks
  whether to save waits for your answer. One that has only an X11 window may be
  ended without being asked. Ferestre's window does not ask about its games then.
- The bar leaves a suspended game, as it does one that has ended, with what is
  pinned over it. A Discord call goes on in its small window. Once the game goes
  on, the bar is there again.
- If Ferestre's own part of a launch crashes, the game stays suspended and can
  still be resumed or ended. Xbox features may not work until you start it again.
- Time spent suspended does not count as played in the in-game bar, you are not
  shown as playing, and the computer may go to sleep. Sleep with a suspended game
  has not been tried, so save before that too.

## Tried with real games

On 26 December 2026, off-screen in a private KWin 6.8 session, with an RX 9070,
32 GB of memory and compressed memory (zram) as swap:

| Game | Pauses it went on after | Memory in use | On the graphics card |
|---|---|---|---|
| Stardew Valley (X11) | up to 62 minutes, in a loaded save | 3.1 GB to 24 MB, about 0.6 GB more free | 178 to 174 MB |
| Minecraft for Windows (X11) | up to 3 minutes | 1.3 GB to 18 MB, about 0.8 GB more free | stays at 1.06 GB |
| Minecraft for Windows (Wayland) | up to 7.6 minutes | 2 GB to 16 MB, about 0.9 GB more free | stays at 1.06 GB |
| Minecraft Dungeons II (X11) | 55 seconds; it ended itself after each of five pauses of 62 seconds or more | 2.2 GB to 37 MB, about 0.9 GB more free | stays at 1.7 GB |

- A game stood still after about a third of a second. The first time it took 1 to
  2 seconds until its memory was out of the way, and about 0.4 seconds after that.
- It ran again within 50 ms, mostly within 17, and its picture was usually there
  within 0.1 seconds.
- Picture, sound and keyboard or mouse worked afterwards. Of the two Minecrafts only
  the menus were used, so no world and no online match was suspended.
- Two suspended games went on in either order.
- Not tried: a controller, fullscreen, HDR or Gamescope with a real game, a sleep
  or sign-out meanwhile, and a pause of more than about an hour.
