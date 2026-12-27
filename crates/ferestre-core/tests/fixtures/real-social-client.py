#!/usr/bin/env python3
"""The Xodus client's own `social` code against stand-ins for Xbox's services.

It takes the place of fake-social-v2.py where FERESTRE_TEST_XODUS names the
client's test program (docs/TESTING.md): the same arguments, the same folder
with the same world.json and social.json, and the same line in "asked". So a
test written for the fake client runs against the real one, and what differs
between the two shows.

The program that is shipped cannot be pointed at a stand-in, on purpose. The
test program has everything of it but the sign-in and the services' addresses:
arguments, stdin, requests, reading the answers, exit status. For each call this
script is the services, on a port of this computer, in the shapes that they were
seen to use.

What social.json says goes wrong does so at the service: "throttled" is a 429,
"timeout" an answer that never comes. So "outcome" is the client's own.
"""
import fcntl
import http.server
import importlib.util
import json
import os
from pathlib import Path
import re
import signal
import subprocess
import sys
import threading
import time
import urllib.parse

spec = importlib.util.spec_from_file_location('fake', Path(__file__).resolve().with_name('fake-social-v2.py'))
fake = importlib.util.module_from_spec(spec)
sys.dont_write_bytecode = True
spec.loader.exec_module(fake)

OWN = {fake.ANNA: '2500000000090001', fake.BEN: '2500000000090002'}
STATUS = {'unauthorized': 401, 'forbidden': 403, 'throttled': 429, 'unavailable': 503, 'refused': 400,
          'not-found': 404}
NUMBERS = {'friends-full': 1012, 'people-full': 1028, 'needs-parent': 1032, 'other-list-full': 1040,
           'not-accepting': 1049}
KINDS = {'text': 'text', 'mention': 'directMention', 'link': 'weblink', 'button': 'deeplink', 'picture': 'image',
         'voice': 'voice', 'post': 'feedItem', 'game': 'title', 'code': 'fivebyfive'}


def person(p, whole=True):
    party, title = p.get('party'), p.get('title')
    raw = {'xuid': p['xuid'], 'gamertag': p['plain_gamertag'], 'uniqueModernGamertag': p['gamertag'],
           'realName': p.get('real_name', ''), 'displayPicRaw': p.get('picture'), 'gamerScore': str(p.get('gamerscore', 0)),
           'presenceState': p.get('state'), 'presenceText': p.get('presence'), 'isFavorite': p['favorite'],
           'isFriend': p['friend'], 'isFriendRequestReceived': p['request_received'],
           'isFriendRequestSent': p['request_sent'], 'presenceDetails': None, 'multiplayerSummary': None,
           'preferredColor': None, 'friendRequestSummary': None,
           'detail': {'accountTier': 'Gold', 'blocked': p['blocked'], 'bio': p.get('bio'),
                      'location': p.get('location'), 'friendCount': p.get('friends', 0),
                      'followerCount': p.get('followers', 0), 'followingCount': p.get('following', 0)}}
    if whole:
        raw['presenceDetails'] = [{'State': 'Active', 'TitleId': title['id'], 'IsPrimary': True,
                                   'IsGame': title['is_game'], 'PresenceText': p.get('presence')}] if title else []
        raw['multiplayerSummary'] = {'inParty': int(p['in_party']), 'partyDetails': [
            {'sessionRef': {'scid': 's', 'templateName': 't', 'name': party['id']}, 'status': 'active',
             'joinRestriction': party['join'], 'accepted': party['count']}] if party else []}
    return raw


def message(m, own):
    parts = [{'contentType': KINDS.get(p['kind'], p['kind']), 'version': 0,
              ('buttonText' if p['kind'] == 'button' else 'text'): p.get('text')} for p in m['parts']]
    return {'messageId': m['id'], 'timestamp': m['at'], 'sender': own if m['mine'] else m['sender'],
            'type': 'ContentMessage', 'isDeleted': m['deleted'], 'contentPayload': {'content': {'parts': parts}}}


def folder(chats, name, own):
    return {'folder': name, 'totalCount': len(chats), 'unreadCount': sum(map(fake.is_unread, chats)),
            'conversations': [
                {'conversationId': c['id'], 'type': c['type'], 'participants': [own, *c['people']], 'folder': name,
                 'readHorizon': c['read_to'] or '0', 'deleteHorizon': '0', 'isRead': not fake.is_unread(c),
                 'muted': c['muted'], 'lastMessage': message(c['messages'][-1], own) if c['messages'] else None}
                for c in chats]}


class Services:
    """What one account's requests come to."""

    def __init__(self, root, player, command, rule):
        self.root, self.player, self.command, self.rule = root, player, command, rule
        self.own = OWN.get(player)

    def for_request(self, method, address, body):
        """In a chat session each request is of another command."""
        if self.command != 'chat-session':
            return self
        command = {'POST': 'send-message', 'PUT': 'mark-read'}.get(method, 'conversation')
        rule = fake.rule_for(self.root, self.player, command)
        if method == 'POST':
            asked = {'xuid': re.search(r'xuid\((\d+)\)', address)[1], 'text': body['parts'][0]['text']}
            fake.note(self.root, self.player, 'send-message', asked)
        if '/permission/' in address or address.endswith('?maxItems=1'):
            # Before a message: whether it may go, and whether the connection works.
            rule = {}
        time.sleep(rule.get('wait', 0))
        fake.wait_for(self.root, rule.get('until'))
        return Services(self.root, self.player, command, rule)

    def answer(self, method, address, body):
        """The status, the headers and the JSON, or "never" or "hang-up"."""
        address = urllib.parse.urlsplit(address)
        path, query = address.path, urllib.parse.parse_qs(address.query)
        looks = method == 'GET' and '/xuids(' in path
        writing = self.command in fake.WRITES
        # What goes wrong does so in the main request, not in the look before it
        # or in the second half of a card.
        main = '/titles/' not in path and not (writing and method == 'GET')
        code = self.rule.get('code')
        if self.rule.get('changed') and looks:
            return 200, {}, {'people': []}
        with open(self.root / 'world.lock', 'w') as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            whole = json.loads((self.root / 'world.json').read_text())
            result = None
            if not (code and main) or self.rule.get('done'):
                result = self.serve(whole[self.player], method, path, query, body)
                if method != 'GET':
                    fake.put(self.root / 'world.json', whole)
        if code and main:
            if code in ('timeout', 'network'):
                return 'never' if code == 'timeout' else 'hang-up'
            if code == 'bad-response':
                return 200, {}, 'nonsense'
            wait = self.rule.get('retry_after')
            headers = {'Retry-After': str(wait)} if wait is not None else {}
            return STATUS.get(code, 403), headers, {'code': NUMBERS.get(code, 1)}
        if result is None or isinstance(result, int):
            return result or 404, {}, {}
        return 200, {}, result

    def serve(self, me, method, path, query, body):
        """The JSON, or a status without any, or None for what is not there."""
        people, own = me['people'], self.own
        find = lambda xuid: next((p for p in people if p['xuid'] == xuid), None)
        named = re.search(r'xuids?\((\d+)\)', path)
        named = named and named[1]
        if path.startswith('/people/users/me/people/'):
            if '/friends/' in path:
                asked = sum(p['request_received'] for p in people)
                return {'people': [person(p) for p in people if p['friend']],
                        'friendRequestSummary': {'friendRequestsReceivedCount': asked}}
            if '/search/' in path:
                return {'people': [person(p, False) for p in fake.searched(people, query['q'][0])]}
            if '/friendrequests(received)/' in path:
                return {'people': [person(p, False) for p in people if p['request_received']]}
            return {'people': [person(p) for p in [find(named)] if p]}
        if path.startswith('/titles/'):
            if not find(named)['friend']:
                return 403
            return {'titles': [{'titleId': '5', 'name': 'Example Quest', 'displayImage': None,
                                'achievement': {'currentAchievements': 12, 'totalAchievements': 40,
                                                'currentGamerscore': 250, 'totalGamerscore': 1000,
                                                'progressPercentage': 25.0},
                                'titleHistory': {'lastTimePlayed': '2026-12-23T20:11:00Z'}}]}
        if path == f'/party/users/xuid({own})/parties':
            return [{'id': p['id'], 'owner': int(own if p['mine'] else p['owner']), 'joinability': p['joinability'],
                     'clubId': 0, 'createdAt': '2026-12-24T10:00:00Z', 'memberCount': p['count']} for p in me['parties']]
        if path.startswith('/party/parties/'):
            party = next(p for p in me['parties'] if path.endswith(p['id']))
            return {'id': party['id'], 'members': [{'userId': int(own if m['mine'] else m['xuid']), 'role': m['role']}
                                                   for m in party['members']]}
        if path == f'/notifications/users/{own}/inbox':
            return {'items': [{'Seen': i['seen'], 'MarkedRead': False, 'OtherActionCount': 0, 'Actions': [
                {'Actor': {'Id': i['xuid'], 'UniqueModernGamertag': i['gamertag']}, 'ActionTime': i['at'],
                 'LaunchInfo': {'mpsdHandleId': i['id'], 'expirationTime': i['expires']}}]} for i in me['invites']]}
        if path == '/privacy/users/me/permission/validate':
            return {'isAllowed': True}
        if path.startswith('/messages/'):
            return self.messages(me, method, path[len('/messages'):], query, body, named)
        if path == f'/social/users/me/people/friends/v2/xuid({named})':
            decline = method == 'DELETE' and not find(named)['friend']
            put = 'accept' if find(named)['request_received'] else 'add-friend'
            action = put if method == 'PUT' else 'decline' if decline else 'remove-friend'
            return fake.write(me, action, {'xuid': named})
        if path == f'/social/users/xuid({own})/people/favorites/xuids':
            action = {'add': 'favorite', 'remove': 'unfavorite'}[query['method'][0]]
            return fake.write(me, action, {'xuid': body['xuids'][0]})
        if path == '/privacy/users/me/people/never':
            return fake.write(me, {'PUT': 'block', 'DELETE': 'unblock'}[method], {'xuid': body['xuid']})
        return None

    def messages(self, me, method, path, query, body, named):
        own, chats = self.own, me['chats']
        second = [c for c in chats if c.get('secondary')]
        if path == '/inbox':
            primary = folder([c for c in chats if c not in second], 'Primary', own)
            counts = {name: value for name, value in folder(second, 'Secondary', own).items() if name != 'conversations'}
            return {'primary': primary, 'folders': [counts], 'safetySettings': {}}
        if path == '/inbox/Secondary':
            return folder(second, 'Secondary', own)
        if path == '/conversations/horizon' and method == 'PUT':
            asked = body['conversations'][0]
            return fake.write(me, 'mark-read', {'conversation_id': asked['conversationId'], 'message_id': asked['horizon']})
        if path != f'/conversations/users/xuid({named})':
            return None
        if method == 'POST':
            fake.write(me, 'send-message', {'xuid': named, 'text': body['parts'][0]['text']})
            chat = next(c for c in chats if c['people'] == [named])
            return {'messageId': chat['messages'][-1]['id']}
        chat = next((c for c in chats if c['type'] == 'OneToOne' and c['people'] == [named]), None)
        if chat is None:
            return {'messages': [], 'folder': 'Unspecified'}
        # The service decides how many it gives. Fewer make more pages to test.
        size = min(int(query['maxItems'][0]), fake.PAGE)
        end = int(query.get('continuationToken', [len(chat['messages'])])[0])
        start = max(end - size, 0)
        return {'conversationId': chat['id'], 'type': chat['type'], 'folder': 'Primary', 'readHorizon': chat['read_to'],
                'deleteHorizon': '0', 'continuationToken': str(start) if start else None,
                'messages': [message(m, own) for m in reversed(chat['messages'][start:end])]}


def serve(services):
    server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), handler(services))
    server.daemon_threads = True
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server


def handler(services):
    class Handler(http.server.BaseHTTPRequestHandler):
        protocol_version = 'HTTP/1.1'

        def one(self):
            length = int(self.headers.get('Content-Length', 0))
            body = json.loads(self.rfile.read(length)) if length else None
            assert self.headers['Authorization'].startswith('XBL3.0 '), 'no sign-in'
            of = services.for_request(self.command, self.path, body)
            answer = of.answer(self.command, self.path, body)
            if self.command != 'GET':
                time.sleep(of.rule.get('answers_after', 0))
                fake.wait_for(of.root, of.rule.get('answers_until'))
            if answer == 'never':
                time.sleep(60)
            if answer in ('never', 'hang-up'):
                self.close_connection = True
                return
            status, headers, what = answer
            text = (what if isinstance(what, str) else json.dumps(what)).encode()
            self.send_response(status)
            for name, value in {**headers, 'Content-Length': str(len(text))}.items():
                self.send_header(name, value)
            self.end_headers()
            self.wfile.write(text)

        do_GET = do_PUT = do_POST = do_DELETE = one

        def log_message(self, *_):
            pass

    return Handler


def session(root, player, given):
    """Hands on the lines of `social chat-session`, and notes them."""
    # Longer than any `wait` of the tests, and short enough for a `timeout`.
    given['seconds'] = 10
    client = subprocess.Popen(program(), stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True,
                              env=dict(os.environ, XODUS_STAND_IN=json.dumps(given)))

    def hand_on():
        for line in sys.stdin:
            asked = json.loads(line)
            command = asked.pop('do', 'chat-session')
            asked.pop('request', None)
            asked.pop('behind', None)
            dies = fake.rule_for(root, player, 'chat-session').get('dies') == command
            if dies or command != 'send-message':
                # A message once it goes out, not while it waits for others.
                fake.note(root, player, command, asked)
            if dies:
                client.kill()
                os._exit(9)
            client.stdin.write(line)
            client.stdin.flush()
        client.stdin.close()

    signal.signal(signal.SIGTERM, lambda *_: (client.terminate(), fake.tell(root, 'stop')))
    fake.tell(root, 'start')
    threading.Thread(target=hand_on, daemon=True).start()

    def hand_back():
        for line in client.stdout:
            if line.startswith('{'):
                answer = json.loads(line)
                rule = fake.rule_for(root, player, answer['command'].removeprefix('social '))
                if 'refresh_after' in answer and 'refresh_after' in rule:
                    answer['refresh_after'] = rule['refresh_after']
                try:
                    os.write(sys.stdout.fileno(), (json.dumps(answer, ensure_ascii=False) + '\n').encode())
                except BrokenPipeError:
                    pass

    answers = threading.Thread(target=hand_back, daemon=True)
    answers.start()
    # Python handles a signal in this thread, and another one may have got it.
    while answers.is_alive():
        answers.join(0.05)
    status = client.wait()
    fake.tell(root, 'end')
    return status


def program():
    return [os.environ['FERESTRE_TEST_XODUS'], '--ignored', '--exact', '--nocapture', '--quiet',
            'commands::social_v2::tests::stand_in']


def main():
    root = Path(sys.argv[1])
    player, arguments = sys.argv[3], sys.argv[2:]
    command = arguments[3]
    if not (root / 'world.json').exists():
        subprocess.run([spec.origin, str(root), '--init'], check=True)
    if command == 'chat-session':
        here = player in json.loads((root / 'world.json').read_text())
        server = serve(Services(root, player, command, {}))
        return session(root, player, {'port': server.server_port, 'xuid': OWN.get(player) if here else None,
                                      'arguments': arguments})
    line = sys.stdin.readline() if command in fake.ASK else ''
    with open(root / 'world.lock', 'w') as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        # First, as a test may change it when it sees the note.
        rule = fake.rule_for(root, player, command)
        fake.note(root, player, command, json.loads(line or '{}'))
    time.sleep(rule.get('wait', 0))
    fake.wait_for(root, rule.get('until'))
    if 'raw' in rule:
        # Not something the client says.
        print(rule['raw'])
        return 1
    here = player in json.loads((root / 'world.json').read_text()) and rule.get('code') != 'signed-out'
    server = serve(Services(root, player, command, rule))
    given = {'port': server.server_port, 'xuid': OWN.get(player) if here else None,
             'seconds': 1 if rule.get('code') == 'timeout' else 20, 'arguments': arguments}
    done = subprocess.run(
        program(), input=line, text=True, stdout=subprocess.PIPE, env=dict(os.environ, XODUS_STAND_IN=json.dumps(given)))
    answer = next((line for line in done.stdout.splitlines() if line.startswith('{')), None)
    if answer is None:
        print(done.stdout, file=sys.stderr)
        return 2
    if 'refresh_after' in rule:
        answer = json.dumps({**json.loads(answer), 'refresh_after': rule['refresh_after']}, ensure_ascii=False)
    print(answer, flush=True)
    return done.returncode


if __name__ == '__main__':
    sys.exit(main())
