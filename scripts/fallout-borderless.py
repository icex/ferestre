#!/usr/bin/env python3
"""Select the Fallout high-resolution patch's borderless and mouse defaults."""
import os
from pathlib import Path
import re
import stat
import sys
import tempfile

MARKER = b"; Ferestre: borderless and mouse defaults"
SECTION = re.compile(rb"^(\[([^\r\n]+)\][ \t]*\r?\n)(.*?)(?=^\[|\Z)", re.M | re.S)
ASSIGNMENT = re.compile(rb"^([ \t]*(\w+)[ \t]*=[ \t]*)(\d+)(?=[ \t]*(?:;[^\r\n]*)?\r?$)", re.M)


def migrated(data):
    if MARKER in data:
        return data

    def section(match):
        heading, name, body = match.groups()
        if name.upper() == b"MAIN":
            updates = {b"WINDOWED": b"1", b"WINDOWED_FULLSCREEN": b"1"}
        elif name.upper() == b"INPUT":
            updates = {b"ALT_MOUSE_INPUT": b"1"}
        else:
            return match[0]
        body = ASSIGNMENT.sub(lambda row: row[1] + updates.get(row[2].upper(), row[3]), body)
        return heading + body

    updated = SECTION.sub(section, data)
    if updated != data:
        marker = MARKER + (b"\r\n" if b"\r\n" in data else b"\n")
        return marker + updated
    return data


def migrate_file(path):
    # The caller resolves the roots. Wine user-profile folders can contain
    # symlinks to host directories, which must stay outside this migration.
    if not path.is_file() or path.resolve() != path:
        return
    original = path.read_bytes()
    updated = migrated(original)
    if updated == original:
        return
    with tempfile.NamedTemporaryFile(dir=path.parent, prefix=".ferestre-", delete=False) as out:
        temporary = Path(out.name)
        try:
            os.fchmod(out.fileno(), stat.S_IMODE(path.stat().st_mode))
            out.write(updated)
            out.close()
            temporary.replace(path)
        finally:
            temporary.unlink(missing_ok=True)
    print(f":: Fallout: set borderless and mouse defaults in {path.parent.name}/f1_res.ini", file=sys.stderr)


def migrate_install(game, prefix):
    for language in ("English", "French", "German", "Spanish"):
        migrate_file(game / f"Fallout 1 {language}" / "f1_res.ini")
    # The UAC-aware patch reads a per-install copy under AppData after the
    # first launch, so updating the shipped INI alone misses existing users.
    for path in prefix.glob("pfx/drive_c/users/*/AppData/Roaming/Fallout/*/f1_res.ini"):
        if re.fullmatch(r"[a-fA-F0-9]{32}", path.parent.name):
            migrate_file(path)


if __name__ == "__main__":
    game, prefix = (Path(arg).resolve() for arg in sys.argv[1:])
    migrate_install(game, prefix)
