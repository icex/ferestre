# Suspend games

You can put a game aside in the middle of it, play another or do something else,
and go on later where you were. This is experimental and off until you turn it
on in **Settings → Suspend games (experimental)**. It counts for games started
after that. While it is on, choosing another game suspends the one that runs.

> **Save first.** This is like Quick Resume on an Xbox, but a suspended game is
> lost at a restart, shutdown or sign-out, which an Xbox's is not. You are
> [warned first](#before-a-shutdown). It can also be lost when memory runs out.
> Closing Ferestre [can keep it](#when-you-close-ferestre), and a second setting
> [keeps some games over a restart](#after-a-restart).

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

Every suspended game is in the sidebar's **Recently played**, with a pause sign on its
picture, and in the bar's **Games**, however long ago it was played.

To go on, choose **Resume** on its card, bring its window back from the taskbar,
or run `ferestre resume GAME`. `ferestre suspended` lists the suspended games.
**Resume** first [reads its memory back](#where-the-memory-goes), so a big game can
take some seconds to appear. From the taskbar it goes on as soon as its graphics are back,
but may stutter.
Closing its window from the taskbar works too: after a few seconds the game wakes
and closes, as it does when it runs.

Up to five games can be suspended at a time. **Settings → Suspended games at a time**
changes that, from 1 to 10. If you choose fewer than are suspended now, they stay
suspended, but no other game can be until enough of them are resumed or ended.

Of two games that both run, the one that you leave is suspended too, when you choose
the other one in the bar or press **Return to game**. If it cannot be, both go on.

### When you close Ferestre

If games are suspended, Ferestre names them and asks:

- **Keep suspended** closes Ferestre and leaves the games as they are. Open it again, also a
  newer version, and they are there to resume. This is what Enter, and **A** on a controller,
  choose.
- **Close games** ends them. What they have not saved is lost. To save first, cancel and
  resume them. If some of them are [on the disk too](#after-a-restart), the question names
  those: they can be resumed from there, and the others are lost.
- **Keep on the disk only** is there instead if all of them are. It frees their memory, and
  nothing is lost: they are resumed from the disk, which takes longer.
- **Cancel** leaves Ferestre open.

If a game is just being suspended, that is finished before it asks. A change to another
game is given up: the first one goes on, and the other one is not started. The question
changes with the games, and goes away with the last one. A game that runs goes on when
Ferestre closes, as always.

While Ferestre is closed, a small part of it stays for each suspended game, and ends with
the game. You are still [warned before a shutdown](#before-a-shutdown). You can also use
`ferestre resume GAME` and `ferestre end GAME` in a terminal.

They also stay suspended, without a question, if Ferestre crashes or is killed. Before an
update of Ferestre from its own window, resume and close them: it does not update while
a game runs or is suspended.

Games that an older Ferestre suspended do not have all of this. Its window ends them
when you close it, and stopping its service in a system monitor ends them too.

If the running game is not suspended, because its window came back for example, it
goes on, the other one is not started, and Ferestre says why. It also goes on if you
press **Cancel** when Ferestre's window asks about memory, or if nothing starts for
another reason that the window knows. For a game that [cannot be
suspended](#which-games-cannot), or with as many suspended as you allow, the bar asks as
it does without this setting: keep playing, or close the game. Ferestre's window starts
the other one beside a game that cannot. With as many suspended as you allow it starts
none, but one of them that you resume there changes places with the game that runs. The
first game also goes on if the bar cannot open Ferestre's window.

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

### Its picture meanwhile

A game that fills its screen does not make way for the desktop at once. Its last
picture stays where it was, steps back a little and shows the game's name until the
game is suspended. The same picture is there when it comes back, until the game has
drawn a new one. From one game to the next there is no desktop between them: a game
that was not suspended shows its artwork, or its name, until its window draws.

- **Settings → Keep the game's picture on the screen** turns that off. It is on
  unless you do.
- **Escape**, a click, or **B** on a controller, hides it after three seconds. The game
  is suspended or comes back all the same. Whatever else you type meanwhile goes nowhere.
- Once a game that starts or comes back has its window, the keyboard is the game's, also
  for the second or so until the picture is gone. **Escape** goes to the game then; a
  click and **B** still hide the picture.
- A game that comes back to a black screen is seen after a second, and a new one that
  stays black after ten.
- A game in a window among others has none, and neither has one that you were not in.
- There is no progress bar: Ferestre does not know how long it will take.
- It stays for as long as the game's memory is written or read, also for a big game on a
  slow disk. If a suspend or a resume fails, or what does it crashes, it goes at once. If
  that hangs, it goes after some minutes, or when you hide it.
- If the game [cannot go on](#when-a-game-cannot-go-on) and is started again, it stays until
  the new start shows, or goes if that fails.
- The picture is kept until the game goes on or ends, in the [folder for suspended
  games](#where-suspended-games-go), and otherwise in the login's own folder in memory
  (`$XDG_RUNTIME_DIR`), so with memory only it is on no disk. Only you can read it, but
  unlike the rest of the game it is not encrypted. It takes 33 MB for a 4K screen. If the
  computer crashes, or something was killed before it could remove one, the next Ferestre
  does, or for a folder of your own choice the next suspend.
- KWin makes the picture. If it says no, the game's artwork is shown. In HDR its
  colours may differ from the game's; that has not been tried.

## Linux games

A local game whose [wrapper](../titles/SCHEMA.md) starts a Linux program instead of Wine, also in a
sandbox of its own (bubblewrap), is suspended, resumed and ended like the others. This is
different:

- **Its memory goes where that of other games goes**, [normal](#where-the-memory-goes) and
  [graphics memory](#graphics-memory). But a Linux program can do things with its memory that no Windows game
  does, so Ferestre looks at more before it moves any. In doubt the memory stays, the game is suspended all the
  same, and `ferestre suspended` says why. All of it stays if the game has the system read files for it in a
  special way (io_uring), or is not allowed to make the calls that Ferestre needs of it. The graphics memory
  stays if the game does not use Mesa's graphics driver. The normal memory stays if the
  game has something open that Ferestre does not know. So far this was tried only
  with a stand-in for a game and for the graphics card, not with a real Linux game.
- **A game that ran before you updated Ferestre** keeps its memory where it is until you start it again.
- **What the game is** Ferestre tells by its window: of the launch's programs that have one, the
  biggest that is no browser, message or crash report. With a window of another program beside
  it, it is not suspended: close that first. Without any window it is taken to be starting for two
  minutes. After that Ferestre says that it cannot tell what the game is, and lets it run.
- **Stop**, and **Resume and close it**, close its window as the button on it does, and give it the same
  time to save as other games. Then what is left of the launch is ended, but not
  a browser or another program with a window of its own, unless it runs in the game's sandbox.
- What serves the game in its launch stands still with it: a program that passes it the controllers or the
  sound, for example. The desktop and the sound of other programs do not wait for it. What was pressed
  meanwhile may be dropped, and if a button was held as the game was suspended, it may need another
  press. That has not been tried with a controller.
- What its wrapper asked for, such as a performance profile or that the computer stays awake, can stay
  so while it is suspended.
- To the game the pause is one jump of its clock. If it, or something that watches over it, takes that for
  a hang, it may end itself. Ferestre cannot know that before.
- With an X11 window in a sandbox that has process numbers of its own, KWin may not know whose the
  window is. The game is not suspended then.

## When a game cannot go on

Now and then a suspended game can never go on. Ferestre then ends what is left of it,
drops what was saved, which frees the room it took, and starts the game again by itself,
as you last started it. You are told once: "GAME could not be resumed, so it was started
again. Progress since its last save is lost.", and why:

| Why | How Ferestre knows |
|---|---|
| What was saved is damaged, or can no longer be read | each piece is sealed as it is written, and does not open if a byte is different |
| The game, or a part of it, was ended while suspended | one of its processes is gone |
| The part of Ferestre that kept its memory was ended | the memory went with it |
| The graphics card does not take its memory back | the driver says so: too little room is not that |
| It crashed as it went on | it ended the way crashed programs do within 15 seconds after you resumed it, with its window still open |
| It does nothing any more | see below |

It does not matter how you resumed it: in the window, in the bar, by playing another game,
with a command or from the taskbar. Another game that was suspended for it stays
suspended. If the game cannot be started again either, because it was removed for example,
you are told that instead, and it is not tried a second time. In Ferestre's window the other
game then goes on.

**A game that is only slow, or waits for you, is never ended without asking.** Ferestre
looks until the game draws again. It is taken for hung only if all of this is so: it drew all
the time before it was suspended, it has not since, it is the window you are in, for 30
seconds none of its programs has used the processor or read from a disk, and then none of its
windows answers when it is asked whether it still hears. What Wine's own programs do is not
counted. If a window answers, or cannot be asked, as with Wayland, if the game is busy but has
drawn nothing for a minute, or if nobody counts its pictures, you are asked: **Wait** or
**Start again**. Its pictures are counted only while the [in-game bar](IN-GAME-BAR.md) is on.
Before it is started again it is asked to close, and has 15 seconds to save, as with Stop.

It is not started again

- if you ended it, stopped it or closed it, also as you closed Ferestre;
- if it ends just after it was resumed, but not the way crashed programs do, or after its
  window had closed: Ferestre only says so. It cannot tell this from you closing it, and many
  games end with an error code then;
- if it ends while nobody resumes it, when memory runs out for example: you are told, and
  start it yourself;
- if you brought it back from the taskbar and it crashes or hangs then, as it may just have
  been closed there. What was damaged or ended before is seen to there too;
- after a restart, shutdown or sign-out, unless it was [kept on the
  disk](#when-it-does-not-go-on).

## Where suspended games go

**Settings → Suspended games go to** has two choices:

- **A disk.** What a suspended game has in the computer's memory and on the graphics card is
  written to a disk, encrypted, which leaves the most room for the next game. [Some
  stays](#where-the-memory-goes), and with some games and graphics cards all of it. **Folder for suspended games** says where, on what kind of
  drive that is and how much is free there. **Choose…** takes another folder, on any drive,
  and **Use the default** goes back.
- **Memory only.** Nothing is written to a disk, so nothing wears out and nothing of the game
  is left there. The game stays in memory, so there is less room for the next one, and its
  graphics memory stays on the card. With compressed memory (zram) as the only swap the game
  is still compressed, as that is in memory too. Where any of the swap is on a disk Ferestre
  leaves it alone, also beside zram: the system may put part of the game there. The system itself may still swap a game out if memory runs short, as it does with
  any program.

If you choose nothing, it is a folder on an NVMe drive: Ferestre's own
(`~/.local/state/ferestre/game-scopes`) if it is on one, else your games folder, else one on
another NVMe drive that you can write to. **Without an NVMe drive it is memory only.** You can
choose a disk there all the same.

Settings warns about any drive that is not NVMe:

| Drive | What it means |
|---|---|
| SATA SSD | suspending and resuming a big game takes several times as long, and wears the SSD a little |
| Hard disk | a big game may need a minute each way, and what the disk is too slow for stays in memory and on the graphics card |
| USB drive | may be slow, and if it is unplugged while a game is suspended, the game is lost |
| SD card, built-in flash memory (eMMC) | slow, and wears out sooner |
| Network drive | slow, and if the connection breaks while a game is suspended, the game is lost |
| Unknown, such as in a virtual machine or on ZFS | may be any of these |

Of several drives, as with RAID or btrfs, the slowest counts. A folder in memory, such as
`/tmp` on many systems, is refused, and so is one that you cannot write to or whose file system
has no files without a name (NTFS, exFAT, FAT and NFS).

A change counts from the next suspend: a game that is suspended already stays where it is. If the
folder is gone, full (less than 2 GB free) or can only be read when a game is suspended, or its
drive does not answer within 15 seconds, that game stays in memory and Ferestre says so. It never
goes to another disk instead.

**After an update of Ferestre** a game that was already running keeps to the version that it was
started with. What the newer one adds, such as moving its memory, comes when you next start the
game, and Ferestre says so if you suspend it. Resume suspended games with the version that
suspended them, before you go back to an older one.

In a terminal, `ferestre suspend-to` shows all this and other NVMe drives that would do, and
`ferestre suspend-to FOLDER`, `disk`, `ram` or `default` sets it.

## Where the memory goes

Unless you chose memory only, what a game has in the computer's memory goes to an encrypted
file in the [folder for suspended games](#where-suspended-games-go), like its
[graphics memory](#graphics-memory). This stays:

- What the game shares with other programs, the files that it has open, and some special
  pieces, such as those where Windows notes for the game what it has changed.
- All of it for a 32-bit program, one that uses an NVIDIA or Intel card, or an AMD card
  with a Linux older than 6.18, and one that has lent some of its memory to the graphics
  card. There the system does not say which memory the card is using. The same goes where
  the system lets no program hold another one (`kernel.yama.ptrace_scope` is 2 or 3).
- All of it for a [Linux game](#linux-games) that does what Ferestre does not know.
- All of it for a program that has limited what it may ask of the system (seccomp), as that
  could end it. The limit that Proton gives each Windows game is not in the way.
- All of it if the disk has too little room, for 2 GB have to stay free there, or if it
  would need more than 40 seconds. That is known after about two, and given up then. A drive
  that stops answering meanwhile is given up at that limit too, and the game goes on.

A suspended game's page and `ferestre suspended` say how much was freed, how much
of it is on the disk, as empty memory is not written, how much stays in memory and how much is swapped. The command also says why nothing went, if so. The
game is suspended all the same.

What stays is left to the system's swap, wherever that is, as Settings says. With memory only
that is so for all of it, but only if the swap is compressed memory:

- **Compressed memory (zram).** The quickest to come back from, but still in
  memory, so only a part of it becomes free. How much depends on the game: with the
  three below it was between 0.5 and 1 GB, of the 1.3 to 3 GB that each had in memory.
- **A disk.** Frees the most, but coming back takes longer. Unless your swap is
  encrypted, what the game had in memory is written to the disk as it is.
- **Nowhere.** Without swap, or where the system cannot move the memory of one
  program, that part stays in use.

To go on, the game needs all its memory again. If there is too little, it stays suspended
and says how much it needs. Free compressed memory (zram) is not counted as room, because it
takes memory itself. If another program takes the room while the game comes back, that is
stopped, and the game stays suspended too. Close something, or suspend another game, and try
again. Games come back one after the other.

The same goes for a drive that gives errors: the game stays suspended, and you can try again.
That helps only if the system still reads the drive: after an error it may give up on it until
it is connected again or the computer is restarted, and then the game cannot go on. A drive that
does not answer is waited for. A game whose file was damaged on the drive cannot
go on.

Each time, gigabytes are written to the disk: about as much as the game has in memory.
That counts towards what an SSD can take in its life, which is hundreds of times its size.

If Ferestre's own part of the launch crashes or is killed meanwhile, the memory comes back
by itself, once there is room for it and the drive can be read, and the game stays suspended.
With several games that is one after the other, so a later one may wait until an earlier one has
ended. Only one whose file is damaged is ended. That is so only if its
[graphics memory](#graphics-memory) stayed on the card. If you bring the game back just
then, it goes on once it has its memory. In the second or so in which a game gives its
memory back it is lost if the launch crashes.

**Resume** also reads what was swapped back in before the game goes on. In a virtual machine with
8 GB, 5 GB of a stand-in game came back from the disk in about 12 seconds, and it ran
at 60 frames a second at once. Without that it stuttered for about 20 seconds. A busy
disk takes longer. The game goes on after a minute at the latest, or when hardly any
memory is free, and stutters until the rest is back. Meanwhile:

- Its window in the taskbar brings it back without waiting for that.
- **End without saving** ends it at once.
- **Resume and close it** and a stop wait up to 10 seconds for its memory. The time
  that it has to save begins after that. At a sign-out the desktop wakes it at once.
- A second **Resume** waits for the first.
- Other games can be suspended, resumed and ended.
- If Ferestre closes or crashes, the game is still suspended, and can be resumed again.

Ferestre's own part of the launch does all this, because most systems let only a program that
is above the game look into it. Where even that is forbidden (`ptrace_scope` 2 or 3), the
game goes on right away, as from the taskbar, and stutters.

Suspending does not open a game to other programs. Where the system lets no other program
of yours look into a game, it lets none look into a suspended one either.

### When memory is short

If there is not enough free memory, or room on the graphics card, to resume a game, it is
tried again for some seconds. Then the game stays suspended, and you are asked: **Try
again**, or **Start again without it**, which drops what was saved of it. In a terminal the
latter is `ferestre resume --start-again GAME`.

A game stays suspended however little memory is free. If less than 5 GB is left for
another one, Ferestre says so, and its window asks before it starts one: a big game may
stutter then, and the system may end it or a suspended one. What that one had not saved
is lost. If memory runs out while a game runs that can be suspended itself, you are told
once, so that you can save.

Where [graphics memory](#graphics-memory) cannot be moved, what a game has on the graphics
card stays there. The next game may then have to keep its own graphics in the computer's
memory and run slower. Swap cannot make room for graphics, so Ferestre counts what stays
on the card as memory that is not free. What was moved to the disk is not counted.

With 8 GB of memory, suspend one game at a time, save first, and do not count on two
big ones.

### Graphics memory

What a game has on the graphics card goes to the disk too, so that the next game has the
card to itself:

| Graphics card | |
|---|---|
| AMD, RX 5000 or newer, with Linux 6.18 or newer | goes to the disk. Tried only on an RX 9070 XT with Linux 7.4, which was also made to answer as older versions do |
| AMD, older card or older Linux | stays on the card |
| NVIDIA and Intel | stays on the card: only AMD cards can free it for now |
| AMD, for a [Linux game](#linux-games) | goes to the disk by the same rules, with Mesa's driver only |
| Any, where the system lets no program hold another one (`kernel.yama.ptrace_scope` is 2 or 3) | stays on the card |

Where it stays, the next game has less room on the card and may run slower.

Settings says which it is, and a suspended game's page and `ferestre suspended` say how
much was moved or stays. The command also says why it stays. Where it stays, the game is
suspended all the same.

It takes a second, or a few for a big game, and about as long to come back. The game
stands still and its window is away as long as that takes, also when you bring it back
from the taskbar: the window goes away once more, and comes back with the game. If the disk
would need more than 20 seconds, it is given up after about two, and the memory stays on
the card. A game with more than 8 GB there gets longer, up to 35 seconds.

Why it stays is also in the launch's log, with all reasons that were found and how much of
which kind the game has at which GPU addresses, but nothing of its content. Send that with a report.

- It goes to a file in the [folder for suspended games](#where-suspended-games-go), never to
  memory, and needs as much room there as the game has graphics memory, and 2 GB to spare. With
  memory only it stays on the card. The file has no name
  and is gone once the game is back or has ended, also after a crash. It is encrypted, with
  a key that is not written to a file. Each time gigabytes are written, which counts
  towards what an SSD can take in its life.
- Before each move Ferestre tries the way there and back with graphics memory of its own. If
  that fails with this card or version of Linux, the game's memory stays on the card.
- The window's last pictures stay on the card, because the desktop has them too. So does
  what a Gamescope around the game has.
- It also stays for a 32-bit program, one that has had the card decode video since it
  started, one that uses two graphics cards at once, and if there is too little room. A
  32-bit Windows game is fine where Wine itself is 64-bit. With an AMD and an NVIDIA card
  in the computer it stays for each game that has opened the NVIDIA one, even if that only
  looked at it.
- To go on, the game needs its graphics memory again. If another program has filled the
  card, part of it goes to the computer's memory, and the game may be slower. Once there is
  room on the card again, Ferestre has it moved back there bit by bit, so that the game does
  not stand still for it. In a big game that took a quarter of a minute. That is so unless its own
  part of the launch has crashed: then the game can stay slower until you start it again. If
  there is no room at all, the game stays suspended and says so, also when you bring it back from
  the taskbar. Close something and try again. **Stop** cannot have it save then.
- **If Ferestre's own part of the launch crashes or is killed while graphics memory of the
  game is on the disk, the game is lost.** Most systems let nobody else bring it back, so the game is
  ended at once, with what it had not saved, and Ferestre says so. If you were just resuming it,
  it is [started again](#when-a-game-cannot-go-on). Closing or crashing
  Ferestre's window is not that. Should everything of Ferestre be killed at the same moment,
  also the small process that waits to end the game (`graphics-keeper`), the game stands
  still until Ferestre is opened again, and is ended then. Only where any program may look into any other
  (`ptrace_scope` 0) can the game still be resumed: from the taskbar its
  window then stands still until Ferestre is opened or `ferestre suspended` is run, and its
  memory does not go to the disk if it is suspended again. Killed in the second in which
  the memory is moved, the game can be lost there too.
- A program that watches the computer for attacks, such as Falco, reports each move, with a
  line in the system's log for each thread of the game and some more, which was up to 161
  for a suspend and a resume of a big game. Ferestre holds the game as a debugger does.

### Before a shutdown

A shutdown, a restart and a sign-out end suspended games, and what they had not saved is
lost. While any game is suspended, Ferestre stands in the way, whether its window is open
or not, however the game was suspended and wherever its memory is: on a disk, in memory
only, or still on its way there or back:

- **On Plasma** a window names the games before anything is closed, and the shutdown waits
  for it. **Resume** beside a game cancels the shutdown and brings that game back, so that you
  can save in it. **Cancel** only cancels.
  - **Save to SSD and continue** is there if a game can be [kept over a
    restart](#after-a-restart) but is not on the disk yet, for example because the disk was full
    when you suspended it. On another kind of drive it says "disk". [More below](#saving-before-a-shutdown).
  - **Close games and continue** ends the games, and what they have not saved is lost. If none
    can be saved, the button is called **Shut down or sign out anyway**.
  - Without an answer the window goes on by itself after two minutes, as Plasma does for
    programs that do not close. It saves what can be saved first.
- **A command in a terminal** such as `systemctl reboot`, and an update that restarts the
  computer by itself, are refused, and the terminal shows which games are suspended. Resume
  and save, or end them with `ferestre end GAME`, then try again. `systemctl reboot -i`
  does it at once, but wants an administrator's password, with a newer systemd even from
  root. `sudo systemctl reboot --force` goes past every program. With systemd older than
  257 (Ubuntu 24.04 has 255), what you run yourself is not refused.
- If the computer shuts down all the same, the games are ended one after the other in the
  seconds that the system leaves for it. They do not save then.

Games that are on the disk already are no reason to ask. If the window comes for another game,
it says how many there are, and that they stay.

A small process of its own does this, `ferestre-gui --shutdown-guard`. It starts when a
game is suspended and ends with the last one. The computer may still go to sleep. With less
than about a tenth left in a battery that is running down, it holds up no command and no
program, only Plasma's window comes.

What it cannot do:

- **The login screen's** Shut down, or that of another user, is refused without a word with
  systemd 257 or newer, as long as you are signed in with a suspended game.
- With the power button held down or the power gone, the games are lost.
- It cannot tell a shutdown from a restart or a sign-out on Plasma, so the window speaks of all
  three, and its buttons say "continue".

On other desktops only games that are [kept over a restart](#after-a-restart) can be
suspended. This is what the same process does there, tried with stand-ins for games:

| Desktop | Shutdown and restart | Sign-out |
|---|---|---|
| GNOME | GNOME's own window lists Ferestre with "2 suspended games lose what is not…", of which it shows only the beginning. After **Cancel** there, Ferestre's window has the games to resume, and saves them if that is possible. Then shut down again. GNOME goes on by itself after a minute. Ferestre is listed only if it was in the applications menu when you signed in | the same |
| Sway and others without a session manager | refused. A menu that calls `systemctl` may not show why, so a notification says it when the game is suspended | not held up, and nothing asks: only that notification warns you. Nothing offers to save them |

### Saving before a shutdown

This is only for games that were started with **Keep suspended games after a restart** on. With
that off, the window says where to turn it on, which counts for games started after that.

- The window says of each game that cannot be saved why. It looks for enough free room first.
- Each game runs for a moment where you do not see it, is written to the disk, and is read back
  from there, with the system's files that it needs. Only then does it count as saved. The shutdown goes on once that is done for all that
  can be saved.
- You see which game it is at and how much is written. Plasma waits for as long as that takes.
  If nothing has moved for a minute, the window says so, and you can go on waiting, close the
  games or cancel.
- **Cancel** cancels the shutdown at once. A save that has begun goes on to its end, and is read back too.
  Until then the game counts as not saved.
- If a game cannot be saved, nothing is closed. The window says why and asks again, and does not
  go on by itself any more. Once you have made room on the disk, say, it offers to save again. If the game could not be suspended again either, it runs, the
  shutdown is cancelled, and a notification says so.
- A command such as `systemctl reboot` is refused while the window is open and while games are being saved. With the power
  gone in the middle of it, that game is lost, as it was only in memory. Those that were saved
  before it are not.

## After a restart

**Settings → Suspend games → Keep suspended games after a restart (experimental)** is off
until you turn it on, and counts for games started after that. A game that you suspend is
then also written to the disk, encrypted. It goes on from memory as before, which deletes
what is on the disk. After a restart, a shutdown, a sign-out or a crash, and when you have
closed Ferestre, it is still in the list with its pause sign. Its page and `ferestre
suspended` say what it can do. Choose **Resume**, or start it as always: it goes on where
it was. What was kept is used up by that, but not before all of the game is back.

> **It has not been tried with a real game yet.** It needs a runtime whose Wine can let go
> of the desktop: with another one the game is suspended as always and lost at a restart,
> and Ferestre says so. Test programs with windows have been through it on KDE Plasma and
> GNOME in virtual machines, where the processor draws. What a game has on an AMD graphics
> card is written down and built again, on other cards not. That has been tried on one, an
> RX 9070 XT, with test programs with and without a window, within one start of the computer.

Such a game has a Wayland window. It lets go of it when it is suspended, and makes a new one
when it goes on, so it can also be suspended on other desktops with Wayland than Plasma.
What was tried is GNOME 51. So with this switch on, games that otherwise run through X11
get Wine's Wayland window:

- If a game has trouble with that, add `FERESTRE_NATIVE_WAYLAND=0` to its launch settings.
  It runs through X11 then, and is lost at a restart.
- HDR does not turn itself on because of it. `FERESTRE_NATIVE_WAYLAND=1` does that, as
  always.
- The in-game bar shows over a Wayland window only on KDE Plasma 6.8 or newer: see [its
  page](IN-GAME-BAR.md). On GNOME such a game is played without the bar.
- A game whose settings show it through Gamescope stays there, for scaling or HDR, and is
  not kept.
- With a runtime that cannot do it, games start and are suspended as if the switch were off.
  Settings says so.

`ferestre suspended` and the game's page say of each suspended game whether it is still
there after a restart, and if not, why.

**End without saving** deletes a game that waits on the disk.

On an AMD card a game is not kept, and says so, if

- the desktop, a recorder or another program still has one of its pictures 5 seconds after its
  window closed, or the game uses pictures of another program;
- it also draws with the processor, by the Vulkan driver lavapipe. Ferestre leaves that
  driver out for games on an AMD card, unless you have chosen the drivers yourself with
  `VK_DRIVER_FILES` or `VK_ICD_FILENAMES`;
- it is a 32-bit Linux program, has had the card decode video, or uses the NVIDIA card too;
- the graphics driver or the system would not let it build again what it has. Ferestre tries one of
  each kind in the game before it ends it, so the game stays as it is then;
- it still sees memory of the card that it has given back;
- the disk has less room than its normal memory and its graphics memory together, and a little more;
- even with nothing else open, this computer would have too little memory to bring it back.

What does not fit on the card when the game is to go on goes to the computer's memory, as it does
while a game runs. If there is too little of that, the game stays on the disk, and Ferestre says how much is
missing: close something and try again.

### When it does not go on

Ferestre looks first whether everything is as the game left it. If anything speaks against
it, what was kept is deleted, which frees the room, and the game starts by itself from its
last save. You are told once that it was started again, and why.

If nothing speaks against it and it fails all the same, as when the program that brings it back is
ended or runs out of memory, it is kept once, and Ferestre asks you to try again. If that fails
too, it is deleted and the game starts from its last save, so no game gets stuck.

Some things pass, so the game is kept and nothing is started. Ferestre says what to do. If
you do not want to wait for that, choose **End without saving**, then start it.

- Too little memory is free just then, or the disk is full.
- A drive is not there: the one with what was kept, with the Wine prefix, or with a folder of
  saved progress that the prefix links to.
- The graphics need the Linux version that it was suspended with.
- The graphics card did not take back what the game had there, for whatever reason. Try again
  after a restart of the computer. If it fails then too, the game starts from its last save.
- The system's service for keys does not answer, or the system does not let a program make a
  private room any more.
- You started it from Steam with Steam's overlay, in a Gamescope session, or without a
  desktop with Wayland. Resume it in Ferestre's window.

If a game that is still in memory has no room to go on, it stays suspended, and what is on
the disk stays too.

| Since it was suspended | |
|---|---|
| Mesa, any other part of the system, or the runtime was updated; Linux too, if the game uses no graphics card | It goes on. Ferestre has kept the files that the game had open or may still need, and shows it those. Of a cache that other programs write to as well, such as Mesa's shaders, it gets a copy of its own |
| Linux or the graphics card's firmware was updated, and the game uses the card | "This Linux version cannot bring the game's graphics back. Start the previous version once." |
| Such a file is gone or damaged, and so is the copy | "A system update replaced files that this suspended game needs, and there is no copy of them." |
| A file of the game is another one, new or gone | "The game has been changed or updated since it was suspended." |
| The same in its Wine prefix, where saved progress and the registry are, or in a folder that a link in the prefix's user folders leads to | "Your saved progress is newer than this suspended game." |
| Ferestre was updated | It goes on, unless the new one keeps games in another way: "Another version of Ferestre suspended this game." |
| Another processor, or one that can do less (a setting of the BIOS, or its microcode) | "This game was suspended with another processor." |
| Another graphics card in place of the one that the game uses. A second one beside it does not matter | "This game was suspended with another graphics card." |
| Another user | "Another user of this computer suspended this game." |
| The power went while it was written, or the disk was full | There is nothing to go on with. The game had not been suspended yet |
| The file is damaged, or its key cannot be opened | "What was kept of this suspended game is damaged." |
| Your controller is not connected | It goes on, but connect it first |
| The game or its prefix was moved | It goes on, and sees the old place |

What counts is what is in the files, not a version number. A file with the same size,
number and times is taken for the same, and any other is read. Of the game's own files over
16 MB only those that it had open are read: another one that has only been copied or
touched counts as changed. exFAT, FAT, NTFS through FUSE and network drives give a file
another number each time that they are connected, so there the size and time are enough.

If the links in a prefix's user folders lead to more than 20,000 files or 4 GB, as to a whole
home folder, the game is not kept, as looking through them would take too long.

A game stands still wherever it is, also in the middle of writing a save file. After a restart
it goes on writing there. If you end it instead, that file may be cut off, as after a crash.

### What it takes

- On the disk about as much as the game's memory, and once for all games the files of the
  runtime and the system that they need, about 1.4 GB. Btrfs and XFS share those with the
  originals. 2 GB have to stay free. It is in the folder that you chose for suspended
  games, or else in `~/.local/state/ferestre/suspended-over-restart`.
- Some seconds in which the game stands still while it is written.
- systemd 256 or newer, which keeps the key, and a system that lets a program make user
  namespaces. The setting turns itself off and says so where that is missing. Ubuntu
  forbids them by default to a program that has no AppArmor profile.
- `ferestre-room` and CRIU, which come with the AppImage and the release archive, not with
  the AUR package.

Every save has a key of its own, which only your user on this computer can open, and which
is deleted when the save is used. The game's memory cannot be read without it, but a program
that runs as you can ask for it, as for everything else of yours. Not encrypted are the
record of the game's files, the copies of the system's and the runtime's, and the game's last
picture, if you have [that](#its-picture-meanwhile) on.

### What is different for such a game

It runs in a room of its own: processes, shared memory and `/tmp` of its own, and a clock
that does not count the time while it was away. The desktop, sound, controllers, the
network and your files are as always.

- 32-bit programs run through Wine's own translation (`PROTON_USE_WOW64=1`), without the
  system's 32-bit libraries, unless the game's settings say otherwise. A game that uses
  those cannot be kept.
- Other programs of yours can look into the game and trace it, also where the system
  otherwise forbids that (`ptrace_scope` 1): the room belongs to you.
- After a restart its connections are gone: sound, the Player's presence and achievements,
  the in-game bar's connection and online play. A game that cannot connect again goes on
  without them. Ferestre cannot tell whether there is newer progress on another computer.
- Windows tells a game that all memory it watches for writes was written once. That is
  safe, but it may have more to do for a moment.
- Left out are games with anti-cheat, those that Steam or Epic starts, and all that
  [cannot be suspended](#which-games-cannot) in the first place.

## Which games cannot

The button is grey then, and says why.

- Games with anti-cheat, which may take the pause for cheating. Ferestre looks for
  it in the game's folder and eight folders deep; one that it does not know is
  not found.
- Minecraft Dungeons II, which ends itself when it goes on after more than about
  a minute, and Age of Empires II: Definitive Edition, which does so after less
  than half a minute.
- Games that Steam or Epic starts, or that run with Steam's overlay.
- Games that run in a separate view of their files, such as Halo Infinite.
- Everything outside of KDE Plasma on Wayland, but for games that are [kept over a
  restart](#after-a-restart).
- A game that was started before you turned the setting on.
- A game that has another program with a window beside it, such as a browser it
  opened. Close that first: it would stop with the game.
- A game that you have asked to close: it is ended if it takes longer than 15
  seconds, and must be able to save until then.
- A game in a Gamescope of your own, from a wrapper, may not. One that Ferestre
  shows through Gamescope, for HDR or scaling, can.

## What to know

- **Online play is disconnected.** The server sees you leave.
- A game may not cope with the time that has passed, and end itself. If it crashes just
  after you resumed it, it is [started again](#when-a-game-cannot-go-on). Pause a game for
  some minutes once, after a save, before you rely on it.
- A game that runs through X11, as most do, can end if a mouse is connected or
  removed while it is suspended.
- While an X11 game is suspended and you play another X11 game, the desktop's X
  server (Xwayland) keeps the mouse movements for the suspended one, and needs more
  memory for it. By our calculation that is about 250 MB for an hour of steady
  movement with a common 1000 Hz mouse, and eight times that with an 8000 Hz one.
  It is free again once you resume or end the game. Ferestre does not count it.
- A program without a window that the game started stands still with it, and you
  are not told.
- Closing Ferestre can keep a suspended game or end it: [it asks](#when-you-close-ferestre).
- Signing out or shutting down ends it too. The desktop asks it to close first and
  wakes it for that, so this takes a few seconds longer, and a game that asks
  whether to save waits for your answer. One that has only an X11 window may be
  ended without being asked. You are [warned before that](#before-a-shutdown).
- The bar leaves a suspended game, as it does one that has ended, with what is
  pinned over it. A Discord call goes on in its small window. Once the game goes
  on, the bar is there again.
- If Ferestre's own part of a launch crashes, the game stays suspended and can
  still be resumed or ended, unless its [graphics memory](#graphics-memory) is on the disk:
  then it is lost on most systems. Xbox features may not work until you start it again.
- Time spent suspended does not count as played in the in-game bar, you are not
  shown as playing, and the computer may go to sleep. Sleep with a suspended game
  has not been tried, so save before that too.

## Tried with real games

Before memory went to a file of Ferestre's: this was with the system's swap alone. On 26 December 2026, off-screen in a private KWin 6.8 session, with an RX 9070,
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
