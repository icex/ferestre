# Desktop integration

Ferestre follows the desktop's GTK window-button layout automatically. KDE's
GTK integration and GNOME expose the preference through `gtk-decoration-layout`.
The controls stay at the outside edges of the window, follow the visible page
on narrow screens, and disappear in fullscreen.

Games detect the current KDE or GNOME Wayland display when they start. Detection
reads the active mode and HDR setting; it never changes the monitor configuration.
HDR-capable displays running in SDR are treated as SDR.

- Automatic launches use XWayland on a Wayland desktop. A complete native
  Wayland driver and an HDR monitor do not establish that a game works with
  that driver. Inherited global Proton Wayland/HDR flags are disabled for the
  compatibility launch only; desktop settings and Proton settings files stay
  unchanged.
  Tested recipes can opt into native Wayland with
  `FERESTRE_NATIVE_WAYLAND=1` in `[launch.env]`. Forza Horizon 6 retains its
  verified native HDR path this way. To test another game deliberately, set
  `FERESTRE_NATIVE_WAYLAND=1` for its launch. That opt-in still requires a
  complete driver and a suitable desktop. HDR defaults apply only to a native
  or explicitly selected Gamescope path, and HDR opt-outs remain effective.
  Older Proton launchers get driver overrides for that launch only; Xalia and
  the X11 fullscreen hack are disabled for native Wayland. Prefix graphics
  preferences are not rewritten.
  On scaled desktops, automatic native Wayland also requires the runtime's
  fractional-scaling protocol support. Older drivers can enlarge and crop a
  game's child rendering window; those runtimes keep the existing display path.
  Runtime builds verify both drivers and both default-prefix templates before
  packaging, and fail if the SDK cannot compile the native Wayland driver.
  Wine also exposes 3840x2160 and scaled ultrawide modes (3440x1440,
  3840x1080 and 5120x1440) when they fit the monitor. This allows practical
  rendering resolutions on an 8K ultrawide display. Runtime CI exercises the
  public Windows display API against a private headless output.
- With **Keep suspended games after a restart** on, a game gets a native Wayland window
  without automatic HDR, unless its own settings choose a display path: see
  [Suspend games](SUSPEND-GAMES.md#after-a-restart).
- Gamescope remains an experimental, explicit choice with `FERESTRE_GAMESCOPE=1`.
  Retail Forza testing found unusable scaling/progression in that path. An
  existing Gamescope session is never nested again.
- A full-screen game whose resolution has another shape than the screen keeps
  its shape: a 16:9 resolution on a 32:9 or 21:9 screen, or 4:3 on 16:9, is
  shown in the middle, as large as fits, with black bars. This holds for
  XWayland, native Wayland and Gamescope, whether the game changes the
  resolution or draws a smaller picture into a window that covers the screen,
  and the pointer follows the picture. `FERESTRE_STRETCH=1` turns this off and
  stretches the second kind as before. All of this needs a Ferestre runtime
  with the change in Wine, DXVK and vkd3d-proton. With other runtimes, and for
  games on OpenGL or native Vulkan that stretch the picture themselves, choose
  a resolution under **Fullscreen scaling**: Gamescope then shows the game a
  screen of that shape. It has to fit the screen. With Native Wayland on, also
  choose **Use Gamescope**; the size is not used otherwise, and the launch log
  says so. A resolution within 2 % of the screen's shape fills the screen.
- Within an explicitly selected native display path, environment settings and
  Proton's `user_settings.py` are respected.
  `PROTON_ENABLE_HDR=0` or `DXVK_HDR=0` disables automatic HDR. A recipe can set
  `FERESTRE_GAMESCOPE=0` to decline the compositor fallback, or
  `FERESTRE_DESKTOP_INTEGRATION=0` to retain the legacy display path.
- Ferestre requests the performance profile for every launch except games the
  Epic Games Launcher starts, independently of the display settings. It uses CachyOS's `game-performance` when available,
  otherwise `powerprofilesctl`, with GameMode as a fallback for games Ferestre
  starts directly. The profile helper runs beside the game to preserve
  inherited descriptors for licensed images. For Steam-managed games, the
  hold follows Steam's per-title launch supervisor without editing Steam
  launch options. If no supervisor appears, the startup hold expires.
- Optional helpers that cannot start do not prevent the original launch path.
  The launch log records the selected display/performance path.
- Each of these settings is also a switch or menu in the game's **More actions →
  Edit launch settings**, under Display and performance (Native Wayland,
  Gamescope, Fullscreen scaling, Stretch to the whole screen, Automatic HDR,
  Desktop integration). **Reset to defaults** there returns the game to the settings
  Ferestre ships for it.

The runtime's `graphics.xrandr-desktop-refresh` capability corrects a specific
XWayland limitation: its 32-bit synthetic pixel clock can clamp an ultrawide
7680×2160 display at 240 Hz to approximately 158 Hz. The launcher passes the
actual compositor mode, and the Wine correction applies only to a matching
resolution with that clamped clock. Other display modes keep their reported
rates. Older runtimes need this runtime update for the correction.

GPU memory budgets are not overridden. A game's available DXGI budget can be
smaller than the GPU's physical VRAM because the driver accounts for other
allocations and memory pressure.

## A game's icon in the taskbar

On KDE Plasma each game that Ferestre starts has its own entry in the taskbar, with its name.
It shows the icon of the game's window. If the window has none, it shows the picture that
Ferestre has of the game: its icon, or the middle of its cover. That takes a few seconds the first
time. A suspended game keeps its icon, and one that you pin to the taskbar starts from there.

For this Ferestre writes `io.github.icex.ferestre.game.<ID>.desktop` in
`~/.local/share/applications` when a game starts, and its picture and what it notes of the games in
`~/.local/share/ferestre/taskbar`. No menu and no search shows these entries. They go when the
game is removed from Ferestre, and with `--uninstall`. An entry that you made yourself for the
game's program is used instead, and is never changed. A `BAMF_DESKTOP_FILE_HINT` in the game's launch
settings also goes first.

Games that Steam or the Epic Games Launcher starts, and the Flatpak, are left as they are. So is
GNOME, which shows a general icon for a game without a menu entry of its own.

## After a game

When a game's window closes or the game is suspended while you are in it, Ferestre's
window comes to the front, with the focus on the game's card if that is in view. So
you can go on with the controller. It does not matter how the game ended: closed,
stopped from the bar, or crashed. After a closed window Ferestre first waits a
second and a half, in case the game opens another one, as a launcher does. What the
game's launch does later changes nothing any more.

The window stays where it is

- if you were in another program, and the game was behind it or minimised;
- if another game takes its place, or is in front then;
- if the game has another window, or opens one in that time;
- if you went on to another program meanwhile.

If Ferestre's window was right behind the game, you are in it at once, and only the
focus goes to the game's card. It stays where it is if you have pressed something
already, and in a dialog or a text field.

A game that takes longer to open its next window has Ferestre in front until then. If
its launcher ends first and you leave the game for another program, Ferestre no
longer knows it when you come back to it.

A window that is not open is not opened. The end of a game that you started from a
terminal, Steam or another launcher does not bring it to the front. Suspending one
does.

This needs KDE Plasma on Wayland: while a game runs, a small script in KWin tells
Ferestre which program has the focus, and nothing of that is kept. On GNOME, other
desktops and in Steam's Gaming Mode the window stays where it is. On Plasma with
X11 it has not been tried.
