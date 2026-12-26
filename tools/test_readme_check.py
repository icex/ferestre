"""That the README and its pictures hold nothing about a real person, and that
the check which says so finds what it is for.

    python3 -m unittest discover -s tools -p test_readme_check.py
"""

import importlib.util
from pathlib import Path
import re
import struct
import sys
import unittest
import zlib

TOOLS = Path(__file__).resolve().parent
REPO = TOOLS.parent
sys.path.insert(0, str(TOOLS))

import readme_check  # noqa: E402

spec = importlib.util.spec_from_file_location("readme_screenshots", TOOLS / "readme-screenshots.py")
screenshots = importlib.util.module_from_spec(spec)
spec.loader.exec_module(screenshots)


def chunk(kind, data=b""):
    return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))


START = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", 1, 1, 8, 0, 0, 0, 0))
END = chunk(b"IDAT", zlib.compress(b"\0\0")) + chunk(b"IEND")


class Pictures(unittest.TestCase):
    def test_only_pixels_pass(self):
        self.assertEqual(readme_check.png_problems(START + END), [])

    def test_metadata_is_found(self):
        for kind in (b"tEXt", b"iTXt", b"zTXt", b"eXIf", b"tIME", b"iCCP", b"pHYs"):
            with self.subTest(kind=kind):
                self.assertEqual(readme_check.png_problems(START + chunk(kind, b"x") + END),
                                 [f"metadata: {kind.decode()}"])

    def test_what_follows_the_end_is_found(self):
        self.assertEqual(readme_check.png_problems(START + END + b"more"), ["4 bytes after the end of the picture"])

    def test_other_files_do_not_pass(self):
        self.assertTrue(readme_check.png_problems(b"GIF89a"))
        self.assertTrue(readme_check.png_problems((START + END)[:-6]))
        self.assertTrue(readme_check.png_problems(START))


class Texts(unittest.TestCase):
    def test_what_is_about_somebody_is_found(self):
        for text in ("write to somebody@mail.example", "xuid 2533274800000001", "/home/somebody/Games",
                     "/Users/somebody", "http://192.168.1.20:8080", "XBL3.0 x=1", "eyJhbGciOiJSUzI1NiJ9"):
            with self.subTest(text=text):
                self.assertEqual(len(readme_check.text_problems(text)), 1)

    def test_examples_and_versions_pass(self):
        text = "/home/player/xbox-games /home/me/Ferestre.AppImage 1.2.0.0 11.0.20261223.1 10.0.26100.1 libSDL2-2.0.so.0"
        self.assertEqual(readme_check.text_problems(text), [])

    def test_private_words_are_whole_words(self):
        self.assertEqual(readme_check.text_problems("Hello ana, bye", {"Ana"}), ["a private word: Ana"])
        self.assertEqual(readme_check.text_problems("Bananas", {"Ana"}), [])


class Repository(unittest.TestCase):
    def test_the_readme_and_its_pictures(self):
        readme = (REPO / "README.md").read_text()
        self.assertEqual(readme_check.text_problems(readme), [])
        for path in sorted((REPO / "docs/screenshots").glob("*.png")):
            with self.subTest(picture=path.name):
                self.assertEqual(readme_check.png_problems(path.read_bytes()), [])
                self.assertIn(path.stem, screenshots.SHOTS, "nothing makes this picture")
        for name in re.findall(r"docs/screenshots/([\w.-]+)", readme):
            with self.subTest(link=name):
                self.assertTrue((REPO / "docs/screenshots" / name).is_file())

    def test_nobody_can_have_these_gamertags(self):
        for name in screenshots.FACES:
            self.assertGreater(len(name), screenshots.LONGEST_GAMERTAG, name)

    def test_every_picture_has_a_scene(self):
        for name in screenshots.SHOTS:
            scene = screenshots.BarScene if name in screenshots.BAR else screenshots.Scene
            self.assertTrue(hasattr(scene, "scene_" + name.replace("-", "_")), name)


if __name__ == "__main__":
    unittest.main()
