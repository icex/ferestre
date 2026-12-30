#!/usr/bin/env python3
"""Looks for anything about a real person in the README and its pictures.

    python3 tools/readme_check.py                      # README.md and docs/screenshots
    python3 tools/readme_check.py --private FILE       # and for the words in FILE
    python3 tools/readme_check.py /var/tmp/shots/*.png DRAFT.md

- A picture may hold its pixels and nothing else: no text, time, camera data,
  colour profile, or anything after its end.
- Texts may hold no e-mail address, XUID, private network address, token or home
  folder, and not the name of this computer or of who uses it.
- With tesseract installed it reads the pictures too. That misses words over
  artwork: tools/readme-screenshots.py checks what it had on the screen, word for
  word, before it keeps a picture.

FILE has one word or name on each line, such as your gamertags and those of your
friends. Keep it out of the repository. No check here can know a gamertag that
it was not told, so look at the pictures as well.

Prints what it found, and exits with 1 if there was anything.
"""
import argparse
import os
from pathlib import Path
import pwd
import re
import shutil
import socket
import struct
import subprocess
import sys

REPO = Path(__file__).resolve().parent.parent
PIXELS = {b"IHDR", b"PLTE", b"tRNS", b"IDAT", b"IEND"}
PATTERNS = {
    "an e-mail address": r"[\w.+-]+@[\w-]+(?:\.[\w-]+)+",
    "an XUID": r"(?<!\d)25\d{14}(?!\d)",
    # "player" is the demo's, and "me" the one in examples.
    "a home folder": r"/(?:home|Users)/(?!(?:player|me)\b)\w[\w.-]*",
    "a private network address": r"(?<![\d.])(?:10\.\d{1,3}|192\.168|172\.(?:1[6-9]|2\d|3[01]))\.\d{1,3}\.\d{1,3}(?![\d.])",
    "a token": r"XBL3\.0|\beyJ[\w-]{10,}|\bgh[a-z]_\w{20,}",
}
# Names that say nothing about anybody.
NOBODY = {"root", "user", "player", "localhost", "ferestre", "linux", "fedora", "ubuntu", "archlinux", "runner"}


def own_words(private=None):
    """The names this computer and who uses it go by, and those in a file."""
    who = pwd.getpwuid(os.getuid())
    full = who.pw_gecos.split(",")[0]
    words = {who.pw_name, full, *full.split(), socket.gethostname().split(".")[0]}
    words = {word for word in words if len(word) > 2 and word.lower() not in NOBODY}
    if private:
        words |= {line.strip() for line in Path(private).read_text().splitlines() if line.strip()}
    return words


def text_problems(text, words=()):
    """What in a text is about somebody, as sentences."""
    found = [f"{what}: {match[0]}" for what, pattern in PATTERNS.items() for match in re.finditer(pattern, text)]
    for word in sorted(words):
        if re.search(rf"(?<!\w){re.escape(word)}(?!\w)", text, re.IGNORECASE):
            found.append(f"a private word: {word}")
    return list(dict.fromkeys(found))


def png_problems(data):
    """What a PNG file has besides its pixels, as sentences."""
    if data[:8] != b"\x89PNG\r\n\x1a\n":
        return ["not a PNG file"]
    found, at, kind = [], 8, None
    while kind != b"IEND":
        length, kind = struct.unpack_from(">I4s", data, at) if at + 8 <= len(data) else (0, b"")
        if at + 12 + length > len(data):
            return [*found, "it is cut off"]
        if kind not in PIXELS:
            found.append(f"metadata: {kind.decode('latin-1')}")
        at += 12 + length
    if at < len(data):
        found.append(f"{len(data) - at} bytes after the end of the picture")
    return found


def read_picture(path):
    """The words in a picture, or None without tesseract."""
    if not shutil.which("tesseract"):
        return None
    done = subprocess.run(["tesseract", str(path), "-", "--psm", "11"], capture_output=True, text=True,
                          env=dict(os.environ, OMP_THREAD_LIMIT="2"))
    return done.stdout if done.returncode == 0 else None


def file_problems(path, words=()):
    """What is wrong with a file, and whether all of it could be read."""
    if path.suffix.lower() != ".png":
        return text_problems(path.read_text(), words), True
    text = read_picture(path)
    return png_problems(path.read_bytes()) + text_problems(text or "", words), text is not None


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("files", nargs="*", type=Path, help="default: README.md and docs/screenshots/*.png")
    parser.add_argument("--private", metavar="FILE", help="more words to look for, one on each line")
    args = parser.parse_args()
    files = args.files or [REPO / "README.md", *sorted((REPO / "docs/screenshots").glob("*.png"))]
    words, bad, unread = own_words(args.private), 0, 0
    for path in files:
        problems, was_read = file_problems(path, words)
        bad += bool(problems)
        unread += not was_read
        for problem in problems:
            print(f"{path}: {problem}")
    print(f"{len(files)} files, {bad} with something in them")
    if unread:
        print(f"The words in {unread} pictures were not read, only their metadata: tesseract is not there.")
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main())
