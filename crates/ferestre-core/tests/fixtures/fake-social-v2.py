#!/usr/bin/env python3
"""A stand-in for the Xodus client's `social` commands (capabilities social-v2,
social-search-v1 and add-friend-v1), with invented people. fake-social-client.sh
hands them on to this; another stand-in can do the same:

    fake-social-v2.py FOLDER --profile PLAYER social COMMAND [--language L]
    fake-social-v2.py FOLDER --init      write world.json and end

It keeps two accounts, ANNA (ab...) and BEN (cd...), in FOLDER/world.json, which
is made at the first call and can be changed at any time. Changes are kept: who
is accepted is a friend in the next answer, for that account alone.

FOLDER/social.json, if it is there, says what goes wrong, by command and for all
or for one account ("friends", or "friends cdcd..."; the second wins):

    {"friends": {"wait": 2.5},                      a slow answer
     "search": {"until": "go"},                     one that waits for FOLDER/go
     "accept": {"code": "timeout"},                 a failure, see below
     "decline": {"changed": true},                  nothing to decline any more
     "conversations": {"code": "throttled", "retry_after": 90},
     "parties": {"refresh_after": 30},
     "requests": {"raw": "not json"},
     "send-message": {"answers_after": 1},          done at once, and said later
     "send-message": {"answers_until": "go"}}      the same, when FOLDER/go is there

    "outcome": "unknown" is said for a write that fails, unless it is given; with
    "done": true the write is made all the same.

FOLDER/asked gets a line for each call: when, the account, the command and what
came in on stdin.

`social chat-session` (capability chat-session-v1) is one process for an open
chat. What it is asked goes through the same rules and gets the same lines in
"asked", after one of its own. FOLDER/sessions says when each began, got SIGTERM
and ended.
As the client does, it finishes what it was given when stdin closes, and only the
message on its way at SIGTERM.

    {"chat-session": {"code": "sign-in-failed"}}    it cannot begin
    {"chat-session": {"dies": "send-message"}}      it is gone when it gets that
"""
import datetime
import fcntl
import json
import os
from pathlib import Path
import queue
import signal
import sys
import threading
import time

ANNA, BEN = 'ab' * 16, 'cd' * 16
ONE_PERSON = {'person', 'conversation', 'accept', 'decline', 'add-friend', 'remove-friend', 'favorite',
              'unfavorite', 'block', 'unblock', 'send-message'}
# These read a line from stdin.
ASK = ONE_PERSON | {'mark-read', 'search'}
WRITES = ONE_PERSON - {'person', 'conversation'} | {'mark-read'}
READS = {'friends', 'requests', 'person', 'search', 'parties', 'party-invites', 'conversations', 'conversation'}
PAGE = 20
PARTY = '6f0d3c1e-0000-4000-8000-000000000001'


def person(number, tag, **more):
    return {'xuid': f'25000000000{number:05}', 'gamertag': tag, 'plain_gamertag': tag.replace('#', ''),
            'friend': False, 'favorite': False, 'request_received': False, 'request_sent': False,
            'blocked': False, 'in_party': False, **more}


def friend(number, tag, state='Offline', presence='Last seen 3d ago: Home', **more):
    return person(number, tag, friend=True, state=state, presence=presence, gamerscore=1000 + number, **more)


def message(number, text=None, sender=None, minute=0, kind='text', **more):
    part = {'kind': kind, **({'text': text} if text else {})}
    return {'id': f'12000000000000{number:05}', 'at': f'2026-12-24T10:{minute:02}:00Z', 'mine': sender is None,
            **({'sender': sender} if sender else {}), 'deleted': False, 'parts': [part], **more}


def world():
    ids = [f'25000000000{number:05}' for number in range(100)]
    long = [message(100 + n, f'Message {n}', ids[4] if n % 3 else None, n // 4) for n in range(45)]
    anna = {
        'people': [
            friend(1, 'Amber Fox#118', 'Online', 'Example Quest: In the lobby', real_name='Mira L.', in_party=True,
                   party={'id': PARTY, 'join': 'followed', 'count': 2}, title={'id': '5', 'is_game': True}),
            friend(2, 'QuietMaple#204', 'Online', 'Home', favorite=True, real_name='Ann Example',
                   bio='Evenings only\nand weekends', location='Lakeside', friends=31, followers=10, following=12),
            friend(3, 'Slow Comet', favorite=True),
            friend(4, 'Ștefan 猫#7', 'Away', 'Sandbox Harbour:'),
            friend(5, 'Zinc Otter', presence=None, state=None),
            person(20, 'Red Kite#77', request_received=True, real_name='Lena K.'),
            person(21, 'Paper Boat#5', request_received=True),
            person(30, 'River Glass#9'),
            person(50, 'Maple Leaf#12'),
            person(51, 'Maple Syrup#40', request_sent=True),
            person(52, 'Old Maple Grove#3', blocked=True),
        ],
        'chats': [
            {'id': 'c0000000-0000-4000-8000-000000000001', 'type': 'OneToOne', 'people': [ids[2]], 'muted': False,
             'read_to': message(1)['id'], 'messages': [
                 message(1, 'Up for a round later?', None, 14),
                 message(2, 'Ready in five?', ids[2], 15),
                 message(3, None, ids[2], 16, 'picture')]},
            {'id': 'c0000000-0000-4000-8000-000000000002', 'type': 'OneToOne', 'people': [ids[4]], 'muted': True,
             'read_to': long[-1]['id'], 'messages': long},
            {'id': 'c0000000-0000-4000-8000-000000000003', 'type': 'Group', 'people': [ids[1], ids[2]],
             'muted': False, 'read_to': message(300)['id'], 'messages': [message(300, 'All of us', ids[1], 1)]},
            {'id': 'c0000000-0000-4000-8000-000000000004', 'type': 'OneToOne', 'people': [ids[30]], 'muted': False,
             'secondary': True, 'read_to': None, 'messages': [message(400, 'Hello from a stranger', ids[30], 2)]},
        ],
        'parties': [],
        'invites': [{'id': '0a1b2c3d-0000-4000-8000-00000000abcd', 'xuid': ids[1], 'gamertag': 'Amber Fox#118',
                     'at': '2026-12-24T20:30:00Z', 'expires': '2099-12-24T21:30:00Z', 'seen': False}],
    }
    ben = {
        'people': [
            friend(1, 'Amber Fox#118', 'Online', 'Example Quest: In the lobby', in_party=True,
                   party={'id': PARTY, 'join': 'followed', 'count': 2}),
            friend(40, 'Tin Whistle', 'Online', 'Harbour Race'),
            person(41, 'Cold Lantern#3', request_received=True),
        ],
        'chats': [
            {'id': 'c0000000-0000-4000-8000-000000000005', 'type': 'OneToOne', 'people': [ids[40]], 'muted': False,
             'read_to': None, 'messages': [message(500, 'Only for Ben', ids[40], 3)]},
        ],
        'parties': [{'id': PARTY, 'mine': False, 'owner': ids[1], 'joinability': 'followedByMembers', 'count': 2,
                     'members': [{'mine': False, 'xuid': ids[1], 'role': 'owner'},
                                 {'mine': True, 'role': 'member'}]}],
        'invites': [],
    }
    return {ANNA: anna, BEN: ben}


def given(value):
    return {name: field for name, field in value.items() if field is not None}


def listed(people):
    order = {'Online': 0, 'Away': 1}
    return [given(p) for p in sorted(people, key=lambda p: (order.get(p.get('state'), 2), p['gamertag'].lower()))]


def searched(people, text):
    """Those with this in their name, in an order of the service's own."""
    return [p for p in people if text.lower() in p['gamertag'].lower()][:20]


def is_unread(chat):
    others = [m['id'] for m in chat['messages'] if not m['mine']]
    return bool(others) and (chat['read_to'] is None or others[-1] > chat['read_to'])


def folder(chats):
    # The newest first, like the client.
    chats = sorted(chats, key=lambda c: c['messages'][-1]['at'] if c['messages'] else '', reverse=True)
    entries = [{'id': c['id'], 'type': c['type'], 'people': c['people'], 'unread': is_unread(c),
                'muted': c['muted'], **({'last': c['messages'][-1]} if c['messages'] else {})} for c in chats]
    return {'total': len(chats), 'unread': sum(e['unread'] for e in entries), 'truncated': False,
            'conversations': entries}


def read(me, command, asked):
    people = me['people']
    one = next((p for p in people if p['xuid'] == asked.get('xuid')), None)
    if command == 'friends':
        friends = listed(p for p in people if p['friend'])
        return {'total': len(friends), 'online': sum(f.get('state') in ('Online', 'Away') for f in friends),
                'requests_received': sum(p['request_received'] for p in people), 'partial': False,
                'refresh_after': 60, 'friends': friends}
    if command == 'requests':
        found = listed(p for p in people if p['request_received'])
        return {'total': len(found), 'partial': False, 'refresh_after': 60, 'requests': found}
    if command == 'search':
        # The service is not asked where they are.
        unasked = ('state', 'presence', 'title', 'party')
        people = [{name: field for name, field in given(p).items() if name not in unasked}
                  for p in searched(people, asked['query'])]
        return {'partial': False, 'people': people}
    if command == 'person':
        if one is None:
            return {'code': 'not-found'}
        games = one.pop('recent_games', None)
        answer = {'partial': False, 'person': given(one)}
        if one['friend']:
            answer['recent_games'] = games or [
                {'id': '5', 'name': 'Example Quest', 'last_played': '2026-12-23T20:11:00Z',
                 'achievements': {'unlocked': 12, 'total': 40, 'gamerscore': 250, 'possible_gamerscore': 1000,
                                  'percent': 25}}]
        else:
            answer['recent_games_error'] = {'code': 'forbidden'}
        return answer
    if command == 'parties':
        return {'state': 'in-party' if me['parties'] else 'none', 'refresh_after': 60, 'parties': me['parties']}
    if command == 'party-invites':
        return {'total': len(me['invites']), 'refresh_after': 60, 'invites': me['invites']}
    if command == 'conversations':
        return {'refresh_after': 60, 'primary': folder([c for c in me['chats'] if not c.get('secondary')]),
                'secondary': folder([c for c in me['chats'] if c.get('secondary')])}
    chat = next((c for c in me['chats'] if c['type'] == 'OneToOne' and c['people'] == [asked['xuid']]), None)
    if chat is None:
        return {'refresh_after': 10, 'type': 'OneToOne', 'messages': []}
    end = int(asked.get('next', len(chat['messages'])))
    start = max(end - PAGE, 0)
    return given({'refresh_after': 10, 'id': chat['id'], 'type': chat['type'], 'read_to': chat['read_to'],
                  'messages': chat['messages'][start:end], 'next': str(start) if start else None})


def write(me, command, asked):
    if command == 'send-message':
        chat = next((c for c in me['chats'] if c['people'] == [asked['xuid']]), None)
        if chat is None:
            chat = dict(id=f"c0000000-0000-4000-8000-{len(me['chats'])+100:012}", type='OneToOne',
                        people=[asked['xuid']], muted=False, read_to=None, messages=[])
            me['chats'].append(chat)
        chat['messages'].append(message(600 + len(chat['messages']), asked['text'], minute=59))
        return {'message_id': chat['messages'][-1]['id']}
    if command == 'mark-read':
        for chat in me['chats']:
            if chat['id'] == asked['conversation_id']:
                chat['read_to'] = asked['message_id']
        return {}
    one = next((p for p in me['people'] if p['xuid'] == asked['xuid']), None)
    if one is None:
        return {'status': 'changed'}
    in_the_way = ('friend', 'request_received', 'request_sent', 'blocked')
    fits = {'accept': one['request_received'], 'decline': one['request_received'],
            'add-friend': not any(one[name] for name in in_the_way),
            'remove-friend': one['friend']}.get(command, True)
    if not fits:
        now = {name: one[name] for name in ('xuid', 'gamertag', 'friend', 'favorite', 'request_received',
                                            'request_sent', 'blocked')}
        return {'status': 'changed', 'person': now}
    one.update({
        'accept': {'friend': True, 'request_received': False, 'state': 'Online', 'presence': 'Home'},
        'decline': {'request_received': False},
        'add-friend': {'request_sent': True},
        'remove-friend': {'friend': False, 'favorite': False},
        'favorite': {'favorite': True},
        'unfavorite': {'favorite': False},
        'block': {'blocked': True, 'friend': False, 'favorite': False, 'request_received': False},
        'unblock': {'blocked': False}}[command])
    return {}


def put(path, value):
    part = path.with_name(f'{path.name}.{os.getpid()}')
    part.write_text(json.dumps(value, ensure_ascii=False, indent=1))
    part.rename(path)


def one(root, player, command, asked):
    """One call: what it writes, and its exit status."""
    lock = open(root / 'world.lock', 'w')
    fcntl.flock(lock, fcntl.LOCK_EX)
    # First, as a test may change it when it sees the note.
    rule = rule_for(root, player, command)
    note(root, player, command, asked)
    if rule.get('wait'):
        fcntl.flock(lock, fcntl.LOCK_UN)
        time.sleep(rule['wait'])
        fcntl.flock(lock, fcntl.LOCK_EX)
    if rule.get('until'):
        fcntl.flock(lock, fcntl.LOCK_UN)
        wait_for(root, rule['until'])
        fcntl.flock(lock, fcntl.LOCK_EX)
    if 'raw' in rule:
        return rule['raw'], 1
    path = root / 'world.json'
    whole = json.loads(path.read_text())
    me = whole.get(player)
    if me is None:
        result = {'code': 'signed-out'}
    elif 'code' in rule:
        result = {name: rule[name] for name in ('code', 'retry_after') if name in rule}
        if rule.get('done'):
            write(me, command, asked)
    elif rule.get('changed'):
        result = {'status': 'changed'}
    elif command in READS:
        result = read(me, command, asked)
        # An invite does not outlive its time.
        now = datetime.datetime.now(datetime.timezone.utc).strftime('%Y-%m-%dT%H:%M:%SZ')
        if 'invites' in result:
            result['invites'] = [i for i in result['invites'] if i.get('expires', now) >= now]
    elif command in WRITES:
        result = write(me, command, asked)
    else:
        return None, 2
    if command in WRITES:
        put(path, whole)
    if rule.get('answers_after'):
        fcntl.flock(lock, fcntl.LOCK_UN)
        time.sleep(rule['answers_after'])
    if rule.get('answers_until'):
        fcntl.flock(lock, fcntl.LOCK_UN)
        wait_for(root, rule['answers_until'])
    if 'code' in result:
        result['status'] = 'error'
        if command in WRITES:
            result['outcome'] = rule.get('outcome', 'unknown')
    if 'refresh_after' in rule:
        result['refresh_after'] = rule['refresh_after']
    answer = {'schema': 1, 'command': f'social {command}', 'status': 'ok', **result}
    return json.dumps(answer, ensure_ascii=False), 1 if 'code' in result else 0


def note(root, player, command, asked):
    with open(root / 'asked', 'a') as file:
        file.write(json.dumps([time.time(), player, command, asked]) + '\n')


def wait_for(root, name):
    while name and not (root / name).exists():
        time.sleep(.01)


def tell(root, what):
    with open(root / 'sessions', 'a') as file:
        file.write(f'{what} {os.getpid()}\n')


def rule_for(root, player, command):
    try:
        rules = json.loads((root / 'social.json').read_text())
    except FileNotFoundError:
        rules = {}
    return rules.get(f'{command} {player}', rules.get(command, {}))


def session(root, player):
    """The process for one open chat. Messages in their order, the rest beside them."""
    def say(line):
        try:
            os.write(sys.stdout.fileno(), (line + '\n').encode())
        except BrokenPipeError:
            pass  # Nobody listens any more. The rest is done all the same.

    def serve(jobs):
        went = None
        while (job := jobs.get()) is not None:
            command = job.pop('do')
            number = job.pop('request')
            behind = job.pop('behind', None)
            if ended.is_set() or behind not in (None, went):
                line = json.dumps({'schema': 1, 'command': f'social {command}', 'status': 'error',
                                   'code': 'timeout', 'outcome': 'not-done'})
            else:
                line = one(root, player, command, job)[0]
            went = number if json.loads(line)['status'] == 'ok' else None
            say(json.dumps({'request': number, **json.loads(line)}, ensure_ascii=False))

    note(root, player, 'chat-session', json.loads(sys.stdin.readline()))
    rule = rule_for(root, player, 'chat-session')
    if 'code' in rule:
        time.sleep(rule.get('wait', 0))
        say(json.dumps({'schema': 1, 'command': 'social chat-session', 'status': 'error', **rule}))
        return 1
    tell(root, 'start')
    ended = threading.Event()
    sends, others = queue.Queue(), queue.Queue()
    threads = [threading.Thread(target=serve, args=(jobs,), daemon=True) for jobs in (sends, others)]
    for thread in threads:
        thread.start()
    signal.signal(signal.SIGTERM, lambda *_: (ended.set(), sends.put(None), tell(root, 'stop')))
    threading.Thread(target=take, args=(root, player, sends, others), daemon=True).start()
    # Python handles a signal in this thread, and another one may have got it.
    while threads[0].is_alive():
        threads[0].join(0.05)
    tell(root, 'end')
    return 0


def take(root, player, sends, others):
    """What a session is asked, until its stdin closes."""
    for line in sys.stdin:
        job = json.loads(line)
        if rule_for(root, player, 'chat-session').get('dies') == job['do']:
            # As it does when it crashes in the middle of one.
            note(root, player, job['do'], job)
            os._exit(9)
        (sends if job['do'] == 'send-message' else others).put(job)
    sends.put(None)


def main():
    root = Path(sys.argv[1])
    with open(root / 'world.lock', 'w') as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        if not (root / 'world.json').exists():
            put(root / 'world.json', world())
    if sys.argv[2] == '--init':
        return 0
    player, command = sys.argv[3], sys.argv[5]
    if command == 'chat-session':
        return session(root, player)
    asked = json.loads(sys.stdin.readline()) if command in ASK else {}
    line, status = one(root, player, command, asked)
    if line is not None:
        print(line)
    return status


if __name__ == '__main__':
    sys.exit(main())
