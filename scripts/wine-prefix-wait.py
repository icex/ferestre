#!/usr/bin/env python3
"""Wait for the Wine session on this launch's prefix to end, up to a limit.

Exits 0 when the prefix is free and 1 when something is still running in it.
`proton waitforexitandrun` waits for the same thing without a limit, so the
shim asks here first; see proton-wine-shim.sh.
"""
import importlib.util
import os
from pathlib import Path
import sys
import time


def image_view():
    """The private image view's helper, which knows how to find the session."""
    path = Path(__file__).with_name("real-path-image-view.py")
    spec = importlib.util.spec_from_file_location("real_path_image_view", path)
    module = importlib.util.module_from_spec(spec)
    sys.dont_write_bytecode = True
    spec.loader.exec_module(module)
    return module


def main():
    view = image_view()
    # Proton goes by STEAM_COMPAT_DATA_PATH and ignores a WINEPREFIX left over
    # in the environment.
    os.environ.pop("WINEPREFIX", None)
    lock = view.outside_server_lock(os.getuid())
    if lock is None:
        return 0
    deadline = time.monotonic() + float(os.environ.get("FERESTRE_PREFIX_WAIT") or view.SERVER_WAIT)
    while view.server_running(lock):
        if time.monotonic() >= deadline:
            return 1
        time.sleep(0.1)
    return 0


if __name__ == "__main__":
    sys.exit(main())
