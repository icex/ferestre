"""verify.py LOG...: whether each program went on as it was. Prints what it found."""
import hashlib, os, re, sys, time

ok = True


def judge(path):
    ask = os.path.join(os.path.dirname(path), 'challenge.txt')
    if not os.path.exists(ask):
        open(ask, 'w').write(os.urandom(8).hex() + '\n')
    asked = open(ask).read().strip()
    for _ in range(90):
        lines = open(path).read().splitlines()
        told = [line for line in lines if line.startswith('REVEAL')]
        if told:
            break
        time.sleep(1)
    else:
        return False, 'it does not tell the secret'
    starts = [line for line in lines if line.startswith('START')]
    commitment = starts[0].split()[-1]
    secret = bytes.fromhex(told[-1].split()[2])
    opens = hashlib.sha256(secret).hexdigest() == commitment and told[-1].split()[-1] == asked
    link, steps, right = bytes.fromhex(commitment), 0, 0
    for line in lines:
        step = re.search(r' n (\d+) .*chain (\w+) mem passes', line)
        if step:
            steps += 1
            link = hashlib.sha256(link + secret).digest()
            right += int(step[1]) == steps and link.hex() == step[2]
    bad = [line for line in lines if re.search(r'bad [1-9]|FAILED|REMOVED|Present [89a-f]', line)]
    return len(starts) == 1 and opens and right == steps > 0 and not bad, \
        f'starts {len(starts)}, the secret is right {opens}, steps right {right} of {steps}, bad {bad[:3]}'


def frames(path):
    lines = open(path).read().splitlines()
    numbers = [int(n) for n in re.findall(r'^.*?frame (\d+)', '\n'.join(lines), re.M)]
    wrong = [line for line in lines if re.search(r'wrong frames [1-9]|FAILED|REMOVED', line)]
    devices = sum(' device' in line for line in lines)
    return bool(numbers) and all(a <= b for a, b in zip(numbers, numbers[1:])) and not wrong and devices <= 1, \
        f'frames {numbers[:1]}..{numbers[-1:]}, starts {devices}, wrong {wrong[:2]}, last: {lines[-1]}'


def other(path):
    lines = open(path).read().splitlines()
    wrong = [line for line in lines if 'FAILED' in line]
    return not wrong and bool(lines), f'{len(lines)} lines, wrong {wrong[:2]}, last: {lines[-1]}'


for path in sys.argv[1:]:
    name = os.path.basename(path)
    size = os.path.getsize(path)
    still = name == 'gdi.log' or 'PAINT' in path    # it only answers what happens to it
    for _ in range(30):
        time.sleep(1)
        if os.path.getsize(path) > size or still:
            break
    done, said = judge(path) if name == 'judge.log' else frames(path) if name in ('game.log', 'd12.log') and not still else other(path)
    goes = os.path.getsize(path) > size or still
    ok &= done and goes
    print('RIGHT' if done and goes else 'WRONG', path, '' if goes else '(it stands still)', said)
sys.exit(not ok)
