"""Judge a log of a test program: verify.py LOG. Exit code 0 if the program went on as it was.

The numbers of the lines go on without a gap or a new start, and no line has an error. judge.exe
makes a secret at its start and writes down its SHA-256; it tells the secret only when it is asked
to, and only the memory that came back knows it."""
import hashlib, os, re, sys, time

path = sys.argv[1]
lines = open(path).read().splitlines()


def judge():
    global lines
    ask = os.path.join(os.path.dirname(path), 'challenge.txt')
    if not os.path.exists(ask):
        with open(ask, 'w') as f:
            f.write(os.urandom(8).hex() + '\n')
    for _ in range(60):
        lines = open(path).read().splitlines()
        told = [line for line in lines if line.startswith('REVEAL')]
        if told:
            break
        time.sleep(1)
    else:
        return print('it does not tell the secret')
    starts = [line for line in lines if line.startswith('START')]
    commitment = starts[0].split()[-1]
    secret = bytes.fromhex(told[-1].split()[2])
    opens = hashlib.sha256(secret).hexdigest() == commitment
    link, steps, right = bytes.fromhex(commitment), 0, 0
    for line in lines:
        step = re.search(r' n (\d+) .*chain (\w+) mem passes', line)
        if step:
            steps += 1
            link = hashlib.sha256(link + secret).digest()
            right += int(step[1]) == steps and link.hex() == step[2]
    bad = [line for line in lines if re.search(r'bad [1-9]|FAILED|REMOVED', line)]
    print('starts', len(starts), 'commitment opens:', opens, 'steps right', right, 'of', steps, 'bad lines', bad[:3])
    return len(starts) == 1 and opens and right == steps > 0 and not bad


def window():
    frames = [int(found[1]) for line in lines if (found := re.search(r'frames (\d+)', line))]
    print('frames', frames[-1], 'lines', len(frames))
    return all(a < b for a, b in zip(frames, frames[1:]))


def check():
    numbers = [int(line.split()[0]) for line in lines if line.split()[0].isdigit()]
    bad = [line for line in lines if re.search(r'bad [1-9]|tid [1-9]|error', line)]
    print('lines', len(numbers), 'last', numbers[-1], 'bad', bad[:3])
    return numbers == list(range(numbers[0], numbers[0] + len(numbers))) and not bad


name = os.path.basename(path)
sys.exit(not {'judge.log': judge, 'win.log': window}.get(name, check)())
