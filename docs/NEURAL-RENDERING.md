# Neural rendering (experimental)

Ferestre can install [DLSSNR-AMD](https://github.com/TheAutomatic/DLSSNR-AMD)
into a game, per game and fully reversibly. DLSSNR-AMD runs NVIDIA's DLSS 5
neural rendering network on AMD Radeon RX 9000 (RDNA4) cards. It is
experimental: expect games where it does not load, or looks wrong.

Use it only for games you play single-player. Some anti-cheats ban accounts
that load mods, so Ferestre enables it on a game with anti-cheat only when you
accept the risk (see [Anti-cheat](#anti-cheat)).

## What you need

- An AMD Radeon RX 9000 (RDNA4) card. On Intel, NVIDIA or an older Radeon
  the option stays off: Ferestre refuses to enable it, the GUI's Enable
  button is greyed out with the reason, and a game that already has it on
  (say an eGPU was unplugged) launches without it, with your own files put
  back, and gets it again, with your settings, on its next launch on an RX
  9000. A machine with an integrated GPU beside an RX 9000 qualifies.
- Mesa 26.2 or newer. Ferestre warns when it finds an older one, or cannot
  tell, but does not stop you.
- Your own copy of `nvngx_dlssnr.dll`, version 310.9.16 or 310.8.0. Ferestre
  checks it by its SHA-256 and accepts no other file. 310.9.16 carries both
  networks' model files; 310.8.0 only `CC_SILVER_AARDWOLD`.

Ferestre does not bundle, host or link to any NVIDIA file. It extracts the
model from your DLL once and keeps it in
`~/.local/state/ferestre/dlssnr/models`. It does not keep the DLL.

The DLSSNR-AMD package itself is built by Ferestre from a pinned upstream
commit (`scripts/build-dlssnr.sh`) and published as a Ferestre release asset,
checked by its SHA-256 (the `dlssnr-0.0.9` release). To use a package you
built yourself instead, set `FERESTRE_DLSSNR_PACKAGE_DIR` to the output folder
of a local `scripts/build-dlssnr.sh` run.

A package has a number of its own, which `ferestre neural status` shows.
Package 0.0.9.1 holds DLSSNR-AMD 0.0.9 and the two programs that load it into a
game: OptiScaler nightly-20261224 and ReShade 6.9.1 with add-on support. Two
small patches of Ferestre's (`scripts/dlssnr-patches`) make DLSSNR-AMD fit these
versions.

## Setting it up

```sh
ferestre neural setup                     # find the DLL and extract the model
ferestre neural setup --dll ~/nvngx_dlssnr.dll
ferestre neural enable <title>            # the route is detected from the game
ferestre neural status [<title>]
ferestre neural disable <title>
```

In the window, open a game's **Edit launch settings** and its **Neural rendering** tab. The
download address field is under Settings, in **Neural rendering
(experimental)**.

### Where the DLL comes from

`setup` (and the first `enable`, when no model is cached yet) looks for the
DLL in this order and stops at the first copy whose SHA-256 matches:

1. The path you give with `--dll`: the DLL, or a `.zip` holding exactly one
   `nvngx_dlssnr.dll`.
2. The folders games are installed in: every Steam library's
   `steamapps/common`, Heroic's installs, and your local games' folders.
3. Installed Ferestre Xbox packages: the files their install already decrypted
   with your licence. A copy that the install keeps encrypted on disk, or that
   has not finished downloading, does not match and is skipped; the error
   lists it.
4. A download address you set yourself (below).

A scan stops after 30 seconds, 400,000 entries or 12 folder levels per step.
When nothing is found, the error lists what was tried and every file that was
not accepted.

### A download address

Only you can give one; this repository never holds one. Either set it in
`~/.config/ferestre/settings.toml`:

```toml
[dlssnr]
dll-url = "https://example.invalid/your-own-copy.zip"
```

or, for one run, in `FERESTRE_DLSSNR_DLL_URL`. It must be `https://`. It may
point at the DLL or a `.zip` holding it. `ferestre neural status` says
whether one is configured, never what it is.

## Routes and networks

The mod goes into the folder of the game's executable. The route is how it
hooks in:

| Route | When |
| --- | --- |
| `optiscaler` | The game ships DLSS, FSR or XeSS, and is 64-bit |
| `reshade-feeder` | Direct3D 10, 11 or 12 |
| `reshade-feeder-vulkan` | Vulkan |
| `reshade-feeder-dx9` | Direct3D 9 |

`--route` picks one yourself. The route and network a game last had are kept
for it, also after turning it off: enabling again without `--route` or
`--model` (or with **Automatic** in the window) uses them, and the window opens
on them. Detection decides only for a game that never had one. An executable Ferestre cannot read is refused
with "pass --route", except an Xbox install's, which is kept encrypted and is
assumed to be x86-64 Direct3D 12.

`--model` picks the network it starts with: `CC_SMALL_FP8` (the default when
its model is cached), `CC_SMALL_FP8_EXPERIMENTAL`, `CC_SILVER_AARDWOLD` (the
default otherwise) or `CC_SILVER_AARDWOLD_OPTIMIZED`.

At launch Ferestre adds `dxgi=n,b` (or `winevulkan=n,b;vulkan-1=n,b` for the
Vulkan and Direct3D 9 routes) to `WINEDLLOVERRIDES`. An override you set
yourself for the same DLL wins, and the launch says the mod may then not load.

### The NR Control menu key

Upstream DLSSNR-AMD opens its NR Control menu with End, which many compact
keyboards (a Mac's, an iPad's) lack, so Ferestre sets **Ctrl+Y** instead. To
choose another key for every game:

```sh
ferestre neural menu-key F7          # or End; --reset goes back to Ctrl+Y
```

It is kept as `[dlssnr] menu-key` in `~/.config/ferestre/settings.toml` and
written into each game's `dlssnr-amd.ini` at install and at every launch.

OptiScaler's own menu opens with **Home** instead of Insert, unless another key
was chosen in it. OptiScaler takes a single key there, without Ctrl.

### A game that crashes with OptiScaler as dxgi.dll

On the `optiscaler` route OptiScaler goes in as `dxgi.dll`. Some games crash
at start with a `dxgi.dll` beside them but run with OptiScaler under another
name it supports: `winmm`, `version`, `dbghelp`, `d3d12`, `wininet` or
`winhttp`. Call of Duty: Modern Warfare 4 (`sp26-cod.exe`) runs as `winmm`:

```sh
ferestre neural enable <title> --proxy winmm
```

The choice is kept per game, also after turning neural rendering off, and the
launch's `WINEDLLOVERRIDES` follows it. `--proxy dxgi` goes back to the
default at the next launch.

## Games Steam starts

A game Steam installed, or a Steam shortcut to a script, gets no environment
from Ferestre: Steam starts it. Before **Play** asks Steam, Ferestre checks the
mod is in place and writes the DLL override into the game's own Wine prefix,
`pfx/user.reg`, under
`Software\Wine\AppDefaults\<program>\DllOverrides`, for that program
alone. Steam's own files are never written. A value you had there is recorded
and put back when neural rendering is turned off. Because the override lives
in the prefix, the mod also loads when you start the game from Steam itself.

- The prefix must exist: start the game from Steam once first.
- Use `ferestre neural enable <id>` for games Steam starts.
- For a shortcut to a script, set `[launch].executable` to the Windows program
  it runs and `[install].prefix` to its Wine prefix in the imported recipe.
  The route is detected from that program's folder, so when the game's DLSS
  files live elsewhere (an overlay over the game folder, say), choose the
  `optiscaler` route yourself.
- `CC_SILVER_AARDWOLD_OPTIMIZED` on a ReShade route needs a Vulkan layer that
  a game Steam starts cannot be given; choose another network.
- While the game runs, its prefix is left alone.

## Anti-cheat

- Any anti-cheat, including Easy Anti-Cheat and BattlEye: enabling needs
  `--accept-anticheat-risk` (or the checkbox in the window). Ferestre
  remembers it for that game and that anti-cheat, until you remove a local
  game from Ferestre.
- A kernel-level anti-cheat that Proton cannot run (Ricochet, Vanguard, ACE,
  GameGuard, mhyprot, EA AntiCheat and others) gets the strongest warning:
  online, a game that loads a mod with it is likely to get the account banned.
  Accept the risk only for a build that never goes online, such as an offline
  one.

The check runs again before every launch. If a game update brings in an
anti-cheat that forbids the mod, Ferestre takes the mod out, puts your files
back and turns neural rendering off for the game. What you changed in the mod or
added to it moves out of the game folder, to
`~/.local/state/ferestre/dlssnr/kept/<PRODUCT ID>` (with a number after it when
there is one already); the launch and `ferestre neural status <title>` say
where. Ferestre never deletes it and does not bring it back: when you turn
neural rendering on again, copy from there what you want. If Ferestre cannot
take the mod out, the launch stops.

## What is changed in the game folder, and how it comes back

Before installing, Ferestre copies every file and folder of the route's that
is already there (another mod's `dxgi.dll`, a `ReShade.ini`, a
`reshade-shaders` folder) into `.ferestre-dlssnr-backup/` beside the
executable, and lists it in `.ferestre-dlssnr-backup/manifest.json`. Then it
runs DLSSNR-AMD's own `install.sh`.

`ferestre neural disable <title>` runs `install.sh remove`, puts every backed-up
file back as it was, and **deletes what you changed in the mod or added to
it**: keep a copy. Removing a local game in Ferestre does the same first;
removing an Xbox title removes its folder anyway.

If a game update or file check removes the mod's files, or Ferestre brings a
newer package, the next launch installs it again. Your settings stay:
`dlssnr-amd.ini`, what you changed in `OptiScaler.ini` (also under a name the
new version no longer lists), and a `ReShade.ini` or `ReShadePreset.ini` you
changed. Where that is not possible, the game gets a fresh file, and the log
says why and where yours is. Only `[Plugins] LoadAsiPlugins` is always set
again, because OptiScaler loads the mod through it.

What you added to the mod's folders stays too: shaders in `reshade-shaders`,
upscalers in `OptiScaler/custom`, other plugins in `OptiScaler/plugins`, a
language in `dlssnr-amd/lang`. If the package has a file of the same name, or
you replaced one of its files (OptiScaler's `dxgi.dll`, say) or put a `dxgi.dll`
beside OptiScaler under another DLL name, the package's is used and yours is
moved to `.ferestre-dlssnr-kept/added.old/`, beside the executable; the log
names each one. If the older package is no longer on this PC, Ferestre cannot
tell its files from yours, and moves every file there that is not the new one's.

The same goes for a launch that takes the mod out for a while or puts it
elsewhere: no supported card, another DLL name for OptiScaler, or an executable
that an update moved to another folder. Until the mod is in again, what is yours
waits in `.ferestre-dlssnr-kept/`; `ferestre neural status <title>` shows it.
If the new folder is on another drive, it stays beside the old one, and the log
says so. A game that waits like this keeps its route: to choose another, turn
neural rendering off first. A launch with `--dry-run` only shows what it would
add.

If the backup manifest has been edited so that it names something outside the
route's files, Ferestre refuses to restore and deletes nothing; restore by hand
from `.ferestre-dlssnr-backup/`.

## Logs

- `~/.local/state/ferestre/dlssnr/logs/<PRODUCT ID>.log`: every `install.sh`
  run for that game. A failed install's error ends with its last lines.
- `dlssnr-amd.log` in the game's executable folder: DLSSNR-AMD's own log.
