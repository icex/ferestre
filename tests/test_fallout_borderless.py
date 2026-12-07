#!/usr/bin/env python3
"""Fallout's installed and per-player INIs are migrated without changing other settings."""
import importlib.util
from pathlib import Path
import tempfile
import unittest

SCRIPT = Path(__file__).resolve().parents[1] / "scripts/fallout-borderless.py"
SPEC = importlib.util.spec_from_file_location("fallout_borderless", SCRIPT)
fallout = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(fallout)

STOCK = (
    b"[MAIN]\r\nSCR_WIDTH=1024\r\nSCR_HEIGHT=768\r\nWINDOWED=0\r\n"
    b"WINDOWED_FULLSCREEN=0\r\n[INPUT]\r\nALT_MOUSE_INPUT=0\r\n"
    b"[OTHER]\r\nWINDOWED=0 ; do not change\r\n"
)


class FalloutBorderless(unittest.TestCase):
    def test_migrates_stock_and_preserves_a_custom_resolution(self):
        with tempfile.TemporaryDirectory(dir="/var/tmp") as tmp:
            game = Path(tmp) / "game"
            default = game / "Fallout 1 Spanish/f1_res.ini"
            default.parent.mkdir(parents=True)
            default.write_bytes(STOCK)
            prefix = Path(tmp) / "prefix"
            custom = prefix / ("pfx/drive_c/users/steamuser/AppData/Roaming/Fallout/" + "a" * 32) / "f1_res.ini"
            custom.parent.mkdir(parents=True)
            custom.write_bytes(STOCK.replace(b"SCR_WIDTH=1024", b"SCR_WIDTH=1234"))

            fallout.migrate_install(game, prefix)
            self.assertIn(b"SCR_WIDTH=1024\r\nSCR_HEIGHT=768\r\n", default.read_bytes())
            self.assertIn(b"SCR_WIDTH=1234\r\nSCR_HEIGHT=768\r\n", custom.read_bytes())
            for ini in (default, custom):
                data = ini.read_bytes()
                self.assertIn(b"WINDOWED=1\r\nWINDOWED_FULLSCREEN=1\r\n", data)
                self.assertIn(b"ALT_MOUSE_INPUT=1\r\n", data)
                self.assertIn(b"[OTHER]\r\nWINDOWED=0 ; do not change\r\n", data)
            edited = custom.read_bytes().replace(b"ALT_MOUSE_INPUT=1", b"ALT_MOUSE_INPUT=0")
            custom.write_bytes(edited)
            fallout.migrate_install(game, prefix)
            self.assertEqual(custom.read_bytes(), edited)


if __name__ == "__main__":
    unittest.main()
