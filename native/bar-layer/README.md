# The in-game bar's frame counter

An implicit Vulkan layer that writes the time of each successful
`vkQueuePresentKHR` into `$FERESTRE_BAR_DIR/frames`. It draws nothing. The
reader, and the launcher's side described here, are in
`crates/ferestre-core/src/frames.rs`; the file's layout is at the top of
`frames_layer.c`.

It sees DirectX games (through DXVK and vkd3d-proton) and Vulkan games. It
does not see OpenGL games, WineD3D, or a frame that is generated below it, in
the driver.

## Building and installing

`build.sh OUT` needs a C compiler and the Vulkan headers, and makes a
directory to install whole and private, such as `usr/lib/ferestre/bar-layer`:

```
lib64/libferestre_frames.so
lib32/libferestre_frames.so                              when gcc has -m32
share/vulkan/implicit_layer.d/ferestre_frames_{64,32}.json
```

Do not install it into `/usr/share/vulkan`: then every Vulkan program would
read its manifest. The libraries link only libc.

## How a launch enables it

`launch.rs` removes `VK_LAYER_PATH`, `VK_INSTANCE_LAYERS` and
`VK_LOADER_LAYERS_ENABLE`. Those are for explicit layers and Steam's; this
layer needs none of them. After the plan is complete, and only when
`frames::allowed` says so, set what `frames::layer_environment` returns:

| Variable | Value |
|---|---|
| `FERESTRE_BAR_FRAMES` | `1`; the manifest's `enable_environment`. Without it the loader does not open the library |
| `XDG_DATA_DIRS` | what the game would have had, or `/usr/local/share:/usr/share` if unset, then `OUT/share` |
| `VK_IMPLICIT_LAYER_PATH` | only if the player set it: their value, then `OUT/share/vulkan/implicit_layer.d` |

Every loader searches `XDG_DATA_DIRS`. `VK_ADD_IMPLICIT_LAYER_PATH` would do
the same, but older loaders do not know it, and using both would list the
layer twice. The directory is last, so the player's and the system's layers
are found first and unchanged.

- A player's `VK_LOADER_LAYERS_DISABLE` that covers this layer wins, and so
  does `DISABLE_FERESTRE_BAR_FRAMES=1`. The bar then has no frame rate.
- A loader from before `library_arch` tries both libraries, logs "wrong ELF
  class" for one, and goes on with the other.
- Only the game may get `FERESTRE_BAR_FRAMES`, not a program that shows the
  game's picture in a window of its own. Such a window is as large as the
  game's or larger, so its rate would be shown. `scripts/game-session.py`
  keeps the variable from the Gamescope it starts; it leaves it
  `FERESTRE_BAR_DIR`, by which the bar knows whose window that is. A wrapper
  the player adds that presents through Vulkan needs the same.
- The game's child processes inherit the variables. The reader reports the
  pid of the process it measures, so that the bar can check it.

## The file

- Make it with `frames::create` before the game starts: the layer looks for it
  when a Vulkan instance is created. Without a valid one it hooks nothing.
- Never truncate it while a game may be running. The layer has it mapped, and
  the next frame would kill the game with SIGBUS. Deleting it is safe.
- One window at a time is counted. When it is destroyed, the next to present
  gets the file. Otherwise another takes over
  - with 10 frames within a second, if it is larger, or if the owner is down
    to fewer than 5 in the last second;
  - with any frame, once the owner has been silent for 2 seconds.

  So a large store window that hardly presents does not hide the game's rate.
  A larger window that animates all the time beside the game does: the pid in
  the reading tells the bar whose rate it is. A game that runs below 10 FPS
  from the start does not get the file from another window that is still
  presenting.
- The owner is kept in the reserved bytes 24 to 31, which nothing else may use.

## Anti-cheat

Never load it into a game with anti-cheat files. It is a foreign library
between the game and the graphics driver, which is also what a cheat's overlay
looks like, and the player's account is at stake. No anti-cheat has been
tested with it. `frames::allowed` refuses a game when any of these holds:

- `anticheat::detect` finds an anti-cheat's files;
- `anticheat::needed` is true for a Proton anti-cheat runtime, which also
  knows the names of anti-cheat launchers such as `Game_BE.exe`;
- the recipe or the player asks for `FERESTRE_EAC_LINUX_LIBRARY`. Ask before
  the launch replaces that request, or drops it when the download fails;
- the game folder, or the folder of the executable, cannot be read.

For the launcher:

- Leave out all the variables above for such a game, not only the file. An
  unused layer is still a loaded library.
- Only the game folder and the folder of its executable are read. An
  anti-cheat kept elsewhere, or downloaded by the game later, is not found, so
  a recipe should be able to switch the layer off too.
