# Suspend games

You can put a game aside in the middle of it, play another or do something else,
and go on later where you were. This is experimental and off until you turn it
on in **Settings → Suspend games (experimental)**. It counts for games started
after that.

> **Save first.** This is like Quick Resume on an Xbox, but a suspended game is
> lost at a restart, shutdown or sign-out, which an Xbox's is not. It can also be
> lost when memory runs out.

> **Not tried with real games yet.** So far only small test programs have been
> suspended: no Windows game, nothing under Wine or Proton, nothing that uses
> video memory, and not while the computer slept.

## Suspend and resume

- In the [in-game bar](IN-GAME-BAR.md): **Suspend**, beside **Stop game**.
- In the window: **More → Suspend** on the running game's card, or **Suspend** on
  its page.
- In a terminal: `ferestre suspend GAME`.

The game's window is minimised, and the game stands still: none of its programs
get processor time. Its memory is then moved out of the way.

To go on, choose **Resume** on its card, bring its window back from the taskbar,
or run `ferestre resume GAME`. `ferestre suspended` lists the suspended games.
Closing its window from the taskbar works too: after a few seconds the game wakes
and closes, as it does when it runs.

Closing Ferestre's window leaves them as they are. When you start another game
while one runs, Ferestre offers to suspend the first. Up to two games can be
suspended at a time. A game started from a terminal or a shortcut is not asked
about; you are told if suspended games leave it little memory.

**End game** on a suspended game asks how: **Resume and close it** lets the game
save as it closes, **End without saving** ends it at once. The commands are
`ferestre end GAME` and `ferestre end --without-saving GAME`.

A suspended game cannot be updated, moved or removed, and its account cannot be
signed out. Resume it or end it first.

## Where the memory goes

Settings says it for your computer:

- **Compressed memory (zram).** The quickest to come back from, but still in
  memory: how much is freed depends on the game.
- **A disk.** Frees the most. Coming back can take long for a big game, because
  its memory is read in small pieces: on one computer between 49 and 330 MiB
  arrived each second. Unless your swap is encrypted, what the game had in memory
  is written to the disk as it is.
- **Nowhere.** Without swap, or where the system cannot move the memory of one
  program, a suspended game only stands still. Its memory stays in use.

If less than 4 GB would be free with the game suspended, it is resumed again and
Ferestre says so. The graphics card's memory counts too, because the next game
pushes it into the computer's.

## Which games cannot

The button is grey then, and says why.

- Games with anti-cheat, which may take the pause for cheating. Ferestre looks for
  it in the game's folder and eight folders deep; one that it does not know is
  not found.
- Games that Steam or Epic starts, or that run with Steam's overlay.
- Games that run in a separate view of their files, such as Halo Infinite.
- Everything outside of KDE Plasma on Wayland, for now.
- A game that was started before you turned the setting on.
- A game that has another program with a window beside it, such as a browser it
  opened. Close that first: it would stop with the game.
- A game in a Gamescope of your own, from a wrapper, may not. One that Ferestre
  shows through Gamescope, for HDR or scaling, can.

## What to know

- **Online play is disconnected.** The server sees you leave.
- A game may not cope with the time that has passed. Try it with a game where
  little is at stake.
- A game that runs through X11, as most do, can end if a mouse is connected or
  removed while it is suspended.
- Signing out or shutting down ends a suspended game. The desktop asks it to
  close first and wakes it for that, so this takes a few seconds longer, and a
  game that asks whether to save waits for your answer. One that has only an X11
  window may be ended without being asked.
- The bar leaves a suspended game, as it does one that has ended, with what is
  pinned over it. A Discord call goes on in its small window. Once the game goes
  on, the bar is there again.
- If Ferestre's own part of a launch crashes, the game stays suspended and can
  still be resumed or ended. Xbox features may not work until you start it again.
- Time spent suspended does not count as played in the in-game bar, you are not
  shown as playing, and the computer may go to sleep. Sleep with a suspended game
  has not been tried, so save before that too.
