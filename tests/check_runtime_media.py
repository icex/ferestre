#!/usr/bin/env python3
"""Check that a built runtime can decode the royalty-free formats by itself.

    tests/check_runtime_media.py <runtime directory>

Ferestre starts games without the Steam Runtime container, so a library that
the SDK had and the runtime lacks is missing in the game too. GStreamer then
skips the plugin, and the game's video fails or shows Proton's colour bars.
This follows every library that the plugins for VP8, VP9, Opus and Vorbis
video need, 64-bit and 32-bit, and accepts one from outside the runtime only
if it is in HOST. It reads the files and runs nothing.
"""
from pathlib import Path
import re
import subprocess
import sys

# What a system with a desktop has under these very names. libpulse, which
# games play their sound through, brings Opus, Ogg and Vorbis with it.
# docs/DEPENDENCIES.md lists them for people.
HOST = {
    'libc.so.6', 'libm.so.6', 'libgcc_s.so.1', 'ld-linux-x86-64.so.2', 'ld-linux.so.2', 'libz.so.1',
    'libglib-2.0.so.0', 'libgobject-2.0.so.0', 'libgmodule-2.0.so.0', 'libgio-2.0.so.0', 'libgudev-1.0.so.0',
    'libX11.so.6', 'libX11-xcb.so.1', 'libxcb.so.1', 'libGL.so.1', 'libEGL.so.1', 'libgbm.so.1', 'libdrm.so.2',
    'libogg.so.0', 'libopus.so.0', 'libvorbis.so.0', 'libvorbisenc.so.2',
}
# Wine's own, which is loaded before anything that needs it.
WINE = {'ntdll.so'}

# The path of a VP8 or VP9 video with Opus or Vorbis sound in MP4 or WebM:
# demuxers, parsers, decoders, and what winegstreamer puts behind them.
PLUGINS = (
    'coreelements', 'typefindfunctions', 'playback', 'app',
    'isomp4', 'matroska', 'ogg', 'videoparsersbad', 'audioparsers', 'opus', 'vorbis', 'vpx',
    'audioconvert', 'audioresample', 'videoconvertscale', 'videofilter', 'deinterlace', 'debug',
)
# Libraries that nothing in the runtime names as a dependency, but that have to
# be there: Steam's FFmpeg needs this one, and Fedora has it under another name.
EXTRA = ('libbz2.so.1.0',)
LICENSES = {'libvpx.so.9': 'LICENSE.LIBVPX', 'libbz2.so.1.0': 'LICENSE.BZIP2'}
ARCHES = {'x86_64': 'ELF64', 'i386': 'ELF32'}


def read_elf(path):
    """The class, soname and needed libraries of a library."""
    out = subprocess.run(['readelf', '--wide', '-h', '-d', str(path)], capture_output=True, text=True,
                         env={'PATH': '/usr/bin:/bin', 'LC_ALL': 'C'})
    kind = re.search(r'^\s*Class:\s+(\S+)', out.stdout, re.M)
    if out.returncode or not kind:
        return None, None, []
    soname = re.search(r'\(SONAME\).*\[(.*)\]', out.stdout)
    return kind[1], soname and soname[1], re.findall(r'\(NEEDED\).*\[(.*)\]', out.stdout)


def problems(runtime):
    """Everything wrong with the runtime, as lines for a person."""
    found = []
    for arch, elf_class in ARCHES.items():
        libs = runtime / f'files/lib/{arch}-linux-gnu'
        waiting = [(libs / f'gstreamer-1.0/libgst{name}.so', 'the runtime') for name in PLUGINS]
        waiting += [(libs / name, "Steam's FFmpeg") for name in EXTRA]
        waiting.append((runtime / f'files/lib/wine/{arch}-unix/winegstreamer.so', 'the runtime'))
        seen = set()
        while waiting:
            path, user = waiting.pop()
            if path in seen:
                continue
            seen.add(path)
            if not path.is_file():
                found.append(f'{arch}: {path.name}, which {user} needs, is not in the runtime')
                continue
            kind, soname, needed = read_elf(path)
            if kind != elf_class:
                found.append(f'{arch}: {path.name} is {kind or "no library"}, not {elf_class}')
                continue
            if path.parent == libs and soname != path.name:
                found.append(f'{arch}: {path.name} calls itself {soname}')
            for name in needed:
                if name in WINE or (name in HOST and not (libs / name).exists()):
                    continue
                waiting.append((libs / name, path.name))
        # Ferestre ships no decoders for formats that need a patent licence.
        for path in sorted(libs.glob('libav*.so*')):
            found.append(f'{arch}: {path.name} is FFmpeg, which the runtime must not ship')
    for library, name in LICENSES.items():
        text = runtime / name
        if not text.is_file() or 'Redistribution and use' not in text.read_text(errors='replace'):
            found.append(f'{name}, the licence of {library}, is missing')
    return found


def main():
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    runtime = Path(sys.argv[1])
    if not (runtime / 'files/lib').is_dir():
        sys.exit(f'{runtime} is not a runtime')
    found = problems(runtime)
    for line in found:
        print(f'!! {line}', file=sys.stderr)
    if found:
        sys.exit(1)
    print(':: VP8, VP9, Opus and Vorbis plugins have every library they need, 64-bit and 32-bit')


if __name__ == '__main__':
    main()
