#!/usr/bin/env python3
"""lets-go.py DIR [--times N] COMMAND...: whether a desktop gives back a game's pictures.

COMMAND is a Windows program with a window, on Wayland, with a Wine that can let go of it
(in-desktop.sh, in-wine.sh with IN_WINDOW=1). This asks it to, as ferestre-room does, looks
who still has its pictures (dma-bufs) and has it come back. It stops and changes nothing, so
any card and driver will do. The program's own result has to be good too.
"""
import glob, hashlib, os, re, secrets, shutil, signal, subprocess, sys, time
from pathlib import Path

args = sys.argv[1:]
base = Path(args.pop(0)).resolve()
times = 3
if args[0] == '--times':
    times = int(args[1])
    args = args[2:]
away = base / 'asks'
shutil.rmtree(away, ignore_errors=True)
away.mkdir(mode=0o700)
chain = [secrets.token_bytes(32)]
for _ in range(2 * times + 1):
    chain.append(hashlib.sha256(chain[-1]).digest())
key = chain.pop()
game = subprocess.Popen(args, env=dict(os.environ, FERESTRE_AWAY_DIR=str(away), FERESTRE_AWAY_KEY=key.hex()),
                        start_new_session=True)


def fail(text):
    print('lets-go: BAD,', text, flush=True)
    os.killpg(game.pid, signal.SIGKILL)
    sys.exit(1)


def who():
    """All programs that this user may look at and that have one of them."""
    wanted = {number for number, _ in files()[0]}
    found = {}
    for path in glob.glob('/proc/[0-9]*/fdinfo/*'):
        try:
            told = dict(re.findall(r'^(\w+):\s*(.*)$', Path(path).read_text(), re.M))
            if told.get('ino') in wanted and 'exp_name' in told:
                pid = path.split('/')[2]
                name = Path(f'/proc/{pid}/comm').read_text().strip()
                found[name, pid] = found.get((name, pid), 0) + 1
        except OSError:
            pass
    return found


def wait(text, seconds, done):
    began = time.monotonic()
    while not done():
        if game.poll() is not None:
            fail(f'the program ended while waiting: {text}')
        if time.monotonic() - began > seconds:
            print('lets-go: others have', held(), 'descriptors:', who(), flush=True)
            fail(f'not within {seconds} s: {text}')
        time.sleep(0.01)
    return time.monotonic() - began


def ours():
    """What was started by this: Wine's programs leave the tree, but keep the environment."""
    mark = f'FERESTRE_AWAY_KEY={key.hex()}'.encode()
    for path in glob.glob('/proc/[0-9]*/environ'):
        try:
            if mark in Path(path).read_bytes():
                yield path.split('/')[2]
        except OSError:
            pass


def files():
    """Its pictures, by number: how many have it, and how many of these are descriptors of
    the program. And how many syncobj and sync files there are."""
    pictures, syncs, points = {}, 0, 0
    for pid in ours():
        for path in glob.glob(f'/proc/{pid}/fd/*'):
            try:
                link = os.readlink(path)
                if link.startswith('/dmabuf:'):
                    info = Path(path.replace('/fd/', '/fdinfo/')).read_text()
                    told = dict(re.findall(r'^(\w+):\s*(.*)$', info, re.M))
                    number = told['ino'], told['exp_name']
                    one = pictures.setdefault(number, [0, 0])
                    one[0] = int(told['count'])
                    one[1] += 1
                syncs += 'syncobj' in link
                points += 'sync_file' in link
            except (OSError, KeyError):
                pass
    return pictures, syncs, points


def answers(wanted):
    all = [path for path in away.glob('display.*') if Path(f'/proc/{path.name.split(".")[1]}').exists()]
    return all and all_are(all, wanted)


def all_are(paths, wanted):
    return all(path.read_text().strip() == wanted for path in paths)


def ask():
    (away / 'new').write_text(chain.pop().hex())
    (away / 'new').rename(away / 'ask')


def held():
    """Pictures of the card that somebody else has: its own object, its own number for it and
    its descriptors count, and nothing else may."""
    return [f'{count} for {own}' for (_, driver), (count, own) in files()[0].items()
            if driver != 'udmabuf' and count != own + 2]


# With software drawing (SOFTWARE=1, as in-desktop.sh) there may be no pictures to look at.
if os.environ.get('SOFTWARE'):
    time.sleep(5)
else:
    wait('a window', 60, held)
time.sleep(2)
for _ in range(times):
    pictures, syncs, points = files()
    kinds = sorted({driver for _, driver in pictures})
    print(f'lets-go: {len(pictures)} pictures ({", ".join(kinds)}), {syncs} syncobj files, {points} sync files, '
          f'others have {len(held())}', flush=True)
    ask()
    took = wait('it lets go', 10, lambda: answers('away'))
    more = wait('the desktop gives its pictures back', 10, lambda: not held())
    pictures, syncs, points = files()
    print(f'lets-go: ok, away in {took * 1000:.0f} ms, all given back {more * 1000:.0f} ms later; '
          f'left are {len(pictures)} pictures, {syncs} syncobj files, {points} sync files', flush=True)
    time.sleep(1)
    ask()
    wait('it comes back', 20, lambda: answers('here'))
    time.sleep(1.5)
status = game.wait()
print('lets-go: the program ended with', status, flush=True)
sys.exit(status)
