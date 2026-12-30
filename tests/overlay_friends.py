"""Friends, requests, chats and parties in the bar, for `overlay_widgets.py`.

The login's bar runs as `ferestre run` starts it, with its own workers on the
stand-in for the Xodus client (crates/ferestre-core/tests/fixtures), which keeps
the accounts of two invented Players in a file. A script stands for the browser
that shows Xbox's own page. Nothing reaches a network.
"""
import hashlib
import itertools
import json
import subprocess
import time

from overlay_checks import (PLAYERS, Client, FakeLaunch, Leaving, Tree, end_chat, end_game, login, opened, screen,
                            soon, toggle, told)
from overlay_session import SLOW, rest
from overlay_widgets import HERON, OWL, Bar, draw

ANNA, BEN = PLAYERS
# Away from those of the other checks.
NUMBERS = itertools.count(701)


def person(number, tag, **more):
    return {'xuid': f'25000000000{number:05}', 'gamertag': tag, 'plain_gamertag': tag.replace('#', ''),
            'friend': True, 'favorite': False, 'request_received': False, 'request_sent': False, 'blocked': False,
            'in_party': False, **more}


class Friends:
    """A bar with a game, a client with `social`, and a browser."""

    def __init__(self, rig, name, pinned=(), open_=('session', 'friends'), browser=True, places=None, start=True,
                 player=ANNA, change=None):
        self.rig, self.tree, self.name = rig, Tree(), name
        self.client = Client(rig.runtime / f'client-{name}')
        self.client.knows('achievements-v1', 'social-v2', 'send-message-v1', 'social-search-v1', 'add-friend-v1',
                          'chat-session-v1')
        self.change, self.rules, self.asked = self.client.change, self.client.rules, self.client.asked
        self.root = rig.runtime / name
        pictures = self.root / 'cache/ferestre/bar-pictures'
        pictures.mkdir(parents=True, mode=0o700)
        for url in (HERON, OWL):
            draw(url, pictures / hashlib.sha256(url.encode()).hexdigest(), 100)
        if change:
            self.change(player, change)
        self.pages = self.root / 'pages'
        if browser:
            self.browser()
        saved = dict(screen(rig, list(open_), 'friends', places), pinned=list(pinned))
        self.env = login(rig, name, saved, XODUS_CLI_DIR=str(self.client.dir), XDG_DATA_HOME=str(self.root / 'data'))
        self.games = []
        if start:
            self.play(next(NUMBERS), player)

    def play(self, number, player=ANNA):
        launch = FakeLaunch(self.rig, number, player=player)
        self.games.append(launch)
        self.rig.game = self.rig.scene(f'{self.name}-{number}', launch.dir)
        return launch

    def browser(self, status=0, dies=False):
        """Notes what it is asked for, and stays for a moment as one does."""
        apps = self.root / 'data/applications'
        apps.mkdir(parents=True, exist_ok=True)
        program = self.root / 'chromium'
        program.write_text(f'#!/bin/sh\necho "$*" >>{self.pages}\n[ {status} = 0 ] || exit {status}\nsleep {.5 if dies else 3}\n')
        program.chmod(0o755)
        (apps / 'chromium.desktop').write_text(
            f'[Desktop Entry]\nType=Application\nName=Chromium\nExec={program} %U\n'
            'MimeType=x-scheme-handler/https;\n')

    def opened_pages(self):
        return self.pages.read_text().splitlines() if self.pages.exists() else []

    def open(self):
        toggle(self.rig, self.env)
        opened(self.rig, 'command')

    def close(self):
        toggle(self.rig, self.env)
        self.rig.overlay.wait('focus')

    def end(self):
        for game in self.games:
            game.end()
        end_game(self.rig)
        self.rig.stop()

    def focus(self):
        return self.tree.where()[1] or ''

    def enter(self):
        """With the controller, from wherever it is."""
        for _ in range(8):
            if self.tree.where()[0] == 'Friends':
                return
            # Where there is one widget at a time, RB would go on to the chats.
            alone = min(self.rig.args.logical[0] / 1500, self.rig.args.logical[1] / 800) < 1
            self.rig.pad.press('down' if alone and 'Close Friends' in self.tree.names() else 'rb')
            rest(.1)

    def go(self, words, way='down', most=40):
        """Moves the focus until what has it says these words."""
        for _ in range(most):
            if words in self.focus():
                return True
            self.rig.pad.press(way)
        return words in self.focus()

    def turn(self, to):
        """To the tab Friends or Chats."""
        for _ in range(40):
            now = self.focus()
            if now == 'Friends' or now.startswith('Chats'):
                break
            self.rig.pad.press('up')
        self.rig.pad.press('right' if to == 'Chats' else 'left', 'a')

    def sees(self, words, timeout=8):
        return soon(lambda: self.tree.says(words), timeout)

    def misses(self, words):
        return soon(lambda: not self.tree.says(words), 4)


def shots(rig):
    """A picture of each page."""
    def busy(me):
        me['people'].append(person(6, 'a very long gamertag that will not fit#1234', state='Online',
                                   real_name='Somebody With A Very Long Name',
                                   presence='The Extraordinarily Long Voyage of the Good Ship Persistence'))
        me['people'] += [person(50 + n, f'Harbour {n}', state='Offline', presence='Last seen 2h ago: Home')
                         for n in range(9)]
        me['chats'][0]['messages'][0]['parts'][0]['text'] = (
            'I have about an hour, and then I need to make dinner for everybody. Harbour or the long way round?')

    rig.pad.connect('xbox')
    page = Friends(rig, 'shots', change=busy)
    page.open()
    page.sees('Amber Fox')
    page.enter()
    rest(1)
    rig.shot('friends-list')
    page.go('Amber Fox, Mira')
    rig.shot('friends-list-focus')
    rig.pad.press('menu')
    rest(.3)
    rig.shot('friends-menu')
    rig.pad.press('b')
    page.go('QuietMaple', 'up')
    rig.pad.press('a')
    page.sees('Ready in five')
    rest(.5)
    rig.shot('friends-chat')
    rig.pad.press('a')
    rest(.4)
    rig.shot('friends-page-question')
    rig.pad.press('b')
    rig.pad.press('b')
    page.go('QuietMaple')
    rig.pad.press('menu')
    page.go('View profile')
    rig.pad.press('a')
    page.sees('Example Quest')
    rest(.4)
    rig.shot('friends-card')
    page.go('Remove friend')
    rig.pad.press('a')
    rest(.3)
    rig.shot('friends-question')
    rig.pad.press('b', 'b')
    page.go('Friend requests', 'up')
    rig.pad.press('a')
    page.sees('Paper Boat')
    rest(.3)
    rig.shot('friends-requests')
    rig.pad.press('b')
    page.turn('Chats')
    page.sees('Group chat')
    rest(.3)
    rig.shot('friends-chats')
    page.go('Ștefan')
    rig.pad.press('a')
    page.sees('Message 44')
    rest(.5)
    rig.shot('friends-chat-long')
    rig.pad.press('b')
    rig.pad.press('y')
    rest(.5)
    rig.pad.press('a')
    rest(.3)
    rig.shot('friends-search')
    page.end()

    page = Friends(rig, 'shots-ben', player=BEN, open_=('session', 'friends', 'achievements'))
    page.open()
    page.sees('Tin Whistle')
    page.enter()
    page.go("party", 'down', 6)
    rig.shot('friends-party-row')
    rig.pad.press('a')
    rest(.4)
    rig.shot('friends-party')
    page.end()

    page = Friends(rig, 'shots-none', change=lambda me: me.update(people=[], chats=[], invites=[]))
    page.open()
    page.enter()
    page.sees('No friends yet')
    rig.shot('friends-none')
    page.end()

    page = Friends(rig, 'shots-wrong', start=False)
    page.rules(friends={'code': 'network'}, conversations={'code': 'throttled', 'retry_after': 90})
    page.play(next(NUMBERS))
    page.open()
    page.enter()
    rest(2)
    rig.shot('friends-wrong')
    page.end()

    page = Friends(rig, 'shots-pinned', pinned=['friends'])
    page.open()
    page.sees('Amber Fox')
    page.close()
    rest(1)
    rig.shot('friends-pinned')
    page.end()


def friends_pages(rig):
    """With the controller alone: every page, and the way back."""
    page = Friends(rig, 'friends-pages')
    pad, tree = rig.pad, page.tree
    page.open()
    # A compact bar starts with only Session visible. Load the lists before
    # testing initial focus, since new arrivals preserve the focused row.
    compact = 'Friends' not in rig.opened['widgets']
    if compact:
        page.enter()
    page.sees('Ștefan')
    page.sees('Amber Fox, invited you to a party')
    if compact:
        pad.press('lb')
    page.enter()
    rig.check('the invite is first', 'Amber Fox, invited you to a party' == page.focus(), page.focus())
    names = tree.names()
    rig.check('the friends are under Online and Offline', {'Online (3)', 'Offline (2)'} <= names, names)
    rig.check('with the numbers of what waits', {'Friend requests, 2', 'Chats, 2 unread'} <= names, names)
    unnamed = tree.unnamed()
    rig.check('everything that takes the focus there has a name', not unnamed, unnamed)
    rig.check('the hints say what the buttons do here', {'More options', 'Search', 'Back'} <= names
              and 'Move' not in names, names)

    page.go('QuietMaple')
    pad.press('a')
    rig.check('A on a friend opens the chat', page.sees('Ready in five?') and page.sees('10:15'), tree.names())
    rig.check('with what is not text in words', 'QuietMaple, Picture, 10:15' in tree.names()
              or page.sees('Picture'), tree.names())
    rig.check('the field for a message has the focus', page.focus() == 'Message', page.focus())
    rig.check('the chat is read once it was seen', soon(lambda: page.asked('mark-read')), page.asked())
    pad.press('up')
    rig.check('up goes to the newest message', 'Picture' in page.focus(), page.focus())
    pad.press('menu')
    rig.check('the menu of a chat is that person\'s', soon(lambda: 'View profile' in tree.names())
              and 'View chat' not in tree.names(), tree.names())
    page.go('View profile')
    pad.press('a')
    rig.check('the profile has what Xbox says of them', page.sees('31 friends')
              and page.sees('12 of 40 achievements'), tree.names())
    pad.press('b')
    rig.check('B goes back to the chat', page.sees('Ready in five?'), tree.names())
    pad.press('b')
    rig.check('and then to the same friend in the list', soon(lambda: 'QuietMaple' in page.focus()), page.focus())
    pad.press('b')
    rig.check('and only then to the bar', soon(lambda: tree.where() == ('Ferestre bar', 'Friends')), tree.where())
    page.enter()

    page.turn('Chats')
    rig.check('the chats, a group and a stranger among them', page.sees('Group chat')
              and page.sees("From people you don't know"), tree.names())
    page.turn('Friends')

    page.go('Friend requests')
    pad.press('a')
    rig.check('the requests', page.sees('Paper Boat') and page.sees('Red Kite'), tree.names())
    page.go('Paper Boat')
    pad.press('right')
    rig.check('the tick is right of the person', page.focus() == 'Accept friend request', page.focus())
    pad.press('a')
    rig.check('A accepts', soon(lambda: page.asked('accept')) and page.misses('Paper Boat, #5'), tree.names())
    rig.check('and the focus goes to the next person, not to a button of theirs',
              soon(lambda: 'Red Kite' in page.focus()), page.focus())
    pad.press('right', 'right')
    rig.check('and the cross is after it', page.focus() == 'Decline friend request', page.focus())
    pad.press('a')
    rig.check('it declines', soon(lambda: page.asked('decline')) and page.sees('No new requests'), tree.names())
    pad.press('b')
    rig.check('who was accepted is a friend', page.sees('Online (4)') and page.sees('Paper Boat'), tree.names())

    page.go('Slow Comet')
    pad.press('menu')
    page.go('View profile')
    pad.press('a')
    page.sees('Remove friend')
    page.go('Remove friend')
    pad.press('a')
    rig.check('removing asks first, with the focus on Cancel', soon(lambda: page.focus() == 'Cancel'), page.focus())
    pad.press('down', 'down')
    rig.check('the focus stays in the question', page.focus() in ('Cancel', 'Remove'), page.focus())
    pad.press('b')
    rest(.3)
    rig.check('B asks nothing of Xbox', not page.asked('remove-friend') and page.focus() == 'Remove friend',
              (page.focus(), page.asked('remove-friend')))
    pad.press('a', 'right', 'a')
    rig.check('Remove does it', soon(lambda: page.asked('remove-friend')), page.asked())
    pad.press('b')
    rig.check('and they are gone from the list', page.misses('Slow Comet, '), tree.names())

    pad.press('y')
    rig.check('Y is the search, with keys on the screen', soon(lambda: page.focus() == 'q'), tree.where())
    pad.press('a')
    rig.check('it finds as it is typed', page.sees('Friends (1)') and page.misses('Amber Fox'), tree.names())
    pad.press('menu')
    rig.check('Enter goes to what was found', soon(lambda: 'QuietMaple' in page.focus()), page.focus())
    pad.press('b')
    rig.check('B ends the search', page.sees('Amber Fox') and tree.where()[0] == 'Friends', tree.where())
    pad.press('x')
    rig.check('X pins as everywhere', soon(lambda: 'Unpin Friends' in tree.names()), tree.names())
    page.close()
    said = '\n'.join(rig.overlay.journal)
    private = ('Maple', 'Amber', 'Ready', '25000000', *PLAYERS, *PLAYERS.values())
    rig.check('nothing private is in what it says', not [word for word in private if word in said], said)
    page.end()


def friends_hands(rig):
    """The keyboard and the mouse."""
    page = Friends(rig, 'friends-hands')
    rig.pad.connect(None)
    tree = page.tree
    page.open()
    page.sees('Ștefan')
    x, y, *_ = rig.opened['widgets'].get('Friends', (0, 0))
    for _ in range(10):
        rig.key('ctrl', 'tab')
        if tree.where()[0] == 'Friends':
            break
    rig.key('ctrl', 'f')
    rig.check('Ctrl+F is the search, without keys on the screen', page.focus() == 'Search friends'
              and 'Space' not in tree.names(), page.focus())
    for letter in 'amb':
        rig.key(letter)
    rig.check('what is typed is searched', page.sees('Friends (1)') and page.misses('QuietMaple'), tree.names())
    rig.key('left')
    rig.key('right')
    rig.check('left stays in the text', page.focus() == 'Search friends', page.focus())
    rig.key('enter')
    rig.check('Enter goes to what was found', soon(lambda: 'Amber Fox' in page.focus()), page.focus())
    rig.key('shift', 'f10')
    rig.check('Shift+F10 is the menu', soon(lambda: page.focus() == 'Join party on Xbox.com'), page.focus())
    rig.key('esc')
    rig.key('esc')
    rig.check('Esc closes the menu, then the search', page.sees('QuietMaple') and not rig.overlay.is_closed(),
              tree.names())
    rig.key('esc')
    rig.check('and then the bar', rig.overlay.wait('closed')['reason'] == 'escape')
    rig.overlay.wait('focus')
    page.open()
    if rig.args.logical[0] >= 1500:
        page.sees('Ștefan')
        x, y, width, height = rig.opened['widgets']['Friends']
        scale = rig.opened['scale'] if rig.args.session == 'x11' else 1
        row = x + width // 3, y + 420 * scale
        rig.session.move(*row)
        rest(.1)
        rig.press_button()
        rig.check('a click opens the chat', soon(lambda: 'Message' in tree.names()
                                                 or 'No messages yet' in tree.names()), tree.names())
    page.close()
    page.end()


def friends_staying(rig):
    """The rows move, and the focus stays with the person."""
    page = Friends(rig, 'friends-staying', start=False)
    page.rules(friends={'refresh_after': 15}, conversations={'refresh_after': 15})
    page.play(next(NUMBERS))
    page.open()
    page.sees('Ștefan')
    page.enter()
    page.go('Ștefan')
    at = page.focus()
    page.change(ANNA, lambda me: me['people'].insert(0, person(
        60, 'Aaron Pike', state='Online', presence='Home', gamerscore=5)))
    rig.check('a new friend comes by himself', page.sees('Aaron Pike', 40), page.tree.names())
    rig.check('and the focus is still on the same person', page.focus() == at, page.focus())
    rig.pad.press('menu')
    soon(lambda: 'View profile' in page.tree.names())
    page.go('Favorite')
    page.change(ANNA, lambda me: me.update(people=[p for p in me['people'] if 'tefan' not in p['gamertag']]))
    rig.check('a menu goes with the person it is about, or says who it is', soon(
        lambda: 'Ștefan 猫, online, Sandbox Harbour' not in page.tree.names(), 40), page.tree.names())
    rig.check('the focus is still in the widget', page.tree.where()[0] == 'Friends', page.tree.where())
    page.end()


def friends_trouble(rig):
    """Slow and failing answers."""
    page = Friends(rig, 'friends-trouble', start=False)
    page.rules(friends={'wait': 8}, requests={'wait': 8}, conversation={'code': 'network'},
               favorite={'code': 'timeout'}, unfavorite={'code': 'network', 'outcome': 'not-done'})
    page.play(next(NUMBERS))
    page.open()
    page.enter()
    rig.check('a slow list says so', page.sees('Loading…', 6), page.tree.names())
    rig.check('and comes', page.sees('QuietMaple', 25), page.tree.names())
    page.go('Ștefan')
    rig.pad.press('a')
    rig.check('a chat that cannot be read says why', page.sees('Cannot reach Xbox') and page.sees('Try again'),
              page.tree.names())
    page.rules()
    page.go('Try again', 'up', 5)
    rig.pad.press('a')
    rig.check('Try again reads it', page.sees('Message 44', 15), page.tree.names())
    rig.pad.press('b')
    page.rules(friends={'code': 'network'}, person={'code': 'network'}, unfavorite={'code': 'network'})
    page.go('QuietMaple', 'up')
    rig.pad.press('menu')
    page.go('Unfavorite')
    before = page.tree.names()
    rig.pad.press('a')
    rig.check('a change that failed says so in a sentence', soon(lambda: any(
        len(name or '') > 25 and name not in before and name.endswith('.') for name in page.tree.names()), 20),
              page.tree.names() - before)
    rig.shot('friends-failed')
    page.end()


def friends_older(rig):
    page = Friends(rig, 'friends-older')
    page.open()
    page.sees('Ștefan')
    page.enter()
    page.go('Ștefan')
    rig.pad.press('a')
    page.sees('Message 44')
    rest(.5)
    rig.check('a chat has its newest page first', not [n for n in page.tree.names() if 'Message 24' in (n or '')],
              page.tree.names())
    rig.pad.press('up')
    rig.check('its end is on the screen', 'Message 44' in page.focus(), page.focus())
    rig.check('up goes on into the older ones', page.go('Message 24', 'up', 60), page.focus())
    rig.check('and to the first', page.go('Message 0', 'up', 80), page.focus())
    # The newest page is read again and again while it is on the screen.
    calls = [line[3]['next'] for line in page.asked('conversation') if 'next' in line[3]]
    rig.check('each older page was asked for once', calls == ['25', '5'], calls)
    page.end()


def friends_many(rig):
    for count in 0, 1, 500:
        people = [person(100 + n, f'Harbour Watch {n:03}', state='Online' if n % 3 == 0 else 'Offline',
                         presence='Night shift, day 12') for n in range(count)]
        page = Friends(rig, f'friends-{count}', change=lambda me: me.update(people=people, invites=[], chats=[]))
        page.open()
        page.enter()
        if count < 500:
            words = 'Harbour Watch 000' if count else 'No friends yet'
            rig.check(f'{count} friends', page.sees(words), page.tree.names())
        else:
            rig.check('500 friends, 200 of them at first', page.sees('Online (167)')
                      and page.sees('Show more (300)'), len(page.tree.names()))
            started = time.monotonic()
            rig.pad.press(*['down'] * 10)
            took = (time.monotonic() - started) / 10
            rig.check('and the controller is not slow in them', took < .5 * SLOW, took)
        page.end()


def friends_players(rig):
    """Nothing of one Player is shown to another, and nothing of one who signed
    out."""
    page = Friends(rig, 'friends-players', pinned=['friends'])
    tree = page.tree
    page.open()
    page.sees('QuietMaple')
    page.enter()
    page.go('QuietMaple')
    rig.pad.press('a')
    page.sees('Ready in five?')
    page.close()
    rig.check('the pinned widget has the friends alone', page.sees('QuietMaple') and page.misses('Ready in five?')
              and 'Message' not in tree.names(), tree.names())
    end_game(rig)
    page.rules(friends={'wait': 3})
    page.play(next(NUMBERS), BEN)
    page.open()
    first = tree.names()
    of_anna = ('QuietMaple', 'Ready in five', 'Slow Comet', 'Cobalt Heron')
    left = [name for name in first if any(word in (name or '') for word in of_anna)]
    rig.check('another Player\'s game shows nothing of the first', not left, left)
    rig.check('and then its own friends', page.sees('Tin Whistle', 15) and page.sees('Amber Fox\'s party'), tree.names())
    rig.check('and it is on the list, not in a chat', 'Online (2)' in tree.names(), tree.names())
    page.close()
    page.sees('Tin Whistle')
    leaving = Leaving(rig, BEN)
    end_chat(rig, 'signed-out', player=BEN)
    rig.check('after a sign-out the pinned widget is empty', page.misses('Tin Whistle'), tree.names())
    before = len(page.asked(player=BEN))
    page.open()
    rest(2)
    rig.check('and nothing is asked for them again', len(page.asked(player=BEN)) == before
              and not [n for n in tree.names() if 'Whistle' in (n or '')], page.asked(player=BEN)[before:])
    rig.shot('friends-signed-out')
    page.end()
    leaving.end()


def friends_leaving(rig):
    """While the client signs somebody out it still answers for them. Nothing of
    it is asked for or kept, whenever the game and the bar start, and a sign-out
    that fails brings all of it back."""
    kept = lambda: sorted(path.name for path in (page.root / 'cache/ferestre/bar-lists').glob(f'{ANNA}/*'))
    calls = lambda: page.client.calls(ANNA)
    page = Friends(rig, 'friends-leaving', pinned=['friends'], start=False)
    tree = page.tree
    leaving = Leaving(rig, ANNA)
    page.play(next(NUMBERS))
    rest(2.5)
    rig.check('a game that starts during a sign-out asks for nothing', not calls() and not kept(), (calls(), kept()))
    page.open()
    rig.check('and says so', page.sees('This Player is signed out') and page.misses('QuietMaple'), tree.names())
    page.close()

    # The game's launch finds the next bar by itself.
    rig.overlay.child.kill()
    rig.overlay.child.wait(5)
    rig.overlay = Bar([str(rig.args.overlay)], page.env, rig.session, stdin=subprocess.DEVNULL)
    rest(3)
    rig.check('nor does a bar that starts then', not calls() and not kept(), (calls(), kept()))
    page.open()
    rig.check('which says so, too', page.sees('This Player is signed out'), tree.names())
    leaving.end()
    rig.check('after a sign-out that failed the open bar has the friends', page.sees('QuietMaple')
              and page.misses('This Player is signed out'), tree.names())
    rig.check('and the achievements are watched again', soon(lambda: page.client.calls(ANNA, 'watch')), calls())
    page.close()
    rig.check('and the pinned widget has the friends', page.sees('QuietMaple'), tree.names())

    # A game that runs already, told of it and not told.
    for told in True, False:
        leaving = Leaving(rig, ANNA)
        if told:
            end_chat(rig, 'signed-out', player=ANNA)
        rig.check('a sign-out empties the widget', page.misses('QuietMaple'), tree.names())
        rest(1)
        before = calls()
        rest(2.5)
        rig.check('and nothing more is asked or kept', calls() == before and not kept(), (calls()[len(before):], kept()))
        leaving.end()
        rig.check('and one that failed brings the friends back', page.sees('QuietMaple'), tree.names())

    # Quicker than the bar looks.
    leaving = Leaving(rig, ANNA)
    end_chat(rig, 'signed-out', player=ANNA)
    leaving.end()
    rig.check('also one that failed at once', page.sees('QuietMaple'), tree.names())

    leaving = Leaving(rig, ANNA)
    end_chat(rig, 'signed-out', player=ANNA)
    world = page.client.dir / 'world.json'
    page.client.set('world.json', {who: what for who, what in json.loads(world.read_text()).items() if who != ANNA})
    leaving.end()
    rest(3)
    page.open()
    rig.check('after one that worked the client says it', page.sees('signed out') and page.misses('QuietMaple')
              and 'people-friends.json' not in kept(), (tree.names(), kept()))
    page.end()


def friends_by_accident(rig):
    """What the focus is on can go or move at the moment of a press: it never
    answers a request, and no menu starts on something that changes anything."""
    page = Friends(rig, 'friends-by-accident')
    pad, tree = rig.pad, page.tree
    answers = lambda: [line for command in ('accept', 'decline', 'block') for line in page.asked(command)]

    def request(tag, received):
        def change(me):
            for one in me['people']:
                if one['gamertag'].startswith(tag):
                    one.update(request_received=received)
        page.change(ANNA, change)

    page.rules(**{name: {'refresh_after': 15} for name in ('friends', 'conversations', 'requests')})
    page.open()
    page.sees('QuietMaple')
    page.enter()
    page.go('Friend requests')
    pad.press('a')
    page.sees('Red Kite')
    page.go('Red Kite')
    pad.press('menu')
    rig.check('the menu of somebody who asks starts on what changes nothing', soon(
        lambda: page.focus() == 'View chat') and 'Accept friend request' in tree.names(), page.focus())
    pad.press('up')
    rig.check('the answers are above it', page.focus() == 'Decline friend request', page.focus())
    request('Red Kite', False)
    rig.check('when they go, the focus is on nothing like them', soon(lambda: page.focus() == 'View chat', 60)
              and page.misses('Red Kite, '), page.focus())
    pad.press('b')
    page.go('Paper Boat')
    pad.press('a')
    page.sees('Decline friend request')
    page.go('Accept friend request')
    rig.check('nobody was answered so far', not answers(), answers())
    pad.press('a')
    page.sees('are friends now')
    rest(.3)
    rig.check('on a card, too, it leaves an answer that is given for nothing like it',
              soon(lambda: page.focus() not in ('', 'Accept friend request'))
              and page.focus() not in ('Decline friend request', 'Favorite', 'Remove friend', 'Block'), page.focus())
    pad.press('a')
    rest(1)
    rig.check('and a second press changes nothing', len(answers()) == 1, page.asked())
    page.end()


def friends_own_games(rig):
    """A game that was started without a Player has the friends of the one chosen
    in Ferestre, and follows who that is."""
    page = Friends(rig, 'friends-own-games', pinned=['friends'], start=False)
    tree = page.tree
    roles = page.root / 'config/ferestre/account-roles.json'
    roles.parent.mkdir(parents=True, exist_ok=True)

    def choose(player, generation):
        part = roles.with_name('part')
        part.write_text(json.dumps({'store': ANNA, 'player': player, 'generation': generation}))
        part.rename(roles)

    def default(player):
        # What the client says of itself, see fake-social-client.sh.
        page.client.set('default', json.dumps(player))

    of_anna, of_ben = ('QuietMaple', 'Slow Comet', 'Cobalt Heron'), ('Tin Whistle', 'Cold Lantern')
    left = lambda words: [name for name in tree.names() if any(word in (name or '') for word in words)]
    page.play(next(NUMBERS), None)
    page.open()
    rig.check('nobody is signed in: it says so in a sentence', page.sees('No Xbox account is signed in to Ferestre.')
              and not page.asked(), (tree.names(), page.asked()))
    page.close()
    default(ANNA)
    page.open()
    rig.check('without a choice it is the client\'s own account', page.sees('QuietMaple', 15)
              and page.sees('Cobalt Heron'), tree.names())
    page.enter()
    page.go('QuietMaple')
    page.rig.pad.press('a')
    rig.check('with the chats', page.sees('Ready in five?'), tree.names())
    rig.check('achievements stay those of a real Xbox game', not page.client.calls('achievements'),
              page.client.calls('achievements'))
    rig.shot('friends-own-game')

    choose(BEN, 1)
    rig.check('another Player in the window is another one here', page.sees('Tin Whistle', 15), tree.names())
    rig.check('and nothing of the first stays', not left((*of_anna, 'Ready in five')), left(of_anna))
    asked = len(page.asked(player=ANNA))
    rest(3)
    rig.check('who is not asked about any more', len(page.asked(player=ANNA)) == asked, page.asked(player=ANNA)[asked:])

    for told in True, False:
        leaving = Leaving(rig, BEN)
        if told:
            end_chat(rig, 'signed-out', player=BEN)
        rig.check('a sign-out empties it', page.misses('Tin Whistle') and not left(of_ben), tree.names())
        rest(1)
        before = len(page.asked())
        kept = list((page.root / 'cache/ferestre/bar-lists').glob(f'{BEN}/*'))
        rest(2.5)
        rig.check('and nothing more is asked or kept', len(page.asked()) == before and not kept, (page.asked()[before:], kept))
        leaving.end()
        rig.check('and one that failed brings the friends back', page.sees('Tin Whistle', 15), tree.names())
    page.close()
    rig.check('the pinned widget has them, too', page.sees('Tin Whistle'), tree.names())
    choose(ANNA, 2)
    rig.check('and follows a change', page.sees('QuietMaple', 15) and not left(of_ben), tree.names())

    # A game with a Player of its own is that one's, whoever is chosen.
    end_game(rig)
    page.games.pop(0).end()
    page.play(next(NUMBERS), BEN)
    page.open()
    rig.check('a game with a Player keeps its own', page.sees('Tin Whistle', 15) and not left(of_anna), tree.names())
    page.end()


def friends_quiet(rig):
    """The closed bar asks for nothing, and the friends are there at once."""
    page = Friends(rig, 'friends-quiet')
    rig.check('the friends are read as the game starts', soon(lambda: page.asked('friends')), page.asked())
    rest(3)
    rig.check('and nothing else is', {line[2] for line in page.asked()} == {'friends'}, page.asked())
    page.open()
    rig.check('they are there as the bar opens', 'QuietMaple, Ann Example, favorite, online, Home' in page.tree.names(),
              page.tree.names())
    page.sees('Friend requests, 2')
    rest(2)
    page.close()
    rest(1)
    before = len(page.asked())
    page.rules(**{name: {'refresh_after': 15} for name in ('friends', 'conversations', 'requests')})
    rest(20)
    rig.check('the closed bar asks for nothing', len(page.asked()) == before, page.asked()[before:])
    page.end()


def friends_send(rig):
    page = Friends(rig, 'friends-send', browser=False)
    page.open()
    page.sees('QuietMaple')
    page.enter()
    page.go('QuietMaple')
    rig.pad.press('a')
    page.sees('Ready in five?')
    for key in ('a', 'm', 'b', 'enter'):
        rig.key(key)
    rig.check('a native message appears in the chat', page.sees('amb'), page.tree.names())
    rig.check('one send and no browser', soon(lambda: len(page.asked('send-message')) == 1) and not page.opened_pages(), page.asked())
    rig.pad.press('a')
    rig.check('the field opens the on-screen keyboard', soon(lambda: page.focus() == 'q'), page.focus())
    rig.pad.press('a', 'menu')
    rig.pad.press('right')
    rig.check('the controller can reach Send', soon(lambda: page.focus() == 'Send'), page.focus())
    rig.pad.press('a')
    rig.check('controller sends the new draft once', soon(lambda: len(page.asked('send-message')) == 2)
              and page.asked('send-message')[-1][3]['text'] == 'q', page.asked('send-message'))

    # It is shown at once, however long it takes, and so is the next.
    page.rules(send_message={'wait': 10})
    page.go('Message', 'left', 3)
    began = time.monotonic()
    for text in ('ab', 'ba'):
        for key in (*text, 'enter'):
            rig.key(key)
        rig.check(f'"{text}" is there at once', page.sees(f'You, {text}, Sending…', 3), page.tree.names())
    rig.check('before the first of them can have arrived', time.monotonic() - began < 10, time.monotonic() - began)
    rig.check('and the field is free', page.tree.text('Message') == '', page.tree.text('Message'))
    rig.check('both arrive', soon(lambda: not page.tree.says('Sending…'), 40), page.tree.names())
    rest(1)
    for text in ('ab', 'ba'):
        same = [name for name in page.tree.names() if name.startswith(f'You, {text}')]
        rig.check(f'"{text}" is there once', len(same) == 1, page.tree.names())
    rig.check('each went out once and in order', [line[3]['text'] for line in page.asked('send-message')][2:]
              == ['ab', 'ba'], page.asked('send-message'))
    rig.check('one process of the client did it all', len(page.asked('chat-session')) == 1, page.asked('chat-session'))

    # One that Xbox refuses is still there after a look at the other pages.
    page.rules(send_message={'code': 'forbidden', 'outcome': 'not-done'})
    rig.check('the field is empty again', soon(lambda: page.tree.text('Message') == ''), page.tree.text('Message'))
    page.go('Message', 'left', 3)
    for key in ('a', 'm', 'b', 'enter'):
        rig.key(key)
    rig.check('a refused message says why, in its place', page.sees('You, amb, Not sent. Xbox'),
              page.tree.names())
    rig.pad.press('b')
    rig.check('back leads to the list', page.go('QuietMaple'), page.focus())
    rig.pad.press('a')
    rig.check('and it still waits there', page.sees('You, amb, Not sent. Xbox'), page.tree.names())
    rig.check('Up from the field leads to its buttons', page.go('Send again', 'up', 3), page.focus())
    rig.pad.press('right')
    rig.check('and there is a second one', soon(lambda: page.focus() == 'Take back'), page.focus())
    rig.pad.press('a')
    rig.check('it puts the text back into the field', soon(lambda: page.tree.text('Message') == 'amb')
              and page.focus() == 'Message' and page.misses('Not sent.'), page.tree.text('Message'))
    page.rules(send_message={'code': 'timeout'})
    rig.key('enter')
    rig.check('an uncertain one says so', page.sees('You, amb, Delivery uncertain.'), page.tree.names())
    page.rules()
    before = len(page.asked('send-message'))
    page.go('Send again', 'up', 3)
    rig.pad.press('a')
    rig.check('a press sends it again, once', page.misses('Delivery uncertain.')
              and soon(lambda: len(page.asked('send-message')) == before + 1), page.asked('send-message'))
    rig.pad.press('b')
    page.go('Zinc Otter')
    rig.pad.press('a')
    rig.check('but not in the chat of somebody else', page.sees('Zinc Otter')
              and soon(lambda: page.tree.text('Message') == ''), page.tree.text('Message'))
    page.end()


def friends_web(rig):
    """Xbox's own page, in a browser that is a script."""
    page = Friends(rig, 'friends-web', browser=False)
    page.browser(status=3)
    page.open()
    page.sees('QuietMaple')
    page.enter()
    page.go('QuietMaple')
    rig.pad.press('menu')
    page.go('View profile')
    rig.pad.press('a')
    page.go('Open profile on Xbox.com')
    rig.pad.press('a')
    rig.check('the first time there is a word about its own sign-in', page.sees('Sign in there as Cobalt Heron'),
              page.tree.names())
    rig.pad.press('right', 'a')
    rig.check('one that does not start says so, in the open bar', page.sees('did not start')
              and not rig.overlay.is_closed(), page.tree.names())
    page.browser(dies=True)
    rig.pad.press('a')
    rig.check('it is the first time still', page.sees('Sign in there as Cobalt Heron')
              and soon(lambda: page.focus() == 'Cancel'), page.tree.names())
    rig.pad.press('right', 'a')
    rig.check('nor does one count that dies right after', page.sees('closed again right away')
              and not rig.overlay.is_closed(), page.tree.names())
    page.browser()
    page.pages.unlink()
    rig.pad.press('a')
    rig.check('and the word about the sign-in comes again', page.sees('Sign in there as Cobalt Heron'),
              page.tree.names())
    soon(lambda: page.focus() == 'Cancel')
    rig.pad.press('right', 'a')
    closed = rig.overlay.wait('closed', 15)
    rig.check('the bar closes for the page', closed['reason'] in ('page', 'switched'), closed)
    opened_ = page.opened_pages()
    rig.check('it is that person\'s, in the Player\'s own storage', len(opened_) == 1
              and opened_[0].endswith('/user/QuietMaple204')
              and f'--user-data-dir={page.root}/state/ferestre/xbox-page/{ANNA}' in opened_[0], opened_)
    rest(2.5)
    page.open()
    page.enter()
    page.go('Open profile on Xbox.com')
    rig.pad.press('a')
    rig.check('the next time it opens at once', soon(lambda: len(page.opened_pages()) == 2, 15), page.opened_pages())
    page.end()


def friends_chat(rig):
    """The bar's Chat: the same widget as Friends, on its chats."""
    page = Friends(rig, 'friends-chat', open_=('session',))
    pad, tree = rig.pad, page.tree
    page.open()
    compact = rig.args.logical[0] < 1500 or rig.args.logical[1] < 800
    (rig.chat / 'heard').write_text('')
    shows = lambda: ('Chat' if 'Chat' in tree.lit() else 'Friends' if 'Friends' in tree.lit() else None)
    chats = lambda: tree.says('Group chat')
    on = lambda icon: soon(lambda: shows() == icon and chats() == (icon == 'Chat'))
    inside = lambda: soon(lambda: tree.where()[0] == 'Friends' and page.focus().startswith('Chats'))
    if compact:
        rig.tab('Friends')
    names = [name for name, place in sorted(rig.opened['buttons'].items(), key=lambda item: item[1][0])]
    rig.check('Discord comes after Chat, and Chat after Friends',
              names[names.index('Friends'):][:3] == ['Friends', 'Chat', 'Discord'], names)
    x, _, width, _ = rig.opened['panel']
    rig.check('the bar has room for them', x >= 0 and x + width <= rig.args.logical[0] * rig.opened['scale'],
              rig.opened['panel'])

    # The mouse.
    page.sees('Session')
    rig.tab('Chat')
    rig.check('Chat opens the chats', on('Chat'), (tree.lit(), tree.names()))
    rig.check('and the focus is on them', inside(), tree.where())
    rig.shot('chat-open')
    rig.tab('Chat')
    rig.check('Chat again closes them', soon(lambda: shows() is None and not chats()), tree.lit())
    rig.check('with the focus on it', tree.where() == ('Ferestre bar', 'Chat'), tree.where())
    rig.tab('Friends')
    rig.check('Friends opens the friends after that', on('Friends') and page.sees('QuietMaple'), tree.lit())
    rig.tab('Chat')
    rig.check('Chat turns the open widget to the chats', on('Chat') and inside(), (tree.lit(), tree.where()))
    rig.tab('Friends')
    rig.check('and Friends turns it back', on('Friends') and page.sees('QuietMaple'), (tree.lit(), tree.names()))
    rig.tab('Friends')
    rig.check('Friends again closes it', soon(lambda: shows() is None), tree.lit())

    # The controller.
    for _ in range(12):
        if page.focus() == 'Chat':
            break
        pad.press('right' if page.focus() != 'Discord' else 'left')
    pad.press('a')
    rig.check('A on Chat goes into the chats', on('Chat') and inside(), (tree.lit(), tree.where()))
    pad.press('down', 'a')
    rig.check('down is the first of them, and A opens it', page.sees('Ready in five?')
              and soon(lambda: page.focus() == 'Message'), (page.focus(), tree.names()))
    rig.check('an open chat is Chat\'s, too', shows() == 'Chat', tree.lit())
    pad.press('b')
    rig.check('B goes back to the chats', on('Chat'), tree.lit())
    pad.press('b')
    rig.check('and then to Chat in the bar', soon(lambda: tree.where() == ('Ferestre bar', 'Chat')), tree.where())
    pad.press('down')
    rig.check('down is the way back in', soon(lambda: tree.where()[0] == 'Friends'), tree.where())
    pad.press('b', 'a')
    rig.check('and A closes them', soon(lambda: shows() is None), tree.lit())

    # The last chat is not where it opens, and the keys on the screen go with
    # what they were for.
    keys = lambda: 'Space' in tree.names()
    rig.tab('Chat')
    inside()
    pad.press('down', 'a')
    page.sees('Ready in five?')
    pad.press('a')
    rig.check('A on the field for a message brings keys', soon(keys), tree.where())
    rig.tab('Chat')
    rig.check('Chat closes an open chat', soon(lambda: shows() is None), tree.lit())
    rig.check('and its keys', soon(lambda: not keys()) and tree.where() == ('Ferestre bar', 'Chat'), tree.where())
    rig.check('and the hints for them', 'Erase' not in tree.names(), tree.names())
    rig.tab('Chat')
    rig.check('and is all chats after that', on('Chat') and inside(), (tree.lit(), tree.where(), tree.names()))

    def search():
        if shows() != 'Friends':
            rig.tab('Friends')
        on('Friends')
        page.enter()
        pad.press('y')
        return soon(keys)

    there = search()
    rig.tab('Chat')
    rig.check('Chat takes the keys of the search away', there and on('Chat') and inside() and not keys(),
              (there, tree.where(), tree.names()))
    there = search()
    rig.tab('Friends')
    rig.check('so does Friends, which closes it', there and soon(lambda: shows() is None and not keys()),
              (there, tree.lit(), tree.names()))
    if compact:
        there = search()
        rig.tab('Session')
        rig.check('and what comes in its place', there and soon(lambda: 'Session' in tree.lit() and not keys()),
                  (there, tree.lit(), tree.names()))
    # Back to Chat, with nothing open.
    rig.tab('Chat')
    rig.tab('Chat')

    # The keyboard, and pages that lead from one to the other.
    rig.key('enter')
    rig.check('Enter opens them, too', on('Chat') and inside(), (tree.lit(), tree.where()))
    page.turn('Friends')
    rig.check('the widget\'s own tabs move the light', on('Friends'), tree.lit())
    page.go('QuietMaple')
    pad.press('a')
    rig.check('and so does a friend\'s chat', page.sees('Ready in five?') and soon(lambda: shows() == 'Chat'), tree.lit())
    page.close()
    page.open()
    rig.check('it is there after the bar was closed', page.sees('Ready in five?') and shows() == 'Chat', tree.lit())
    rig.tab('Friends')
    rig.check('Friends is the friends from there', on('Friends') and page.sees('QuietMaple'), tree.lit())
    if compact:
        # One icon after the other.
        pad.press('down', 'rb')
        rig.check('RB goes on from Friends to Chat', on('Chat'), tree.lit())
        pad.press('lb')
        rig.check('and LB back', on('Friends'), tree.lit())
    rig.check('Discord was not started for any of this', not told(rig), told(rig))
    rig.tab('Discord')
    rig.check('and is by its own button', soon(lambda: any(line['cmd'] == 'hello' for line in told(rig)), 8)
              and 'Discord' in tree.lit() and 'Chat' not in tree.lit(), (told(rig), tree.lit()))
    rest(.5)
    rig.shot('discord-open')
    page.close()
    page.end()

    # What is pinned shows the friends alone, and Chat works as before.
    page = Friends(rig, 'friends-chat-pinned', pinned=['friends'], open_=('friends',))
    page.open()
    rig.tab('Chat')
    rig.check('Chat turns a pinned one', on('Chat'), tree.lit())
    page.close()
    rig.check('which shows no chats over the game', page.sees('Amber Fox') and not chats(), tree.names())
    page.open()
    rig.check('and has them again in the bar', on('Chat'), tree.lit())
    rig.tab('Chat')
    rig.check('where Chat closes it', soon(lambda: shows() is None), tree.lit())
    page.close()
    page.end()

    # Nobody is signed in.
    page = Friends(rig, 'friends-chat-nobody', open_=('session',), player=None)
    page.client.set('default', 'null')
    page.open()
    rig.tab('Chat')
    rig.check('without a Player it says why, as Friends does',
              page.sees('No Xbox account is signed in to Ferestre.') and shows() == 'Chat', (tree.lit(), tree.names()))
    rig.tab('Chat')
    rig.check('and closes', soon(lambda: shows() is None), tree.lit())
    # Somebody signs in, and the client is slow to say who the friends are.
    rig.tab('Chat')
    page.rules(friends={'wait': 6})
    roles = page.root / 'config/ferestre/account-roles.json'
    roles.parent.mkdir(parents=True, exist_ok=True)
    roles.write_text(json.dumps({'store': ANNA, 'player': ANNA, 'generation': 1}))
    rig.check('who signs in starts with the friends, and Friends is lit',
              soon(lambda: shows() == 'Friends', 20) and not page.tree.says('QuietMaple'), (tree.lit(), tree.names()))
    rig.check('which it stays as they come', page.sees('QuietMaple', 15) and shows() == 'Friends', tree.lit())
    page.close()
    page.end()


CHECKS = (friends_pages, friends_hands, friends_chat, friends_staying, friends_trouble, friends_older, friends_many, friends_players,
          friends_leaving, friends_by_accident, friends_own_games, friends_quiet, friends_send, friends_web)
