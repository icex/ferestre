# AUR packaging

The development platform is Arch-based, so this is the cheapest route to real
users — people who already install Proton-GE by hand and will not be surprised
by a compatibility tool showing up in `compatibilitytools.d`.

## Three packages, not one

| package | what it is | size | changes when |
|---|---|---|---|
| [`ferestre-runtime-bin`](ferestre-runtime-bin/) | the patched Proton, prebuilt, into `/usr/share/steam/compatibilitytools.d/ferestre` | ~344 MiB download, ~1.4 GB installed | Wine or `xgameruntime.dll` changes |
| [`ferestre-client`](ferestre-client/) | the pinned Xodus fork: `xodus-cli`, `xodus-service` | ~15 MB | the fork rebases |
| [`ferestre-git`](ferestre-git/) | the front end: `ferestre`, its window, the in-game bar with its chat, the launch scripts, the docs | ~8 MB download, ~20 MB installed | constantly |

`ferestre-git` depends on the other two, so `paru -S ferestre-git`
installs the lot. The other two are independently useful: the runtime is a
working Proton build on its own, and the client downloads titles without any of
the rest.

### Why not one package

Three release trains with wildly different sizes and cadences. A single package
would mean a runtime download to fix a typo in a shell script, and a full
container build of Wine to change a dependency. The roadmap already treats them
as three, for the same reason.

### Why the client is separate, and not folded into the launcher

This is the split the task actually turns on, so the reasoning, in order of
weight:

1. **Licence.** Xodus is GPL-3.0; the launcher is MIT. The whole architecture
   rests on the launcher *shelling out* to `xodus-cli` rather than linking its
   crates. Keeping the GPL-3.0 binary in its own package, with its own `license`
   field and its own source, keeps that separation visible in the packaging
   instead of only in a document. Aggregation would be legal in one package —
   this is about it staying obvious.
2. **Build cost.** The client is a dependency tree of its own, with the
   cryptography, protocol buffers and webview crates that the launcher has no
   use for. Nobody should rebuild it to pick up a launcher fix. (Both link
   `webkit2gtk-4.1`: the client for Microsoft's sign-in window, `ferestre-git`
   for the chat in the in-game bar.)
3. **Provenance.** It is someone else's project, carried as a fork that
   [cannot be upstreamed](../../NOTICE). It moves on its own schedule.

The counter-argument is real: three packages is more to keep in step, and the
client is useless on its own. That is why `ferestre-git` hard-depends on
both, so nobody has to know the structure to install it.

## Where things go

```
/usr/bin/ferestre                                   front end
/usr/bin/ferestre-gui                               its window
/usr/bin/ferestre-overlay                           the in-game bar
/usr/bin/ferestre-chat, /usr/bin/ferestre-chat-view its chat
/usr/bin/xodus-cli, /usr/bin/xodus-service      client
/usr/lib/ferestre/scripts/                          the launch path
/usr/lib/ferestre/bar-layer/                        the bar's frame counter
/usr/lib/ferestre/sources.lock.json                 exact source-fork commits
/usr/lib/ferestre/VERSION
/usr/share/steam/compatibilitytools.d/ferestre/     the runtime
/usr/share/doc/ferestre/                            README, NOTICE, RECIPES, ROADMAP
```

The layout under `/usr/lib/ferestre` is the AppImage's AppDir layout, deliberately:
The launcher finds its scripts through `$0/../lib/ferestre/scripts`, so the same
command behaves identically whether it came from an AppImage or from pacman.

One folder is missing here on purpose: `layer-shell`, the AppImage's copies of
gtk4-layer-shell and gtk-layer-shell. Arch has both as packages, so they are
optional dependencies.

### One thing the packaging cannot do for you

`scripts/xodus-env.sh` looks for the runtime in Steam's *per-user*
`compatibilitytools.d`, not in `/usr/share/steam`. So a packaged runtime is not
auto-detected, and both `.install` files say:

```sh
export XODUS_PROTON_DIR=/usr/share/steam/compatibilitytools.d/ferestre
```

Adding `/usr/share/steam/compatibilitytools.d/ferestre` to the `_first_existing`
probe list in `xodus-env.sh` would delete that manual step for every packaging
format at once. That file belongs to `scripts/`, so it is a request, not a
change made here.

## How the dependency lists were derived

Not copied from another Proton package. For the runtime, every ELF file under
`files/` was read for its `NEEDED` entries, the sonames the tree satisfies
itself were subtracted, and the remainder resolved to packages:

```sh
D=/usr/share/steam/compatibilitytools.d/ferestre
find "$D/files" -type f \( -name '*.so*' -o -perm -u+x \) |
  while read -r f; do
    case $(file -b "$f") in *"ELF 64-bit"*)
      objdump -p "$f" 2>/dev/null | awk '/NEEDED/{print $2}' ;;
    esac
  done | sort -u > needed
find "$D/files" -name '*.so*' -printf '%f\n' | sort -u > provided
comm -23 needed provided        # what the host has to supply
```

That leaves 50 sonames. `NEEDED` misses anything `dlopen`ed, which for Wine is
most of the interesting parts — Vulkan, fontconfig, freetype, the X extension
libraries, gnutls, SDL, CUPS — so the `lib/wine/x86_64-unix/*.so` files were
also scanned for soname-shaped strings and attributed to the module that dlopens
them. The PKGBUILD comments name the consumer for anything non-obvious.

For the client the same thing on the two built binaries: `objdump -p
target/release/xodus-cli | grep NEEDED` gives 17 entries, `xodus-service` 7.

Redo this after any runtime rebuild. It takes a minute and it is the difference
between a dependency list and a guess.

### Three sonames deliberately absent

| soname | wanted by | why not a dependency |
|---|---|---|
| `libnettle.so.8` | gstreamer `hlsdemux` | Arch ships `libnettle.so.9`. Listed as an optdepend on the AUR's `nettle3`. |
| `libvpx.so.9` | gstreamer `vpx` | Arch ships `libvpx.so.12`. Nothing in the repositories provides 9. |
| `libavcodec.so.58` (32-bit) | 32-bit `winedmo`, `libgstlibav` | `lib32-ffmpeg4.4` does not exist. See below. |

The first two are optional GStreamer plugins: the plugin fails to load, and
nothing a supported title does touches those codecs. A dependency that cannot be
installed is worse than a documented gap.

### The 32-bit half

The tree ships a complete i386 Wine (`files/lib/i386-linux-gnu`,
`files/lib/wine/i386-unix`) whose 45 host sonames would need the `lib32-*`
mirror of everything above — and one of them, `lib32-ffmpeg4.4`, is not in the
repositories at all, so the set cannot be completed.

It is not in `depends` because nothing supported needs it: `files/bin/wine` and
`files/bin/wineserver` are x86_64, and every MSIXVC title tested here is a
64-bit executable. A title that shells out to a 32-bit helper would find a
32-bit Wine that cannot load its media stack. If one ever turns up, that is the
moment to decide whether to ship the 32-bit tree at all.

## Cutting a runtime release

`ferestre-runtime-bin` is the only package with an artefact to publish, and its
PKGBUILD assumes a shape. The contract:

- **Tag** `runtime-<pkgver>`, where `pkgver` is `<proton major>.<minor>.<date>`
  — `11.0.20261010.1` (a same-day revision may append `.1`). Upstream's own version string
  (`xodus-bleeding-edge-11.0-20260803-3-g7c0b4354`, in the tool's `version`
  file) cannot be a `pkgver`: hyphens are not allowed.
- **Asset** `ferestre-runtime-<pkgver>.tar.xz`, containing exactly one
  top-level directory named `ferestre-runtime-<pkgver>`, which *is* the
  compatibility tool: `proton`, `toolmanifest.vdf`, `compatibilitytool.vdf`,
  `version`, `files/`.
- The `compatibilitytool.vdf` in the asset should name the tool `ferestre`, not
  `xodus-proton`. The PKGBUILD does not rewrite it.
- `package()` refuses to build if `proton` lacks the `close_fds=False` patch or
  if `xgameruntime.dll` is missing. Both have been shipped broken before by
  hand; both look like the title crashing rather than like a packaging mistake.
- **Signatures.** The workflow's publish job puts a minisign signature beside
  every file it uploads (`<file>.minisig`, including `SHA256SUMS.minisig`),
  made with the key in the `MINISIGN_SECRET_KEY` secret of the `release`
  environment ([docs/RELEASING.md](../../docs/RELEASING.md)). `ferestre
  install-runtime` checks them against the public key built into the launcher.
  This package does not: the `sha256sums` entry recorded when `pkgver` is
  bumped already pins the one file that was checked, and makepkg has no
  minisign support to add to that. So check the signature by hand before
  recording that sum (`minisign -Vm <file> -P <public key>`, as RELEASING.md
  shows).

The runtime workflow produces the release `.tar.xz` shape used by both the
launcher installer and this package. The local `scripts/package-runtime.sh`
remains an alternative slimming tool that emits `.tar.zst`; its output needs
repacking to the release contract before publishing.

After publishing the asset, update `pkgver`, run `updpkgsums` against the actual
asset, and regenerate `.SRCINFO` with `makepkg --printsrcinfo`. Runtime
11.0.20261010.2 has a recorded checksum; never publish an archive checksum of
`SKIP` to the AUR.

## Publishing

Each directory here becomes its own AUR git repository — the AUR has no concept
of a monorepo, and a `PKGBUILD` cannot reference a file outside its own
directory. `ferestre-client` therefore fetches the pinned public Xodus fork
directly, without referencing files from this repository.

```sh
git clone ssh://aur@aur.archlinux.org/ferestre-runtime-bin.git
cp packaging/aur/ferestre-runtime-bin/{PKGBUILD,.SRCINFO,*.install} ferestre-runtime-bin/
cd ferestre-runtime-bin && git add -A && git commit && git push
```

Keep this directory the source of truth and copy outward, or the two drift.

Before pushing anything:

```sh
makepkg --printsrcinfo > .SRCINFO   # .SRCINFO must match the PKGBUILD exactly
namcap PKGBUILD                     # not installed on the dev machine; install it
makepkg -f && namcap ./*.pkg.tar.zst
```

Expect namcap to complain about the sonames listed above as "dependency
detected and not included". Those are the documented gaps, not oversights.

## The client fork, pinned

`ferestre-client` builds `icex/xodus` commit
`a4f9d5ccd8747656b2197cbf87f7d467c7f61ec7`, matching the Xodus pin in
[`sources.lock.json`](../../sources.lock.json). There is one Git source and no
patch-application stage. The package installs its corresponding-source URL
alongside the client and service.

The initial fork import was checked against the former ordered build inputs.
A fresh checkout of the public fork built both release binaries and passed the
offline client, service, integrity, profile and authentication fixtures. This
is not a complete Arch build-chroot qualification.

When advancing the fork, update `_commit`, `pkgver` and the source lock together,
then regenerate `.SRCINFO` with `makepkg --printsrcinfo`. Verify the public
commit with `scripts/check-sources.sh --remote` and rebuild the client before
publishing the package.

## What is not done here

- Runtime releases exist and `ferestre-runtime-bin` names the current release
  with its measured checksum. A full Arch chroot build remains unqualified.
- **No complete client package build in an Arch chroot.** The patched release
  CLI/service build and focused tests pass on the development system.
- **No `namcap` run.** It is not installed on the development machine.
- **No systemd user unit for `xodus-service`.** `launch-gdk.sh` starts it with
  `nohup` if `pgrep` does not find it, and a unit would be a second way to do
  the same thing. Worth revisiting when the launcher stops being shell.
- **No `ferestre` (tagged, non-`-git`) AUR package.** Launcher tags and AppImages
  are published; an AUR package for tagged launcher releases remains future work.
