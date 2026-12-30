"""Games, the bar's list of what was played last, for `overlay_widgets.py checks`
and `shots`: the list with made-up games, the question before another one takes
this one's place, and in the login's own bar what comes of it."""
import json
import os
from pathlib import Path
import shutil
import signal
import subprocess
import time

from overlay_checks import (Logged, Tree, coloured, end_game, layout, opened, processes, real_bar, screen, soon, toggle,
                            widget)
from overlay_session import rest, until
from overlay_widgets import BOATS, HERON, LAMP, MILES, OWL, draw

# The name, the state and the picture.
GAMES = (
    ('Harbour Lights', 'running', LAMP), ('Tin Rockets', 'update', OWL), ('Paper Orchard', 'ready', HERON),
    ('Second Tide', 'running', BOATS),
    ('The Extraordinarily Long Voyage of the Good Ship Persistence: Definitive Edition', 'issues', MILES),
    ('Quiet Signal', {'downloading': 40}, None), ('Moss and Ember', 'unavailable', None), ('Glass Meridian', 'ready', None),
    ('Lantern Row', 'not-playable', None), ('Nine Small Doors', 'queued', None))
ASKS = 'Close Harbour Lights and play Tin Rockets?'


def played(folder, games=GAMES, front='TEST'):
    """The list, with its artwork in this folder."""
    folder.mkdir(exist_ok=True)
    found = []
    for number, (name, state, art) in enumerate(games):
        path = folder / f'{number}.png'
        if art:
            draw(art, path)
        found.append({'product_id': front if number == 0 else f'PRODUCT{30 + number}', 'name': name, 'state': state,
                      'artwork': str(path) if art else None})
    return found


def show(rig, games, **more):
    layout(rig, **screen(rig, ['session', 'games'], 'games'))
    rig.start(**more)
    rig.state(games=games)
    rig.open()


def plays(rig):
    return [request['play-instead']['product_id'] for request in rig.overlay.requests()
            if isinstance(request, dict) and 'play-instead' in request]


def reach(rig, tree, name, button='down', tries=14):
    """To what has this name, with a controller."""
    for _ in range(tries):
        if (tree.focus() or '').startswith(name):
            return True
        rig.pad.press(button)
    return (tree.focus() or '').startswith(name)


def games(rig):
    tree = Tree()
    # The login's checks before this one leave a game of theirs.
    end_game(rig)
    rig.game = rig.scene('game', rig.bar_dir)
    listed = played(rig.runtime / 'covers')
    layout(rig, **screen(rig, ['session'], 'session'))
    rig.start()
    rig.open()
    watched = lambda: [r['watch'][1] for r in rig.overlay.requests()
                       if isinstance(r, dict) and r.get('watch', [None])[0] == 'games']
    rig.check('nobody reads the list before somebody looks', True not in watched(), watched())
    rig.tab('Games')
    rig.check('its button on the bar opens Games, and the list is asked for', soon(lambda: watched()[-1:] == [True]), watched())
    rig.check('before it is there the widget says so', soon(lambda: 'Loading…' in tree.names()), tree.names())
    rig.state(games={'last': []})
    rig.check('an empty list says so', soon(lambda: tree.says('Games you play appear here')), tree.names())
    rig.state(games='unreadable')
    rig.check('one that cannot be read too', soon(lambda: tree.says("can't be read")), tree.names())
    rig.state(games={'last': listed})
    says = {'Harbour Lights, Playing now', 'Tin Rockets, Update ready', 'Paper Orchard', 'Second Tide, Running',
            'Quiet Signal, Downloading 40%', 'Moss and Ember, Unavailable to this account', 'Glass Meridian'}
    rig.check('the games are there with their states', soon(lambda: says <= tree.names()), says - tree.names())
    rig.close()
    rig.open()
    box = widget(rig, 'Games')
    rig.check('and with their artwork', soon(lambda: all(coloured(rig.shot('games'), art, box) > 100
                                                         for art in (OWL, HERON, BOATS))))
    rig.close()
    rig.check('the closed bar reads nothing', soon(lambda: watched()[-1:] == [False]), watched())
    rig.overlay.requests(clear=True)
    rest(1.5)
    rig.check('and asks for nothing', not rig.overlay.requests(), rig.overlay.requests())

    # With a controller alone.
    rig.open()
    rig.pad.press('rb', 'rb')
    rig.check('RB leads to the game in front, which is marked', tree.where() == ('Games', 'Harbour Lights, Playing now'), tree.where())
    rig.overlay.requests(clear=True)
    rig.pad.press('a')
    rest(.3)
    rig.check('it does nothing', not rig.overlay.is_closed() and not plays(rig)
              and tree.focus() == 'Harbour Lights, Playing now', (tree.focus(), rig.overlay.seen))
    rig.pad.press('down')
    rig.check('down goes to the next one', soon(lambda: tree.focus() == 'Tin Rockets, Update ready'), tree.focus())
    rig.pad.press('x')
    rest(.2)
    rig.check('Games cannot be pinned', not rig.layout_now()['pinned'], rig.layout_now())
    rig.pad.press('a')
    rig.check('another game is asked for first', soon(lambda: ASKS in tree.names()) and not plays(rig), tree.names())
    rig.check('with a word on what is not saved', tree.says('What Harbour Lights has not saved may be lost'), tree.names())
    rig.check('and the focus is on the harmless answer', tree.focus() == 'Keep playing', tree.focus())
    rig.pad.press('a')
    rig.check('which goes back to that game and starts nothing', soon(lambda: tree.focus() == 'Tin Rockets, Update ready')
              and not plays(rig), (tree.focus(), plays(rig)))
    rig.pad.press('a')
    soon(lambda: tree.focus() == 'Keep playing')
    rig.pad.press('b')
    rig.check('so does B', soon(lambda: tree.focus() == 'Tin Rockets, Update ready') and not plays(rig)
              and not rig.overlay.is_closed(), (tree.focus(), plays(rig)))
    rig.check('a game that is downloading can be reached', reach(rig, tree, 'Quiet Signal'), tree.focus())
    rig.pad.press('a')
    rest(.3)
    rig.check('and nothing is closed for it', not tree.says('Close Harbour Lights and') and not plays(rig), tree.names())
    rig.check('the last game can be reached', reach(rig, tree, 'Nine Small Doors'), tree.focus())
    rig.pad.press('a')
    rig.check('one with an update that waits can be chosen', soon(
        lambda: 'Close Harbour Lights and play Nine Small Doors?' in tree.names()), tree.names())
    rig.pad.press('b')
    soon(lambda: tree.focus() == 'Nine Small Doors, Queued')
    # One at the end that can be played, there and back.
    reach(rig, tree, 'Lantern Row', 'up')
    # Without the scroll bar, which comes and goes.
    rows = (*box[:2], box[2] - 16, box[3])
    seen = rig.shot('games')
    rig.pad.press('a')
    soon(lambda: tree.focus() == 'Keep playing')
    rig.pad.press('b')
    rig.check('a question leaves the list where it was', soon(lambda: tree.focus() == 'Lantern Row, Not playable')
              and soon(lambda: rig.shot('games').crop(rows).tobytes() == seen.crop(rows).tobytes()), tree.focus())
    rig.check('and the first again', reach(rig, tree, 'Tin Rockets', 'up'), tree.focus())
    # A list that changes under the player's hand.
    rig.state(games={'last': [listed[0], listed[3], *listed[1:3], *listed[4:]]})
    rest(.4)
    rig.check('an update keeps the focus on its game', tree.focus() == 'Tin Rockets, Update ready', tree.focus())
    rig.pad.press('a')
    soon(lambda: tree.focus() == 'Keep playing')
    rest(.6)
    rig.pad.press('right', 'a')
    rig.check('yes asks for it once', soon(lambda: plays(rig) == ['PRODUCT31']), plays(rig))
    rig.check('and the bar says that it waits', soon(lambda: 'Waiting for Harbour Lights to close…' in {
        n.split('… ')[0] + '…' if n and n.startswith('Waiting') else n for n in tree.names()}), tree.names())
    rig.shot('games-waiting')
    rig.state(stays='open')
    rig.check('a game that stays open is said to be', soon(lambda: tree.says('It did not close, so Tin Rockets was not started')),
              tree.names())
    rig.check('and the way back has the focus', tree.focus() == 'Back to the games', tree.focus())
    rig.shot('games-stays')
    rig.pad.press('a')
    rig.check('which leads to the list', soon(lambda: tree.focus() == 'Tin Rockets, Update ready'), tree.focus())
    rig.check('nothing more was asked for', plays(rig) == ['PRODUCT31'], plays(rig))
    rig.close()

    # With keyboard and mouse.
    rig.launch(can_stop=False)
    rig.state(games={'last': listed})
    rig.open()
    rig.key('ctrl', 'tab')
    rig.key('ctrl', 'tab')
    rig.key('down')
    rig.key('enter')
    rig.check('a game that cannot be asked to close is not asked', soon(lambda: tree.says("Ferestre can't close Harbour Lights"))
              and len(plays(rig)) == 0, tree.names())
    rig.key('esc')
    rig.check('Esc goes back to the list', soon(lambda: tree.focus() == 'Tin Rockets, Update ready')
              and not rig.overlay.is_closed(), tree.focus())
    rig.launch()
    rig.close()
    rig.open()
    x, y, width, _ = rig.opened['widgets']['Games']
    # On the second row, away from the pointer's place on the question.
    rig.session.move(x + width * .7, y + 130)
    rest(.1)
    rig.press_button()
    rig.check('a click asks', soon(lambda: ASKS in tree.names()), tree.names())
    rig.key('esc')
    soon(lambda: ASKS not in tree.names())
    # As the second click of a double one would, with the answer under it.
    rig.session.move(x + width * .7 + 3, y + 131)
    rest(.1)
    before, now = plays(rig), time.monotonic()
    rig.press_button()
    rig.key('right')
    rig.key('enter')
    if time.monotonic() - now < .45:
        rig.check('an answer that comes with the question does not count', plays(rig) == before
                  and soon(lambda: ASKS in tree.names()), plays(rig))
    else:
        print('skipped: an answer that comes with the question, on a machine this slow', flush=True)
        # It counted, and the game is waited for.
        rig.state(stays='open')
        soon(lambda: tree.focus() == 'Back to the games')
    rig.key('esc')
    rig.close()

    # Where this game can be suspended, and one is.
    rig.launch(can_suspend=True)
    rig.state(games={'last': [*listed[:2], {**listed[2], 'state': 'suspended'}, *listed[3:]]})
    rig.overlay.requests(clear=True)
    rig.open()
    rig.check('a suspended game is said to be', soon(lambda: 'Paper Orchard, Suspended' in tree.names()), tree.names())
    rig.pad.press('rb', 'rb')
    rig.check('it can be chosen', reach(rig, tree, 'Tin Rockets') and reach(rig, tree, 'Paper Orchard'), tree.focus())
    rig.pad.press('a')
    rig.check('and this one can be suspended for it, or closed',
              soon(lambda: 'Play Paper Orchard instead of Harbour Lights?' in tree.names())
              and {'Close and play', 'Suspend and play'} <= tree.names() and tree.focus() == 'Keep playing', tree.names())
    rig.shot('games-suspend')
    rest(.6)
    rig.pad.press('down')
    rig.check('down goes to Suspend and play', soon(lambda: tree.focus() == 'Suspend and play'), tree.focus())
    rig.pad.press('a')
    closed = rig.overlay.wait('closed')
    asked = [r['play-instead'] for r in rig.overlay.requests() if isinstance(r, dict) and 'play-instead' in r]
    rig.check('it closes the bar and asks for it once', closed['reason'] == 'suspend' and len(asked) == 1
              and asked[0]['suspend'], (closed, asked))
    rig.launch(can_stop=False, can_suspend=True)
    rig.open()
    rig.pad.press('rb', 'rb')
    reach(rig, tree, 'Tin Rockets')
    rig.pad.press('a')
    rig.check('one that cannot be asked to close can still be suspended',
              soon(lambda: 'Suspend and play' in tree.names()) and 'Close and play' not in tree.names(), tree.names())
    rig.pad.press('b')
    rig.close()

    # With Suspend games on in Settings, one press is enough, and counts once.
    asked = lambda: [r['play-instead'] for r in rig.overlay.requests() if isinstance(r, dict) and 'play-instead' in r]
    rig.launch(can_suspend=True)
    rig.state(aside='at-once')
    rig.overlay.requests(clear=True)
    rig.open()
    rig.pad.press('rb', 'rb')
    rig.check('the game to change to is reached', reach(rig, tree, 'Tin Rockets'), tree.focus())
    rig.pad.press('a', 'a')
    closed = rig.overlay.wait('closed')
    rest(.5)
    rig.check('with the setting on this game is suspended without a question', closed['reason'] == 'suspend'
              and [(a['product_id'], a['suspend']) for a in asked()] == [('PRODUCT31', True)], (closed, asked()))
    rig.open()
    rig.check('the bar that opens again asks nothing', ASKS not in tree.names()
              and not any('instead of' in (n or '') for n in tree.names()), tree.names())
    rig.pad.press('rb', 'rb')
    reach(rig, tree, 'Tin Rockets')
    rig.pad.press('a')
    rig.check('and takes another choice', rig.overlay.wait('closed')['reason'] == 'suspend' and soon(
        lambda: len(asked()) == 1), asked())
    # It was asked to close a moment ago.
    rig.open()
    rig.state(stop='asked')
    rig.pad.press('rb', 'rb')
    reach(rig, tree, 'Tin Rockets')
    rig.pad.press('a')
    rig.check('a game that is closing is not suspended', soon(lambda: tree.says('The game is closing.'))
              and not asked(), tree.names())
    rig.pad.press('b')
    rig.close()
    why = 'This game uses anti-cheat, which may take the pause for cheating.'
    rig.launch(can_suspend=False, suspend_refusal=why)
    rig.state(aside={'cannot': why})
    rig.open()
    rig.pad.press('rb', 'rb')
    reach(rig, tree, 'Tin Rockets')
    rig.pad.press('a')
    rig.check('one that cannot be suspended is asked about, with the reason', soon(lambda: ASKS in tree.names())
              and tree.says(why) and 'Suspend and play' not in tree.names() and not asked(), tree.names())
    rig.shot('games-cannot-suspend')
    rig.pad.press('b')
    rig.close()


def change(rig):
    """From one game to the next, with nothing made up but the games: Proton,
    Wine and what they run are the stand-ins of test_bar_launch.py. The command
    line, the bar and Ferestre's window are not."""
    if not rig.args.ferestre:
        return
    os.environ['FERESTRE_BINARY'] = str(rig.args.ferestre)
    import test_bar_launch as cli
    rig.stop()
    end_game(rig)
    case = cli.BarLaunch()
    case.setUp()
    # Its games end after two minutes, which this can take longer than.
    case.script(case.home / 'runtime/proton', cli.PROTON.replace('"120"', '"1200"'))
    windows = lambda: processes(rig.args.ferestre.with_name('ferestre-gui'))

    def end_windows():
        for pid in windows():
            os.kill(pid, signal.SIGTERM)
    try:
        switch(rig, case, windows)
    finally:
        end_windows()
        rig.overlay = None
        end_game(rig)
        case.doCleanups()
        # Where this stopped half-way, the end of its games can start another.
        rest(1)
        end_windows()


# The games of `change`, by product.
ONE, TWO, THREE, FOUR = 'LOCAL-HARBOUR-LIGHTS', 'LOCAL-TIN-ROCKETS', 'LOCAL-PAPER-ORCHARD', 'LOCAL-SECOND-TIDE'


class Notices:
    """What the desktop is asked to show, whether it can or not."""

    def __init__(self, rig):
        self.log = rig.runtime / 'notices'
        with self.log.open('w') as out:
            self.child = subprocess.Popen(
                ['dbus-monitor', '--session', "interface='org.freedesktop.Notifications',member='Notify'"],
                env=rig.session.env, stdout=out)
        until('dbus-monitor', lambda: self.log.stat().st_size, 10)

    def all(self):
        """The title and the text of each."""
        texts = [line.strip()[8:-1] for line in self.log.read_text().splitlines() if line.startswith('   string "')]
        return [tuple(texts[at + 2:at + 4]) for at, text in enumerate(texts) if text == 'Ferestre']

    def stop(self):
        self.child.terminate()
        self.child.wait()


def switch(rig, case, windows):
    tree = Tree()
    log = case.home / 'state/ferestre/overlay.log'
    for product, name in ((ONE, 'Harbour Lights'), (TWO, 'Tin Rockets'), (THREE, 'Paper Orchard'),
                          (FOUR, 'Second Tide')):
        slug = product.lower()
        case.recipe(product=product, slug=slug)
        recipe = case.home / f'titles/{slug}.toml'
        recipe.write_text(recipe.read_text().replace('"Bar Fixture"', f'"{name}"'))
        # All were played before.
        played_ = case.home / f'state/ferestre/launches/{product}.stderr'
        played_.parent.mkdir(parents=True, exist_ok=True)
        played_.touch()
    (log.parent / 'bar.json').write_text(json.dumps(screen(rig, ['session', 'games'], 'games')))
    # The bar starts the command line beside it, which gets only what a desktop's
    # session has. So the bar is a copy, with one that knows this test's folders.
    folder = case.home / 'bin'
    folder.mkdir()
    shutil.copy2(rig.args.overlay, folder / 'ferestre-overlay')
    known = ' '.join(f"{name}='{case.env[name]}'" for name in ('FERESTRE_TITLES', 'XODUS_PROTON_DIR', 'XODUS_STEAM_DIR'))
    overlays = real_bar(rig, case, folder / 'ferestre-overlay', known)
    case.script(folder / 'ferestre', f"""#!/bin/sh
export {known} FERESTRE_OVERLAY='{case.env['FERESTRE_OVERLAY']}'
export FERESTRE_NO_KEEP_AWAKE=1 FERESTRE_PERFORMANCE_READY=1 PROTON_USE_WINED3D=0
exec {rig.args.ferestre} "$@"
""")

    def to(name):
        toggle(rig, case.env)
        opened(rig, 'command')
        until('the screen reader to see the bar', lambda: tree.where()[0], 30)
        # Sway ends the first game's fullscreen when the other comes to the front.
        # In a small window RB goes through all widgets, one at a time.
        for _ in range(12):
            if tree.where()[0] == 'Games':
                break
            rig.pad.press('rb')
        return reach(rig, tree, name)

    def confirm():
        rig.pad.press('a')
        soon(lambda: tree.focus() == 'Keep playing')
        rest(.6)
        rig.pad.press('right', 'a')

    asked = lambda: case.calls('wine-calls').splitlines()
    seen = case.games / 'seen'
    game = lambda: json.loads(seen.read_text())
    which = lambda run: Path(run['env']['STEAM_COMPAT_DATA_PATH']).name

    first = case.launch(product=ONE)
    one = case.seen(first)
    rig.overlay = Logged(log)
    # Earlier checks leave windows, so these names are not theirs.
    rig.game = rig.scene('harbour', Path(one['env']['FERESTRE_BAR_DIR']))
    rig.check('the bar has both games, from what Ferestre keeps', to('Harbour Lights, Playing now')
              and soon(lambda: 'Tin Rockets' in tree.names()), tree.names())

    # The player thinks better of it.
    reach(rig, tree, 'Tin Rockets')
    rig.pad.press('a')
    rig.check('the bar asks first', soon(lambda: ASKS in tree.names()), tree.names())
    rig.pad.press('a')
    rig.check('Keep playing leads back to the list', soon(lambda: tree.focus() == 'Tin Rockets'), tree.focus())
    rest(1)
    rig.check('and nothing was closed or started', not asked() and not windows() and case.running(one['pid'])
              and not rig.overlay.is_closed(), (asked(), windows()))

    # The game stays open.
    confirm()
    rig.check('yes asks the game to close', soon(lambda: tree.says('Waiting for Harbour Lights to close')), tree.names())
    rig.check('as Stop does, once', soon(lambda: len(asked()) == 1) and asked()[0].endswith(' taskkill /IM FakeGame.exe'),
              asked())
    rig.check('one that stays open is said to be', soon(lambda: tree.says('Harbour Lights is still open'), 40), tree.names())
    rig.check('and was not ended, nor the other one started', case.running(one['pid']) and not windows()
              and len(asked()) == 1 and which(game()) == which(one), (asked(), windows()))

    # It closes after a while.
    rig.pad.press('a')
    rig.check('back in the list the focus is on the game that was chosen', soon(lambda: tree.focus() == 'Tin Rockets'),
              tree.where())
    seen.unlink()
    confirm()
    rig.check('the game is asked again', soon(lambda: len(asked()) == 2), asked())
    rest(1.5)
    rig.check('nothing starts before it is gone', not windows() and not seen.exists(), windows())
    os.kill(one['pid'], signal.SIGTERM)
    end_game(rig)
    closed = rig.overlay.wait('closed')
    # Without systemd the launch ends its bar too, at the same moment.
    rig.check('the bar goes with its game', closed['reason'] in ('game-gone', 'quit'), closed)
    rig.check('its launch ends well', first.wait(25) == 0, case.errors()[-600:])
    rig.check("and Ferestre's window plays the other one", soon(seen.exists, 40), (windows(), log.read_text()[-600:]))
    two = game()
    rig.check('which is the one that was chosen, in one window', TWO.lower() in which(two) and len(windows()) == 1,
              (which(two), windows()))
    rig.game = second = rig.scene('rockets', Path(two['env']['FERESTRE_BAR_DIR']))
    if rig.front() != 'rockets':
        # No real game is there before Ferestre's window. On GNOME that stays in front then.
        rig.to_front('rockets')
    rig.overlay.wait('ready', 30)
    rig.check('it has a bar of its own', len(overlays()) == 1, overlays())
    rig.check('where it is the one in front', to('Tin Rockets, Playing now'), tree.names())
    rig.check('and the way back is there', soon(lambda: 'Harbour Lights' in tree.names()), tree.names())
    rig.pad.press('b', 'b')
    rig.overlay.wait('closed')

    # Both run.
    again = case.launch(product=ONE)
    one = case.seen(again)
    first = rig.scene('harbour', Path(one['env']['FERESTRE_BAR_DIR']))
    rig.check('a game that runs can be gone to', to('Tin Rockets, Running'), tree.names())
    rig.pad.press('a')
    closed = rig.overlay.wait('closed')
    rig.check('that closes the bar', closed['reason'] == 'other-game', closed)
    rig.check('and it comes to the front', soon(lambda: rig.front() == 'rockets'), rig.front())
    rest(1.5)
    rig.check('where it stays', rig.front() == 'rockets', rig.front())
    rig.check('neither was asked to close, and nothing was started', not asked() and case.running(one['pid'])
              and case.running(two['pid']) and which(game()) == which(one), asked())
    rig.check('the way back is the same', to('Harbour Lights, Running'), tree.names())
    rig.pad.press('a')
    rig.overlay.wait('closed')
    rig.check('to the first one', soon(lambda: rig.front() == 'harbour'), rig.front())

    # One is to make room, and the player closes the bar to see what it asks.
    notices = Notices(rig)
    to('Paper Orchard')
    confirm()
    rig.check('the first one is asked to close for a third', soon(lambda: len(asked()) == 1), asked())
    rig.pad.press('b', 'b')
    # Until then the bar sees to it that the first one is in front.
    rig.overlay.wait('focus')
    rig.to_front('rockets')
    to('Paper Orchard')
    confirm()
    rig.check('meanwhile the other one is not', soon(lambda: tree.says('Another game is about to start'))
              and len(asked()) == 1, (asked(), tree.names()))
    rig.pad.press('b', 'b', 'b')
    rig.overlay.wait('closed')
    calls = case.games / 'wine-calls'
    if starts_again := rig.overlay.ready['backend'] == 'layer-shell' and rig.args.session != 'sway':
        rig.overlay.said()
        (case.home / 'runtime/files/share/ferestre/capabilities.json').write_text(
            '{"capabilities": ["input.bar-suppress", "bar.keep-focus"]}')
        before = calls.read_text()
        four = case.seen(case.launch(product=FOUR))
        calls.write_text(before + case.calls('wine-calls'))
        rest(2)
        rig.check('a game that needs the bar to start again waits for that',
                  not any(event['event'] == 'restarting' for event in rig.overlay.said()), rig.overlay.seen[-5:])
    seen.unlink(missing_ok=True)
    told = ('Harbour Lights is still open', 'Paper Orchard was not started.')
    rig.check('without the bar the desktop says that it stays open', soon(notices.all, 40) and notices.all() == [told],
              notices.all())
    rest(1.5)
    rig.check('nothing was started, and nobody else was asked', not seen.exists() and len(asked()) == 1
              and case.running(one['pid']) and case.running(two['pid']), asked())
    notices.stop()
    os.kill(two['pid'], signal.SIGTERM)
    if starts_again:
        rig.check('then it does start again', rig.overlay.wait('restarting', 15)['backend'] == 'x11')
        os.kill(four['pid'], signal.SIGTERM)
    os.killpg(second.pid, signal.SIGTERM)
    second.wait(5)
    os.kill(one['pid'], signal.SIGTERM)
    rig.game = first


def shots(rig):
    """A picture of the widget in every state."""
    listed = played(rig.runtime / 'covers')
    corner = rig.session.outputs[0]
    away = lambda: rig.session.move(corner[2] / 2, corner[3] - 8)
    tree = Tree()
    show(rig, {'last': listed})
    away()
    rest(1)
    rig.shot('games')
    for _ in range(12):
        if tree.where()[0] == 'Games':
            break
        rig.pad.press('rb')
    reach(rig, tree, 'Tin Rockets')
    rig.shot('games-pad')
    rig.pad.press('a')
    rest(.7)
    rig.shot('games-question')
    rig.pad.press('right', 'a')
    rest(.3)
    rig.shot('games-waiting')
    rig.state(stays='open')
    rest(.3)
    rig.shot('games-stays')
    rig.pad.press('a')
    reach(rig, tree, 'Nine Small Doors')
    rig.shot('games-end')
    for name, state in (('empty', {'last': []}), ('unreadable', 'unreadable')):
        rig.state(games=state)
        rest(.3)
        rig.shot(f'games-{name}')
    rig.close()


CHECKS = (games, change)
