# Linux dependencies

The [README's quick start](../README.md#1-install-the-system-packages) has one
command per distribution that installs all of these at once. This page explains
what each one is for. `ferestre doctor` checks every one of them and names the
package to install for anything missing. The exceptions are the
[in-game bar](#the-in-game-bar-optional), which Ferestre and every launch do
without, and what plays [trailers](#gstreamer-for-trailers-optional).

## libadwaita and GTK 4 for the window

The Ferestre window (`ferestre-gui`) links the host's libadwaita and GTK 4. It
needs libadwaita 1.5 or newer and GTK 4.10 or newer. The AppImage does not
bundle them, for the same reason it does not bundle WebKitGTK. Without them the
loader refuses the window before it can draw anything. The AppImage then prints
the missing libraries and, where `notify-send` exists, shows them in a desktop
notification. The command line works without the window.

| Distribution | Command |
|---|---|
| Ubuntu 24.04+ / Debian 13+ (and Mint 22+, Pop!_OS, KDE neon) | `sudo apt install libadwaita-1-0 libgtk-4-1` |
| Fedora (and Nobara) | `sudo dnf install libadwaita` |
| Arch (and CachyOS, EndeavourOS, Manjaro) | `sudo pacman -Syu libadwaita` |
| openSUSE Tumbleweed | `sudo zypper install libadwaita-1-0` |
| Fedora Silverblue, Kinoite, Bazzite | `rpm-ostree install libadwaita`, then restart |

libadwaita brings GTK 4, Graphene and Pango with it. Ubuntu 22.04, Linux Mint
21 and Debian 12 ship libadwaita 1.1 or 1.2, which is too old: the window
cannot run there, but the command line can.

`ferestre doctor` reports **window libraries available**. When they are
missing, it lists them with the command for your distribution.

## 32-bit libraries

Ferestre runs both 64-bit and 32-bit Wine. Install your distribution's 32-bit
compatibility libraries before starting a title.

| Distribution | Command |
|---|---|
| Ubuntu / Debian | `sudo dpkg --add-architecture i386 && sudo apt update && sudo apt install libc6:i386 libstdc++6:i386` |
| Fedora | `sudo dnf install glibc.i686 libstdc++.i686` |
| Arch / CachyOS | Enable `[multilib]`, then `sudo pacman -Syu lib32-glibc lib32-gcc-libs` |

Run `ferestre doctor` afterwards. It reports **32-bit Linux loader available**
when Wine can start 32-bit helpers.

## Easy Anti-Cheat and BattlEye

Licensed Xbox packages detected by their Easy Anti-Cheat bootstrapper or
Easy Anti-Cheat directory also need Python 3 and util-linux (`unshare`, `mount`,
`umount`), with unprivileged user and mount namespaces enabled. Ferestre
automatically makes the licensed images available at their installed paths
through private tmpfs mounts for the lifetime of the launch. Protected play on
Proton requires the publisher to enable Linux support for that game build.

On the first launch Ferestre also downloads Valve's Proton Easy Anti-Cheat and
BattlEye runtimes from the same Lutris URLs that Lutris and Heroic use. It keeps
each one only if its SHA-256 matches the pinned value, unpacks it under
`~/.local/state/ferestre/anticheat` (or your state directory), and passes it to
Proton as `PROTON_EAC_RUNTIME` and `PROTON_BATTLEYE_RUNTIME`. A value you set
yourself, or one set by the title's recipe, takes precedence. The Easy
Anti-Cheat runtime is used only when the game ships EAC's Linux library
(`easyanticheat_x64.so`) next to its Windows one.

The Xbox PC build of Gears 5 does not ship that library. Its recipe asks for
it (`FERESTRE_EAC_LINUX_LIBRARY = "pinned"`), so Ferestre downloads a copy,
keeps it only if its SHA-256 matches the pinned value, and stores it under
`~/.local/state/ferestre/anticheat/eac_linux`. During the launch the private
image view shows it in the game's `EasyAntiCheat` directory through a
read-only overlay; the installed package is not changed. To use your own copy
instead, set `FERESTRE_EAC_LINUX_LIBRARY` to its path.

## Neural rendering (optional)

Only for the experimental [neural rendering](NEURAL-RENDERING.md): an AMD
Radeon RX 9000 card with Mesa 26.2 or newer. Ferestre reads the Mesa version
from `vulkaninfo` (the `vulkan-tools` package on Debian, Ubuntu, Fedora and
Arch); without it, it warns that it cannot tell and lets you go on.
Installing the package into a game runs DLSSNR-AMD's own `install.sh`, which
needs `bash` and `python3`.

## WebKitGTK for sign-in

The Xbox client (`xodus-cli`) shows Microsoft's sign-in page in a WebKitGTK
window. A browser cannot stand in for it: the page needs request headers and a
JavaScript bridge back to the client. The client therefore links
`libwebkit2gtk-4.1.so.0`, and through it `libjavascriptcoregtk-4.1.so.0`,
`libsoup-3.0.so.0` and `libgtk-3.so.0`. Without them the system's loader
refuses to start the client for any command, not only sign-in, and the exit
status is 127. The AppImage does not bundle WebKitGTK. Install your
distribution's package:

| Distribution | Command |
|---|---|
| Ubuntu / Debian (and Mint, Pop!_OS, KDE neon) | `sudo apt install libwebkit2gtk-4.1-0` |
| Fedora (and Nobara) | `sudo dnf install webkit2gtk4.1` |
| Arch (and CachyOS, EndeavourOS, Manjaro) | `sudo pacman -S webkit2gtk-4.1` |
| openSUSE | `sudo zypper install libwebkit2gtk-4_1-0` |
| Fedora Silverblue, Kinoite, Bazzite and other rpm-ostree images | `rpm-ostree install webkit2gtk4.1`, then restart |

The package brings the other three libraries with it.

SteamOS keeps its system read-only, and every system update replaces it, so a
package installed into it does not last. Ferestre gives no command there.

`ferestre doctor` reports **Xbox client libraries available** when the client's
libraries resolve. When they do not, it lists the missing ones and the command
for the distribution named in `/etc/os-release`. The window checks the same
thing when it opens. It shows a banner while the client cannot start, and
**Sign in** explains the problem instead of failing. Where PackageKit is
available (KDE Discover and GNOME Software use it), the banner's **Install…**
button installs the package through it, and your desktop asks for your
password. Otherwise the dialog offers the command to copy into a terminal.
An rpm-ostree image is never offered the PackageKit install, because the
package only takes effect after a restart.

Ferestre stays open until an install it started has finished.
Once the library is installed the banner goes away, and an install started
from Sign in carries on signing in. If you install it some other way, from a
terminal or a software centre, the window notices when you come back to it,
press Refresh, or press Sign in or the banner's button.

## Video playback with current runtimes

A runtime with `LICENSE.LIBVPX` in its folder plays VP8 and VP9 videos with
Opus or Vorbis sound by itself, in MP4 and WebM files. It uses these libraries
of your system, which a desktop with sound in games has, 64-bit and, for a
32-bit game, 32-bit: `libopus.so.0`, `libogg.so.0`, `libvorbis.so.0` and
`libvorbisenc.so.2` for the sound, and GLib, `libgudev-1.0.so.0`, `libEGL.so.1`,
`libGL.so.1`, `libgbm.so.1`, `libdrm.so.2` and `libX11` for any video at all.
Older runtimes also need `libvpx.so.9` from the system.

What is below is for everything else: H.264 video, and also a VP9 video whose
sound is AAC, which without FFmpeg fails or shows colour bars as a whole.

The GStreamer libav plugin in the runtimes uses the
FFmpeg 4 ABI (`libavcodec.so.58`, `libavformat.so.58`, `libavfilter.so.7`,
`libavutil.so.56`). A newer system FFmpeg, including Fedora's
`libavcodec-freeworld`, does not supply these older library names. Without them,
intro videos and cutscenes can be black or silent even when the game runs.

A Steam install already provides them. Steam ships these four sonames in
`ubuntu12_64/video` and `ubuntu12_32/video`, and Proton puts those directories
first on its library path when Ferestre hands it the Steam install. `ferestre
doctor` checks the same directories, in the same order, so it reports nothing
missing when Steam is found. Steam's `libavformat.so.58` in turn needs
`libbz2.so.1.0`. Fedora and Bazzite have that library as `libbz2.so.1` only, so
Steam's FFmpeg did not load there; a runtime with `LICENSE.BZIP2` in its folder
brings it along. Steam's `libavutil.so.56` also needs `libva.so.2` and
`libvdpau.so.1` from your system. Steam's copy helps with AAC sound, but it has
no H.264 decoder outside Steam. A shell `LD_LIBRARY_PATH` does not count for
`ferestre doctor`, because a default launch removes it before starting Proton.
`ferestre run --steam` keeps it, and a recipe can set its own in `launch.env`;
Proton searches either one after Steam's and the runtime's directories, and the
check `ferestre run` makes before a launch searches it there too.

Without a Steam install (or with one that lacks these files), install a
compatibility package. On Fedora, enable [RPM Fusion](https://rpmfusion.org/Configuration), then run:

```sh
sudo dnf install compat-ffmpeg4
```

On Arch/CachyOS, install `ffmpeg4.4`. Restart the game afterwards and run
`ferestre doctor`: **GStreamer libav dependencies available** means the plugin's
linked libraries resolve. Playback still depends on the codecs in those
libraries; the diagnostic does not certify a particular movie.

Ferestre warns about missing plugin dependencies before launching a title.
Until the runtime ships a decoder-enabled FFmpeg build with its full dependency
set, Steam's copy or these compatibility packages are required for its
libav-based decoding. Set `XODUS_STEAM_DIR` if your Steam install is somewhere
Ferestre does not look.

## The in-game bar (optional)

The [in-game bar](IN-GAME-BAR.md) uses the same GTK 4 as the window, and its
[Discord](CHAT.md) the same WebKitGTK as the sign-in. What else they use is loaded
when they start, or looked for on `PATH`. Whatever is missing, Ferestre opens
and games start as before; where there can be no bar at all, a launch says so
in one line. `ferestre doctor` does not check any of this.

| | Used for | Without it |
|---|---|---|
| `libgtk4-layer-shell.so.0` | the bar over a Wayland game, on desktops with layer-shell such as KDE Plasma and Sway | the bar goes through XWayland, and not over a game with a Wayland window; on Sway there is no bar, and Settings says why |
| `libgtk-layer-shell.so.0` | the same for Discord, whose window is on GTK 3 | no Discord where the bar uses layer-shell |
| `libSDL2-2.0.so.0` | the controller, [below](#sdl2-for-playstation-controllers) | the bar is for the keyboard and mouse |
| `libpulse.so.0` | a game's volume. Wine plays its sound through it, so a desktop with sound in games has it | the bar says that the volume is unavailable |
| `bwrap` and `xdg-dbus-proxy` | the sandbox of Discord's pages. Distributions install both with WebKitGTK | no Discord |
| `pactl` | noticing that a site ended a call, and showing a mute in the desktop's mixer | a call stays on screen until you hang up; muting works |
| GStreamer's good and bad plugins and libnice, with a WebKitGTK that has WebRTC | calls in Discord | Discord has messages only |

**The AppImage and the release archive carry a copy of the two layer-shell
libraries**, because not every distribution has both. It is used only where the
system has none: a distribution keeps its own in step with its GTK. The copies
are in `usr/lib/ferestre/layer-shell`, unmodified, with their licences and the
addresses of their source. To use another file, name it in
`FERESTRE_LAYER_SHELL_LIBRARY` (GTK 4) or `FERESTRE_GTK3_LAYER_SHELL_LIBRARY`
(GTK 3). Nothing else in the table is bundled.

| Distribution | Layer-shell libraries | `pactl` | For calls |
|---|---|---|---|
| Ubuntu 24.04 | only `libgtk-layer-shell0` | `pulseaudio-utils` | its WebKitGTK has no WebRTC |
| Ubuntu 26.04 | `libgtk4-layer-shell0 libgtk-layer-shell0` | `pulseaudio-utils` | its WebKitGTK has no WebRTC |
| Fedora | `gtk4-layer-shell gtk-layer-shell` | `pulseaudio-utils` | `gstreamer1-plugins-bad-free libnice-gstreamer1` |
| Arch / CachyOS | `gtk4-layer-shell gtk-layer-shell` | `libpulse` | `gst-plugins-good gst-plugins-bad libnice` |
| openSUSE Tumbleweed | `libgtk4-layer-shell0 libgtk-layer-shell0` | `pulseaudio-utils` | |

## GStreamer for trailers (optional)

The page with a game's details plays the Store's trailers with the system's
GStreamer (tested with 1.24 to 1.28), which needs its DASH, H.264 and AAC plugins. It is
loaded by name, in a process that is there only while a trailer plays, so
Ferestre starts and works without it. The page then says what to install, and
the play button opens the game's Store page in the browser instead.
`ferestre doctor` does not check this.

| Distribution | As it comes | Command |
|---|---|---|
| Fedora Workstation and KDE | plays, once it was updated or the command was used | `sudo dnf install gstreamer1-plugins-good gstreamer1-plugins-bad-free gstreamer1-plugin-openh264 gstreamer1-plugin-libav openh264` |
| Bazzite | plays | |
| Ubuntu 24.04+ (and Mint, Pop!_OS, KDE neon), Debian 13+ | needs the command, unless the codecs were chosen when it was installed | `sudo apt install gstreamer1.0-plugins-good gstreamer1.0-libav` |
| Arch (and CachyOS, EndeavourOS, Manjaro) | needs the command, unless another program brought them | `sudo pacman -Syu gst-plugins-good gst-libav` |

Fedora may come with `noopenh264`, which keeps the place of the real decoder and
decodes nothing. An update or the command puts Cisco's `openh264` there. Until
then the page finds out when a trailer is played, and says the same as where
nothing is installed.

The picture is decoded by the processor and not by the graphics card, whose
decoders differ too much from driver to driver. To try others, set
`GST_PLUGIN_FEATURE_RANK`, which Ferestre then leaves as it is.

Until play is pressed only the preview picture is fetched. The video comes from
`cdn.trailers.xboxservices.com`, over https, with at most 720 lines, or 1080
where the page is large on a screen with a high density. Addresses that are not
the Store's own for trailers are refused, and a server that sends the player on to
another one is not followed.

## systemd to suspend games (optional)

[Suspend games](SUSPEND-GAMES.md) needs KDE Plasma on Wayland, a login managed by
systemd, with `systemd-run` and `systemctl`, and cgroup v2, which current
distributions have. There is nothing to install. Where one of them is missing,
games start as always, and Suspend says why it cannot be used. `ferestre doctor`
does not check this.

## SDL2 for PlayStation controllers

Ferestre hands DualShock 4 and DualSense pads to Wine through SDL, because a
GDK title sees gamepads only through XInput and GameInput, and a pad Wine
reads as raw HID is neither. Wine loads the host's `libSDL2-2.0.so.0` for
this; the runtime does not include one. Without it a PlayStation pad does
not reach any title at all.

| Distribution | Command |
|---|---|
| Ubuntu / Debian | `sudo apt install libsdl2-2.0-0` |
| Fedora | `sudo dnf install sdl2-compat` |
| Arch / CachyOS | `sudo pacman -S sdl2-compat` (the `ferestre-runtime-bin` package depends on it) |

`sdl2-compat` provides SDL2 on top of SDL3, and is what current Fedora and
Arch install in place of SDL2. `ferestre doctor` reports **SDL2 available for
PlayStation pads** when the 64-bit library resolves, and a launch prints a
warning when it does not.

A title that reads Sony HID itself, for haptics, adaptive triggers or
PlayStation button prompts, can have raw HID back. Turn on **Raw HID for
PlayStation controllers** under **Edit launch settings → Compatibility →
Controllers**, save and relaunch. See the [launch options
reference](LAUNCH-OPTIONS.md#controllers). For a manual setup, set `PROTON_ENABLE_HIDRAW=1`
(or `PROTON_DISABLE_HIDRAW=0`) in the environment, in the recipe's
`[launch.env]`, or in Proton's `user_settings.py`. Ferestre then leaves the
choice to Proton.

## Microsoft's package signing key, fetched at run time

The client checks the signature on every game package's header with
Microsoft's game package key. Nothing installs it and nothing ships it: the
first install fetches Microsoft Gaming Services anonymously from the Store
(about 200 MB, a few seconds on a fast connection), keeps the 539-byte key
if its fingerprint is the pinned one, and deletes the rest. It needs
`displaycatalog.mp.microsoft.com`, `fe3.delivery.mp.microsoft.com`,
`www.microsoft.com` and the download host the delivery service names, which
must be under `*.delivery.mp.microsoft.com` (so far
`tlu.dl.delivery.mp.microsoft.com`), to be reachable,
once. `ferestre doctor` reports **package signatures are checked** when the
key is in place, and `xodus-cli xvd-key fetch` fetches it by hand. See
[PACKAGE-SIGNATURES.md](PACKAGE-SIGNATURES.md) for what is checked and the
settings.
