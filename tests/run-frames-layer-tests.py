#!/usr/bin/env python3
"""The in-game bar's frame counter layer, against real Vulkan drivers.

    tests/run-frames-layer-tests.py [--reader BIN] [--device NAME]... [--cost]
                                    [--wine DXVK] [--only mock|cost|wine]

Builds native/bar-layer and two test programs into a scratch directory, then:

- runs tests/frames_layer_mock.c, the layer against a stand-in driver: files
  it must refuse, failed presents, several windows, threads and processes;
- presents a known number of frames at known rates (tests/frames_present.c)
  on each --device (part of a Vulkan device name, such as llvmpipe or Intel;
  default llvmpipe) and checks that the count is exact and the rate within
  2%, with the validation layer silent;
- checks how the layer is found: only when asked for, next to the player's
  own settings, and not when the player disables it;
- with --wine, presents from a Direct3D 11 program (tests/frames_d3d11.c)
  under Wine, through the DXVK release unpacked in DXVK, in an Xvfb;
- with --cost, compares unlimited frame rates with and without it.

--reader is the built `frames` example of ferestre-core; its numbers are then
checked too, and it gives the environment:

    cargo build -p ferestre-core --example frames

Needs cc, the Vulkan and xcb headers, a Vulkan driver, Xvfb, and the Khronos
validation layer; for --wine also wine and x86_64-w64-mingw32-gcc. Presents
only to a headless surface, or to an Xvfb it starts itself where the driver has
none (older Mesa). `--only mock`, which CI runs, is the first part alone and
needs no more than cc and the Vulkan headers. Meant for a container, see
docs/TESTING.md. Exits 1 if a check fails.
"""
import argparse
import json
import os
from pathlib import Path
import shutil
import statistics
import struct
import subprocess
import sys
import tempfile
import time

REPO = Path(__file__).resolve().parent.parent
# Whatever this machine sets must not decide the result.
CLEAN = {
    key: value
    for key, value in os.environ.items()
    if not key.startswith(("VK_", "FERESTRE_", "DISABLE_", "ENABLE_"))
    and key not in ("DISPLAY", "WAYLAND_DISPLAY", "XDG_DATA_DIRS")
}
failed = []


def check(ok, text):
    print(("ok   " if ok else "FAIL ") + text, flush=True)
    if not ok:
        failed.append(text)
    return ok


class Counter:
    """One launch's private directory, read without the code under test."""

    def __init__(self, work):
        self.dir = Path(tempfile.mkdtemp(prefix="bar-", dir=work))
        (self.dir / "frames").write_bytes(b"FBFR" + struct.pack("<I", 1) + bytes(4088))

    def read(self):
        data = (self.dir / "frames").read_bytes()
        total, pid, following = struct.unpack_from("<QII", data, 8)
        ring = struct.unpack_from("<256Q", data, 64)
        times = [ring[n % 256] for n in range(max(0, total - 256), total)]
        return total, pid, following, times

    def rate(self):
        times = self.read()[3]
        return (len(times) - 1) * 1e9 / (times[-1] - times[0])


class Suite:
    def __init__(self, work, reader):
        self.work = work
        self.reader = reader
        self.layer = work / "layer"
        self.present = work / "frames_present"
        self.display = None

    def layer_env(self, base):
        """What the launcher adds; from the launcher's own code when built."""
        if self.reader:
            out = subprocess.run([self.reader, "env", self.layer], env=base, check=True,
                                 capture_output=True, text=True).stdout
            return dict(line.split("=", 1) for line in out.splitlines())
        return {"FERESTRE_BAR_FRAMES": "1",
                "XDG_DATA_DIRS": f"/usr/local/share:/usr/share:{self.layer}/share"}

    def reading(self, counter):
        out = subprocess.run([self.reader, "read", counter.dir], check=True,
                             capture_output=True, text=True).stdout
        return json.loads(out)

    def start(self, *args, counter=None, layer=True, extra=None):
        env = dict(CLEAN, **(extra or {}))
        if self.display:
            env["DISPLAY"] = self.display
        if counter:
            env["FERESTRE_BAR_DIR"] = str(counter.dir)
        if layer:
            env.update(self.layer_env(env))
        command = [self.present, *map(str, args)]
        return subprocess.Popen(command, env=env, stdout=subprocess.PIPE,
                                stderr=subprocess.PIPE, text=True)

    def run(self, *args, watch=False, counter=None, **kwargs):
        process = self.start(*args, counter=counter, **kwargs)
        readings = []
        if watch and self.reader:
            while process.poll() is None:
                readings.append(self.reading(counter))
                time.sleep(0.2)
        out, err = process.communicate(timeout=120)
        if process.returncode:
            raise RuntimeError(f"{' '.join(map(str, process.args))}: {process.returncode}\n{err}")
        # The validation layer writes to stdout when nobody listens to it.
        return json.loads(out.splitlines()[-1]), err, readings


def mock(suite):
    for bits in (64, 32):
        library = suite.layer / f"lib{bits}/libferestre_frames.so"
        if not library.exists():
            print(f"--   {bits}-bit layer: not built here")
            continue
        program = suite.work / f"mock{bits}"
        subprocess.run(["cc", f"-m{bits}", "-O2", "-Wall", "-Werror", "-o", program,
                        REPO / "tests/frames_layer_mock.c", "-rdynamic", "-ldl", "-lpthread"], check=True)
        room = Path(tempfile.mkdtemp(prefix="mock-", dir=suite.work))
        result = subprocess.run([program, library, room], text=True, capture_output=True,
                                env=dict(CLEAN, FRAMES_MOCK_COST="1"), timeout=110)
        print(result.stdout, end="")
        check(result.returncode == 0, f"{bits}-bit layer against the stand-in driver"
              + (f" (exit {result.returncode}) {result.stderr}" if result.returncode else ""))


def known_rates(suite, base):
    # An X server copies every software frame itself, and is not that fast.
    for rate in (30, 60, 144, 500) if "headless" in base else (30, 60, 144):
        counter = Counter(suite.work)
        frames = max(300, rate * 3)
        result, _, readings = suite.run(*base, "--size", "320x240", "--rate", rate,
                                        "--frames", frames, counter=counter, watch=True)
        total, pid, following, times = counter.read()
        check(total == result["presents"] == frames and following == total % 256
              and pid == result["pid"], f"{rate} Hz: {total} counted of {frames} presented")
        measured = counter.rate()
        check(abs(result["fps"] - rate) / rate < 0.02,
              f"{rate} Hz: the test program kept it up, {result['fps']:.2f} by its own clock")
        check(abs(measured - rate) / rate < 0.02, f"{rate} Hz: file says {measured:.2f}")
        check(all(b >= a for a, b in zip(times, times[1:])), f"{rate} Hz: times in order")
        live = [r for r in readings if r["state"] == "live" and r["total"] >= rate]
        if suite.reader and check(live, f"{rate} Hz: the reader saw it live"):
            # One reading is the last second as it was, and on a busy machine
            # the test program itself stalls and catches up. So the usual one
            # is held to the rate, and the last one to the file.
            usual = statistics.median(r["fps"] for r in live)
            worst = max((r["fps"] for r in live), key=lambda fps: abs(fps - rate))
            check(abs(usual - rate) / rate < 0.02,
                  f"{rate} Hz: median of {len(live)} readings {usual:.2f} FPS (worst {worst:.2f})")
            last = suite.reading(counter)
            second = [t for t in times if times[-1] - t <= 1e9]
            slowest = sorted((b - a for a, b in zip(times, times[1:])), reverse=True)[:3]
            check(last["state"] == "live"
                  and abs(last["frame_ms"] * 1e6 * (len(second) - 1) - (second[-1] - second[0]))
                  < len(second)
                  and abs(last["low_ms"] * 1e6 - sum(slowest) / 3) < 2,
                  f"{rate} Hz: the last reading, {last.get('fps', 0):.2f} FPS and 1% low "
                  f"{last.get('low_ms', 0):.3f} ms, is what the file holds")


def beside_an_idle_window(suite, base):
    """A game, and a larger window of another process that hardly presents."""
    for idle, first in ((1.25, "game"), (0.8, "game"), (1.25, "idle"), (0.8, "idle")):
        name = f"a larger window at {idle} Hz, {first} first"
        counter = Counter(suite.work)
        other = (*base, "--size", "1280x720", "--rate", idle, "--frames", 12)
        game = (*base, "--size", "640x360", "--rate", 60, "--frames", 420)
        both = {}
        for turn in ("game", "idle") if first == "game" else ("idle", "game"):
            both[turn] = suite.start(*(game if turn == "game" else other), counter=counter)
            until = time.monotonic() + 20
            while counter.read()[0] < 2 and time.monotonic() < until:
                time.sleep(0.05)
        time.sleep(1.5)
        readings, pids = [], []
        while both["game"].poll() is None:
            pids.append(counter.read()[1])
            if suite.reader:
                readings.append(suite.reading(counter))
            time.sleep(0.2)
        total = counter.read()[0]
        alive = both["idle"].poll() is None
        both["idle"].terminate()
        both["idle"].communicate(timeout=20)
        out, err = both["game"].communicate(timeout=20)
        if not check(both["game"].returncode == 0 and alive, f"{name}: both ran {err.strip()}"):
            continue
        said = json.loads(out.splitlines()[-1])
        check(len(pids) > 5 and set(pids) == {both["game"].pid},
              f"{name}: the game had the file in {pids.count(both['game'].pid)} of "
              f"{len(pids)} looks")
        if first == "game":
            check(total == said["presents"] == 420, f"{name}: {total} counted of 420")
        if readings:
            usual = statistics.median(r.get("fps", 0) for r in readings)
            check(all(r["state"] == "live" for r in readings) and abs(usual - 60) / 60 < 0.02,
                  f"{name}: {len(readings)} readings, all live, median {usual:.2f} FPS")


def other_counts(suite, base):
    counter = Counter(suite.work)
    result, _, _ = suite.run(*base, "--size", "64x64", "--rate", 0, "--frames", 5000,
                              counter=counter)
    check(counter.read()[0] == 5000, f"unlimited, {result['fps']:.0f} FPS: "
          f"{counter.read()[0]} counted of 5000")
    counter = Counter(suite.work)
    suite.run(*base, "--size", "320x240", "--rate", 120, "--frames", 360,
              "--windows", 3, counter=counter)
    total = counter.read()[0]
    check(total == 360 and abs(counter.rate() - 120) / 120 < 0.02,
          f"three windows at 120 Hz: {total} counted, {counter.rate():.2f} Hz")
    counter = Counter(suite.work)
    checked = (*base, "--size", "320x240", "--rate", 120, "--frames", 240, "--validate")
    _, before, _ = suite.run(*checked, layer=False)
    result, after, _ = suite.run(*checked, counter=counter)
    # What the loader or driver says without the layer too is not about it.
    new = without_wrong_class(set(after.splitlines()) - set(before.splitlines()))
    check(result["khronos"] and not new and counter.read()[0] == 240,
          f"validation layer loaded, nothing new to say {new}, {counter.read()[0]} counted")


def without_wrong_class(lines):
    """A loader too old for "library_arch" tries the other word size, says so
    in its log and goes on. Say that it did, and drop it."""
    wrong = {line for line in lines if "wrong ELF class" in line}
    if wrong:
        print("--   an old loader: it tried the layer of the other word size")
    return sorted(set(lines) - wrong)


def build_present(output, bits=64):
    return subprocess.run(["cc", f"-m{bits}", "-O2", "-Wall", "-Werror", "-o", output,
                           REPO / "tests/frames_present.c", "-lvulkan", "-lxcb", "-lpthread"],
                          capture_output=bits == 32, check=bits == 64).returncode == 0


def small_words(suite, base):
    """A 32-bit program through a 32-bit loader, as an old game would be."""
    program = suite.work / "frames_present32"
    if not (suite.layer / "lib32").is_dir() or not build_present(program, 32):
        print("--   32-bit program: no 32-bit Vulkan loader or xcb here")
        return
    suite.present, native = program, suite.present
    try:
        try:
            suite.run(*base, "--frames", 2, layer=False)
        except RuntimeError as error:
            print(f"--   32-bit program: does not run here without the layer ({error})")
            return
        counter = Counter(suite.work)
        result, _, _ = suite.run(*base, "--size", "320x240", "--rate", 60, "--frames", 300,
                                 counter=counter)
        check(counter.read()[0] == result["presents"] == 300
              and abs(counter.rate() - 60) / 60 < 0.02,
              f"32-bit program: {counter.read()[0]} counted of 300, {counter.rate():.2f} Hz")
    finally:
        suite.present = native


def discovery(suite, base):
    args = (*base, "--size", "320x240", "--rate", 0, "--frames", 50)

    def counted(**kwargs):
        counter = Counter(suite.work)
        result, err, _ = suite.run(*args, counter=counter, **kwargs)
        return counter.read()[0], err, result["khronos"]

    check(counted(layer=False)[0] == 0, "not asked for: not loaded")
    hidden = {"XDG_DATA_DIRS": f"/usr/share:{suite.layer}/share"}
    total, err, _ = counted(layer=False, extra=dict(hidden, VK_LOADER_DEBUG="all"))
    check(total == 0 and "libferestre_frames" not in "".join(
        line for line in err.splitlines() if "oading layer library" in line),
        "found but not enabled: not loaded")
    check(counted(extra={"DISABLE_FERESTRE_BAR_FRAMES": "1"})[0] == 0, "its own off switch works")
    total, err, _ = counted(extra={"VK_LOADER_DEBUG": "all"})
    noise = without_wrong_class(line for line in err.splitlines() if "erestre_frames" in line
                                and ("ERROR" in line or "WARN" in line or "invalid" in line))
    check(total == 50 and not noise, f"the loader has no complaint {noise}")
    # The player's own explicit layer goes on working next to it.
    total, err, khronos = counted(extra={"VK_INSTANCE_LAYERS": "VK_LAYER_KHRONOS_validation",
                                         "VK_LOADER_DEBUG": "layer"})
    check(total == 50 and khronos,
          "the player's VK_INSTANCE_LAYERS is loaded too")
    if suite.reader and "Enabled By: " in err:
        # Loaders that log this also know these variables.
        check(counted(extra={"VK_LOADER_LAYERS_DISABLE": "~implicit~"})[0] == 0,
              "the player's VK_LOADER_LAYERS_DISABLE wins")
        own = suite.work / "own-layers"
        own.mkdir()
        check(counted(extra={"VK_IMPLICIT_LAYER_PATH": str(own)})[0] == 50,
              "found next to the player's VK_IMPLICIT_LAYER_PATH")
    # A game that goes on after its launcher has cleaned up.
    counter = Counter(suite.work)
    shutil.rmtree(counter.dir)
    result, _, _ = suite.run(*args, counter=counter)
    check(result["presents"] == 50, "no directory: the game runs")


def wine(suite, dxvk, devices):
    program = suite.work / "frames_d3d11.exe"
    subprocess.run(["x86_64-w64-mingw32-gcc", "-O2", "-Wall", "-Werror", "-o", program,
                    REPO / "tests/frames_d3d11.c", "-ld3d11", "-ldxgi", "-ldxguid", "-lwinmm"],
                   check=True)
    # Xvfb has no DRI3, so a real GPU has to hand its frames over by copy.
    env = dict(CLEAN, DISPLAY=suite.display, MESA_VK_WSI_DEBUG="sw", WINEPREFIX=str(suite.work / "prefix"),
               WINEDEBUG="-all", WINEDLLOVERRIDES="mscoree,mshtml,winedbg.exe=;d3d11,dxgi=n",
               DXVK_LOG_LEVEL="none", MESA_LOG="null")
    # A Wine virtual desktop has a refresh rate. Xvfb has none, and DXVK
    # divides by it.
    explorer = r"HKCU\Software\Wine\Explorer"
    for command in (["wineboot", "-i"],
                    ["wine", "reg", "add", explorer, "/v", "Desktop", "/d", "Default", "/f"],
                    ["wine", "reg", "add", explorer + r"\Desktops", "/v", "Default",
                     "/d", "1024x768", "/f"],
                    ["wineserver", "-w"]):
        subprocess.run(command, env=env, check=True, timeout=110,
                       stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    for name in ("d3d11.dll", "dxgi.dll"):
        shutil.copy(dxvk / "x64" / name, suite.work / "prefix/drive_c/windows/system32" / name)
    try:
        for device in devices:
            for frames, rate in ((300, 60), (600, 144), (2000, 0)):
                counter = Counter(suite.work)
                run = dict(env, FERESTRE_BAR_DIR=str(counter.dir), DXVK_FILTER_DEVICE_NAME=device)
                run.update(suite.layer_env(run))
                result = subprocess.run(["wine", program, str(frames), str(rate)], env=run,
                                        text=True, capture_output=True, timeout=110)
                name = f"DXVK on {device}, {rate or 'unlimited'} Hz"
                if not check(result.returncode == 0,
                             f"{name}: ran {result.stdout.strip()}"
                             + (f" exit {result.returncode} {result.stderr.strip()}"
                                if result.returncode else "")):
                    break
                said = json.loads(result.stdout.splitlines()[-1])
                total = counter.read()[0]
                check(total == said["presents"] == frames, f"{name}: {total} counted of {frames}")
                if rate and total > 1:
                    # DXVK presents on its own thread, a little later.
                    check(abs(said["fps"] - rate) / rate < 0.02,
                          f"{name}: the game kept it up, {said['fps']:.2f} by its own clock")
                    check(abs(counter.rate() - said["fps"]) / said["fps"] < 0.02,
                          f"{name}: file says {counter.rate():.2f}")
    finally:
        subprocess.run(["wineserver", "-k"], env=env, check=False)


def cost(suite, base):
    fps = {True: [], False: []}
    calls = {True: [], False: []}
    for turn in range(40):
        # In turn, and each first as often as the other, so that a change in
        # the machine's clock or load falls on both.
        for layer in (True, False) if turn % 2 else (False, True):
            result, _, _ = suite.run(*base, "--size", "64x64", "--rate", 0, "--frames", 10000,
                                     counter=Counter(suite.work), layer=layer)
            fps[layer].append(result["fps"])
            # The median call of a run: one that was not interrupted.
            calls[layer].append(result["present_ns"])
    for name, values in (("FPS", fps), ("ns a present call", calls)):
        off, on = (statistics.median(values[layer]) for layer in (False, True))
        spread = statistics.quantiles(values[False], n=4)
        print(f"     {name}: {off:.0f} without, {on:.0f} with ({(on - off) / off:+.2%}); "
              f"without varies {spread[0]:.0f} to {spread[2]:.0f} (middle half)")
    added = [on - off for off, on in zip(calls[False], calls[True])]
    low, middle, high = statistics.quantiles(added, n=4)
    # 2 microseconds is 0.05% of a frame at 240 FPS.
    check(middle < 2000, f"the layer adds {middle:.0f} ns a present, median of {len(added)} "
          f"pairs of runs (middle half {low:.0f} to {high:.0f})")


def start_x(suite):
    read, write = os.pipe()
    server = subprocess.Popen(["Xvfb", "-displayfd", str(write), "-screen", "0", "1280x720x24",
                               "-nolisten", "tcp"], pass_fds=[write], stderr=subprocess.DEVNULL)
    os.close(write)
    with os.fdopen(read) as pipe:
        suite.display = ":" + pipe.readline().strip()
    return server


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--reader", type=Path)
    parser.add_argument("--device", action="append")
    parser.add_argument("--cost", action="store_true")
    parser.add_argument("--wine", type=Path, metavar="DXVK")
    parser.add_argument("--only", choices=["mock", "cost", "wine"], help="just that part")
    options = parser.parse_args()
    reader = options.reader.resolve() if options.reader else None
    with tempfile.TemporaryDirectory(prefix="ferestre-frames-", dir="/var/tmp") as work:
        suite = Suite(Path(work), reader)
        subprocess.run([REPO / "native/bar-layer/build.sh", suite.layer], check=True)
        if options.only != "mock":
            build_present(suite.present)
        if options.only in (None, "mock"):
            mock(suite)
        server = None
        try:
            devices = options.device or ["llvmpipe"]
            for number, device in enumerate(devices if options.only not in ("mock", "wine") else []):
                base = ("--device", device, "--surface", "headless")
                try:
                    result, _, _ = suite.run(*base, "--frames", 2, layer=False)
                except RuntimeError as error:
                    print(f"--   {device}: no headless surface, using Xvfb ({error})")
                    server = server or start_x(suite)
                    base = ("--device", device, "--surface", "xcb")
                    result, _, _ = suite.run(*base, "--frames", 2, layer=False)
                print(f"== {result['device']}, {base[-1]} surface")
                if not options.only:
                    known_rates(suite, base)
                    other_counts(suite, base)
                    beside_an_idle_window(suite, base)
                    if number == 0:
                        discovery(suite, base)
                        small_words(suite, base)
                if options.cost or options.only == "cost":
                    cost(suite, base)
            if options.wine and options.only not in ("mock", "cost"):
                server = server or start_x(suite)
                wine(suite, options.wine.resolve(), devices)
        finally:
            if server:
                server.terminate()
                server.wait()
    print(f"{len(failed)} failed" if failed else "ALL PASSED")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
