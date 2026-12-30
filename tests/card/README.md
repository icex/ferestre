# Trial: a program goes on with a new card file

A suspended game that survives a reboot needs all that it had on the graphics card
in a file, and built again on a card file that the kernel has never seen. That is
`ferestre_vram::whole`: `take` writes the state of programs that stand still to whoever keeps it, and
`build` makes it again, in the same processes or in others with the same memory. Two things use it:

- `card_anew` (`crates/ferestre-vram/examples`, `src/anew.rs`, feature `faults`), for tests only, does it to
  a running program: it closes the program's card file and opens a new one. The program stays in memory.
- `ferestre-room` (`crates/ferestre-room/src/card.rs`, where that crate is) keeps it with the program's processes and memory in
  one encrypted file. `in-room.sh` does that to a program, ends all of it, and brings it back from the file.

| File | What it is |
|---|---|
| `card-state.c`, `mix.s` | state on an RX 9000 through the kernel's calls alone; `--cpu` gives the hashes that must come out |
| `vk-state.c`, `vk-*` | a Vulkan program: the same work on two queues with sparse buffers, and with `--draw` 4 samples, depth, mipmaps, a query, commands written once, and new pipelines and buffers on the way |
| `frames11.cpp`, `frames12.cpp`, `frames.h`, `in-wine.sh` | Direct3D 11 and 12 without a window; each frame comes out of the last one and is compared with the processor's |
| `../../native/card-notes` | loaded into the programs from their start: notes what the kernel tells nobody later, and keeps the limits of waits right. `build.sh OUT test` tests it without a card |
| `in-desktop.sh` | a private KWin or mutter that nobody sees, for programs with a window. `in-wine.sh` with `IN_WINDOW=1` shows each frame there as well |
| `lets-go.py` | asks such a program to let go of its window, and looks whether the desktop gives its pictures back. Stops and changes nothing, so any card will do |
| `kernel-files.c` | what is taken for granted about files of buffers and syncobjs, asked of a real kernel. No work for the card, so any will do |
| `in-room.sh` | runs a program in a room, keeps it in a file, sees that its processes are gone, and brings it back |
| `in-room-damaged.sh` | many bad copies of one save: cut, changed, with another key, for another kernel or firmware |
| `card-fake.c`, `card-info.py` | a stand-in for the driver of Linux 7.4, also for Mesa's own driver above it. It refuses what the kernel refuses: see its head |
| `parked.c` | needs a real kernel but gives no card any work, so any card will do: threads that wait in the kernel for work that nobody has submitted yet go on after the new file. An eventfd registered on a syncobj is not told; RADV, Wine, DXVK and vkd3d-proton have none |
| `run-fake.sh`, `run-radv.sh` | the tests with that stand-in, in a container only |
| `trial.sh` | the stages on a real card |
| `kernel-log.sh` | for the two others: what the kernel says of the card, and whether somebody is there |
| `trial-when-away.sh` | waits until nobody is there and no game is, runs what is missing of them, stops when somebody is back, and writes `DIR/RESULT.txt` |

## What a program with RADV remembers of its card file

Read in Mesa 26.3.3 (`src/amd/vulkan/winsys/amdgpu`) and Linux 7.4 (`drivers/gpu/drm`).

| Remembered | Where | How it is put back |
|---|---|---|
| the descriptor (`ws->fd`, a duplicate) | program | the program opens the card, `dup3` onto each old number |
| buffer handles (`bo_handle`) | program | made in order; the kernel gives the lowest free number, fillers go between |
| GPU addresses, access, offsets | program, descriptors, commands | `GEM_VA` at the same address. libdrm chooses addresses in the program |
| CPU addresses (`cpu_map`) | program | mapped again at the same address. The kernel maps a buffer only from its start, so a piece from its middle is mapped from there elsewhere, and moved |
| packing of pictures (metadata) | kernel | `GEM_METADATA` |
| sparse ranges without memory | only the kernel, and in no list | `ferestre-card-notes.so`, then `MAP` with `PRT` for what no buffer covers |
| the zero buffer for sparse reads on RX 9000 | program | is an ordinary buffer with ordinary mappings |
| contexts (`ctx_handle`) | program | lowest free number too, with fillers. Their priority cannot be read back: `ferestre-card-notes.so` |
| memory of its own that it lends to the card (`GEM_USERPTR`) | only the kernel: the address is told to nobody | `ferestre-card-notes.so`, and the program itself lends it again |
| the limit of a wait | program, on the computer's clock: the driver knows no time namespaces, and a program that came back has a clock of its own | the library moves each limit, and the tool those of threads that wait at that moment |
| number of the last work (`last_submission`) | program | nothing: only `RADV_DEBUG=hang` waits with it, and each submission sets it again |
| user fence memory (`fence_bo`) | buffer | comes back as content. RADV never reads it |
| semaphores, `queue_syncobj` | program | lowest free number, signalled, empty, or at the same point |
| `vm_timeline_syncobj` and its number | program | a syncobj like the others, at the same point |

So Mesa needs no change for this. Programs that compare the user fence with the
number of new work would take it for done too early: for those `--advance` gives rings empty
work until the numbers agree. OpenGL (radeonsi) is thought to be one, which was not checked.

**User queues** change nothing: RADV 26.3 has no code for them and uses the kernel's
queues either way. Their doorbell buffers are refused.

## What a window leaves behind

Seen with two real games on KWin 6.8.4, and read in Mesa 26.3.3 (`src/vulkan/wsi`), Linux 7.4 and Wine.
Wine closes its connection and answers `VK_ERROR_OUT_OF_DATE_KHR`, but the old swapchain is there until
the game destroys it, which it can only do once it goes on. So these are open when it is kept:

| Left | Before | Now |
|---|---|---|
| a file of each picture (`/dmabuf:`) | refused | kept: closed with the card, given out anew from the new buffer at the same number |
| two files of syncobjs for each picture (acquire and release) | refused | kept the same way. The kernel tells nothing about them, so `ferestre-card-notes.so` has a descriptor of its own for each, and `kcmp` says which are the same file |
| a second number for each of these syncobjs | refused | both numbers are made for one syncobj |
| what the desktop has of these pictures | refused | the game waits up to 5 s for the desktop to give all back, and is refused otherwise |
| pictures in `/dev/udmabuf`, and a sync file, of lavapipe | refused | refused, but not there any more: the room leaves that driver out |
| the desktop's table of formats, mapped | kept | kept: it is a file in memory |
| numbers for the screen (KMS), user queues | none | none; RADV has no user queues |

That a picture is the game's alone is counted, not assumed: `fdinfo` of a buffer's file says how many have it.
The buffer itself, each card file with a number for it, and each descriptor count one. It must come out as
the game's own. Of a syncobj the kernel counts nothing. One that the game got from somebody else is
refused; one that it gave away is only used by a desktop that it has no connection to any more. A picture
that came from another program, or one that two processes have, is refused too.

KWin has the last picture of a closed window until it draws something else. On a desktop where nothing
at all moves, that would refuse a game; Ferestre's own window over it, or a clock, is enough.

With explicit sync, Mesa waits in the kernel for the desktop to be done with a picture. Without a
desktop a program that waits with no limit would do so for ever, so Wine's `win32u` has to wait in short
steps. That is a change in the runtime.

Refused, with the reason: buffers, syncobjs and card files that another program has too, work that does not end, video, user queues, a
program without the library, and on the way back another kernel, card, firmware or Mesa.
**Tried while the program can still go on** (`take`), as the kernel can refuse later what it once allowed, and a program that has
ended cannot come back then: on a card file of our own a buffer of each kind, each access, a sparse range, syncobjs and
a context of each priority; in the program one mapping of each kind, as many calls as `build` will make, and all of the
memory that it has lent. A buffer that is closed but still mapped is refused too: the kernel does not list it any more.
If the card refuses something all the same, the save stays on the disk.

Not solved: the card's clock, which starts again at 0 after a reboot.

## Without a card

In a container with `--cap-add SYS_PTRACE --mount type=tmpfs,destination=/dev/dri,tmpfs-size=6g`:

```sh
cargo build --release -p ferestre-vram --features faults --example card_anew  # into OUT
tests/card/build.sh OUT LINUX/include/uapi MESA/include
tests/card/build-windows.sh OUT                    # with mingw-w64
tests/card/run-fake.sh OUT DIR                     # the stand-in computes: hashes must agree
FAULTS=1 MANY=20000 tests/card/run-fake.sh OUT DIR   # also with each kind of failure, and as many buffers as a large game
tests/card/run-radv.sh OUT DIR ANSWERS ICD.json [RUNTIME/files PREFIX]
```

`run-fake.sh` also has a card with less memory than the program has buffers for it (`CARD_FAKE_VRAM` and `CARD_FAKE_GTT`,
in MB, for `card-fake`): the program is moved all the same, and one that could never come back is refused before it loses anything.

`ANSWERS` comes from `card-info.py`, which asks a real card what it is and changes nothing.
In `run-radv.sh` nothing is drawn: it shows that each call of the driver is still a right one.
What a real card does with caches, packed pictures, page tables and its firmware, only a
real card shows.

## On a card

A mistake can reset the card and end the desktop with all that is open. Only with the
person's consent for that time, and with their work saved. `trial.sh DIR STAGE...` refuses while
the screen is unlocked (unless `DIR/AGREED` is there), takes `/var/tmp/card.lock`, and wants 3 GB of the card, 8 GB of
memory and 10 GB of the disk free.

| Stage | What is new in it | Worst that is expected |
|---|---|---|
| `look` | reads versions and the log | nothing |
| `raw-plain` | our own shader and commands, 1 MB first | a ring stands still and is reset |
| `raw-look` | the program is stopped, looked at, copied out | the program ends |
| `raw-once` | the first new card file | a page fault, a reset |
| `raw-many` | 4 runs, 3 random moments each | the same |
| `raw-numbers` | programs that wait with fence numbers | the program ends |
| `vk-plain` | Vulkan without the tool, twice | nothing |
| `vk-compute`, `vk-draw`, `vk-many` | RADV goes on: sparse, then packed pictures | page fault, reset |
| `d3d11-plain`, `d3d12-plain` | Wine without the tool, twice | nothing |
| `d3d11-anew`, `d3d12-anew` | Wine, DXVK and vkd3d-proton go on | page fault, reset |
| `again` | 20 programs of each kind, other sizes, seeds and moments. Goes on where it was | the same |
| `large` | 580 MB | the same |
| `away-raw`, `away-vk`, `away-d3d11`, `away-d3d12` | the program is kept in a file, all of its processes are ended, and new ones go on; 10 times each. Needs `ferestre-room` and its `criu` in `DIR/out` | the program does not come back; page fault, reset |
| `away-more` | twice in one run, with memory lent to the card, a priority, and waits with a limit while the clock was away; then one with a syncobj of another program, which must be refused, and two with files of their own | the same |
| `away-maps` | threads map buffers, one of them twice, as they are stopped, and (`FILL=1`, which did not reach the program before the second look of 29 December) another program takes the places that the driver had given out | the program sees another buffer's memory |
| `away-faults` | calls for the card fail, on the way out and on the way back. Needs `ferestre-room-faults`, which is built with `--features faults` | something stays that runs or stands still |
| `away-damaged` | bad copies of a save | one of them is taken for a good one |
| `files` | `kernel-files`. Comes after `look` | nothing |
| `screen` | Direct3D with a window on a private desktop: only draws, and lets go 5 times | nothing |
| `away-window` | pictures and syncobjs that another program had are kept; refused while it has them | page fault, reset |
| `away-screen-d3d11`, `away-screen-d3d12` | the whole way of a game but the restart, 5 times each | the same |
| `away-large` | 20,000 buffers more, half of them seen by the processor in pieces of mappings that were taken apart | it takes too long; a piece is of something else |

**Nobody there:** `trial-when-away.sh DIR` runs all of them but `again` and `large`, after 5 minutes with
the screen locked and without any game, running or suspended. `ONLY_LOOK=1` says what it would wait for.
`DIR` needs `out` and `rt` as for `trial.sh`; the runtime's Wine must be able to let go of its window.

A reset of the card ends the desktop, which looks as if somebody were back. So the script also reads the
kernel's log for a stage that it cut short, up to a minute after that, and stops for good if there is
something. It does so too if the computer or the script ended in the middle of a stage.

It stops for good (`DIR/STOPPED`) at: any fault, timeout, reset or error of the
driver in the kernel's log; another hash than the uninterrupted run; a move that failed;
a program that ended badly or did not end in time. It does not run a stage before
the last one was good. Do one stage at a time and read its files. After a page fault, look at
the address first: is it in an empty sparse piece (then the notes are wrong), in a buffer (then
its mapping), or in none? A program with sparse ranges and without the library is refused.

**Result, 28 December 2026** (RX 9070 XT, Linux 7.4.0, Mesa 26.3.3, unchanged): all stages
good without a page fault, timeout or reset. In `again`, 60 programs were moved 260 times
at random moments; each gave the hashes of a run that nothing interrupted. The stop is 0.5 s for 150 MB
and 1.3 s for 580 MB with `--check`, which copies all out twice. Programs were small, without a window, and
stayed in memory: no reboot, and no game.
One thing differed from the stand-in: Linux clears `CPU_ACCESS_REQUIRED` in a new buffer and sets
it when the processor first touches it, so buffers are compared without that flag.

**Result, 29 December 2026** (the same computer): the `away-...` stages, 10 runs of each kind
in each of three rounds (two of `away-raw`), from the second with two stops in each D3D run. 110 runs with 150 stops: each came back, with the
hashes of an uninterrupted run, and no line in the kernel's log. It stands still for 0.7 to 1.1 s to be
kept (140 to 280 MB) and is back after 0.4 to 0.8 s. A damaged file is refused, and a
program that was killed while it brought one back left the file whole. The kernel, Mesa and the card stayed the
same all the time: no reboot, and no game.
A second look, on the same day and computer, tried to break it. Found and repaired: a thread that was about to
map a buffer that was mapped already got another buffer's memory after it came back (hidden before, as
the driver gives out the same places again until another program uses the card), and the notes library
could lose a shared syncobj when threads gave numbers back. After that: 20 runs of each of the four kinds with
160 stops in new sizes and at new moments, half of them beside a second program, and `away-maps`, `away-faults` and
`away-damaged`, all with the right hashes and no line in the kernel's log.
A program whose threads do nothing but map buffers is refused, as no moment is good.
Open: a large D3D12 program of 1160 frames is not repeatable by itself. Now and then up to about 170 pixels are
off by 1 to 4 of 255 for 4 to 10 frames, and then right again. One such spot came in 3 of 72 runs that were moved and in
none of 155 that were not, other spots in both. A lost state would not heal, but the cause is not known.

**Result, night of 30 December 2026** (the same card, Linux 7.4.0), `trial-when-away.sh`: 27 of 28 stages good, the ones with a window
for the first time: `away-window`, and each kind of Direct3D window 5 times with two stops. Without a window 10 runs of each of the four kinds, those with Direct3D with two stops. No fault in the kernel's log. The last one,
`away-large`, stopped before anything was kept: `card-state` mapped pieces from the middle of a buffer, which the kernel refuses and the stand-in did not.
Real programs have such pieces, from mappings that they took apart, and `build` mapped them in the same wrong way: a game with one would have
been kept and lost. Now `card-state` takes its mappings apart as they do, the stand-in is as strict as the kernel, and
`build` moves the pieces. **All stages have to run again** with that, `away-large` for the first time.

**Without an AMD card, 29 December 2026:** with the stand-in a program with 3 pictures is kept after its
desktop gave them back, also 60 times at random moments, and refused before that, or if the desktop
keeps one. 20,000 buffers are kept in one go. On an Intel card, KWin 6.8 and mutter 51 gave all
pictures of Direct3D 11 and 12 windows back within 0.5 s, 10 times for each of the four, with another
window beside it. Alone, KWin had the last picture for more than 10 s. With software
drawing, Direct3D 11 and 12 windows on KWin were kept, ended and brought back 20 times in 10 runs.

If a stage cannot be made to work, the second way is a Vulkan library in Wine that
destroys all of Mesa's objects and makes them again. It was shown with software rendering,
survives another Mesa version, and costs far more work.
