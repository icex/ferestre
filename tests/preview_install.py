#!/usr/bin/env python3
"""The commands in a preview's INSTALL.md, as somebody pastes them.

Every block goes into an interactive zsh in which `mv`, `cp` and `rm` ask before
they overwrite, with an older Ferestre and a released runtime in the home. After
each block this looks at what is there: the new AppImage, the kept old one, the
test runtime beside the other; and after Undo, that nothing is left. In between
the launcher's own plan says which runtime a launch would take.

    preview_install.py PREVIEW

HOME has to be empty: it is for a container of tests/run-preview-tests.sh.
"""
import json
import os
from pathlib import Path
import re
import subprocess
import sys

TEST_RUNTIME = 'TEST-bar-input'
RELEASED = '11.0.20261223.1'  # Any version will do.
OLD_FERESTRE = '#!/bin/sh\necho 0.0.1\n'

results = []


def check(what, good, detail=''):
    results.append(bool(good))
    print(f"{'ok  ' if good else 'FAIL'} {what}" + (f'   [{detail}]' if detail != '' else ''), flush=True)
    return good


def finish():
    print(f'{sum(results)} of {len(results)} checks passed')
    sys.exit(not results or not all(results))


def write_recipe(home, name, product, game, arguments=()):
    """A local game, as the window saves one that a player adds."""
    titles = home / '.config/ferestre/titles'
    titles.mkdir(parents=True, exist_ok=True)
    (titles / f'{product.lower()}.toml').write_text(f'''schema = 1
[title]
product-id = "{product}"
name = "{name}"
slug = "{product.lower()}"
kind = "local"
[install]
dir = "{game.parent}"
[launch]
executable = "{game.name}"
args = {json.dumps(list(arguments))}
[status]
state = "untested"
summary = "For the preview's tests"
''')


class Preview:
    def __init__(self, folder):
        self.folder, self.home = Path(folder).resolve(), Path(os.environ['HOME'])
        self.programs = self.home / '.local/bin'
        self.installed = self.programs / 'ferestre.AppImage'
        self.runtimes = self.home / '.local/state/ferestre/runtimes'
        self.text = (self.folder / 'INSTALL.md').read_text()
        self.version = re.match(r'# Ferestre (\S+): a preview', self.text).group(1)
        self.image = self.folder / f'ferestre-{self.version}-x86_64.AppImage'
        # The blocks of commands, by the heading they are under.
        self.blocks = {title: re.findall(r'```sh\n(.*?)```', body, re.S) for title, body in
                       re.findall(r'^## (.*?)\n(.*?)(?=^## |\Z)', self.text, re.S | re.M)}

    def prepare(self):
        """What the player has before."""
        self.programs.mkdir(parents=True)
        self.installed.write_text(OLD_FERESTRE)
        self.installed.chmod(0o755)
        released = self.runtimes / RELEASED
        manifest = released / 'files/share/ferestre/capabilities.json'
        manifest.parent.mkdir(parents=True)
        manifest.write_text('{"capabilities": []}')
        (released / 'proton').write_text('#!/bin/sh\n')
        (released / 'version').write_text(f'1 {RELEASED}\n')

    def paste(self, block, shell=('zsh', '-i')):
        """One line after the other, whatever each returns. What it printed."""
        done = subprocess.run(shell, input=block, cwd=self.folder, capture_output=True, text=True, timeout=900)
        printed = [line for line in (done.stdout + done.stderr).splitlines() if line.strip()]
        for line in [f'$ {line}' for line in block.strip().splitlines()] + printed[:20]:
            print('     ' + line)
        return printed

    def plan(self, product, **more):
        """The runtime a launch of this game would take."""
        done = subprocess.run([self.installed, '--json', 'run', product, '--dry-run'],
                              env={**os.environ, **more}, capture_output=True, text=True, timeout=60)
        return Path(json.loads(done.stdout)['plan']['env_set']['PROTON_DIR']) if done.returncode == 0 else done.stderr


def main():
    preview = Preview(sys.argv[1])
    home, blocks, installed, runtimes = preview.home, preview.blocks, preview.installed, preview.runtimes
    test, released = runtimes / TEST_RUNTIME, runtimes / RELEASED
    preview.prepare()
    (home / '.zshrc').write_text("alias mv='mv -i' cp='cp -i' rm='rm -i'\nPS1= PS2=\nunsetopt zle prompt_cr prompt_sp\n")

    check('nothing is left to fill in', not re.search(r'@[A-Z]+@', preview.text))
    running, sums = blocks['Before you start']
    check('nothing is running, and that prints nothing', preview.paste(running) == [])
    files = sorted(p.name for p in preview.folder.iterdir() if p.name != 'SHA256SUMS')
    right = sorted(re.findall(r'^(\S+): OK$', '\n'.join(preview.paste(sums)), re.M))
    check('the checksums cover every file, and are right', right == files, right)

    ferestre, menu, runtime = blocks['Install']
    kept = preview.programs / f'ferestre.AppImage.before-{preview.version}'
    check('the last line of the first block prints the version', preview.paste(ferestre)[-1:] == [preview.version])
    for time in ('the first', 'a second'):
        check(f'{time} time: the new one is in its place, and the old one is kept',
              installed.read_bytes() == preview.image.read_bytes() and kept.read_text() == OLD_FERESTRE
              and sorted(preview.programs.iterdir()) == [installed, kept])
        if time == 'the first':
            preview.paste(ferestre)
    preview.paste(runtime)
    check('the test runtime is beside the other', (test / 'files/bin/wine').exists()
          and sorted(runtimes.iterdir()) == sorted([released, test]))
    commits = re.findall(r'\b(?:Proton|Wine) ([0-9a-f]{40})\b', preview.text)
    note = (test / f'{TEST_RUNTIME}.txt').read_text()
    check('it says that it is no release, and names the commits that INSTALL.md names',
          len(commits) == 2 and 'not a release' in note and all(commit in note for commit in commits))
    check('it keeps controllers and the mouse from the game',
          '"input.bar-suppress"' in (test / 'files/share/ferestre/capabilities.json').read_text())
    (test / 'untouched').touch()
    check('a second time it says so and changes nothing',
          preview.paste(runtime) == ['There is one already.'] and (test / 'untouched').exists())

    preview.paste(menu)
    entry = home / '.local/share/applications/io.github.icex.ferestre.desktop'
    check('the menu entry starts the preview', entry.exists() and f'{installed}' in entry.read_text()
          and installed.read_bytes() == preview.image.read_bytes())

    (home / 'game').mkdir()
    (home / 'game/game.exe').write_bytes(b'MZ')
    write_recipe(home, 'Plan', 'LOCAL-PLAN', home / 'game/game.exe')
    choices = home / '.config/ferestre/runtime-selections.toml'
    check('with nothing chosen a launch takes the released runtime', preview.plan('LOCAL-PLAN') == released)
    once, = blocks['Use the test runtime for a game']
    printed = '\n'.join(preview.paste(once.replace(' run ID', ' --json run LOCAL-PLAN --dry-run | grep PROTON_DIR')))
    check('the command for one start takes the test runtime', f'"{test}"' in printed)
    choices.write_text(f'[titles]\nLOCAL-PLAN = "{test}"\n')
    check('so does a game it was chosen for', preview.plan('LOCAL-PLAN') == test)
    choices.write_text(f'default = "{released}"\n')
    check('a saved choice counts before the command, as INSTALL.md says',
          preview.plan('LOCAL-PLAN', XODUS_PROTON_DIR=str(test)) == released)
    choices.unlink()

    undo, = blocks['Undo']
    preview.paste(undo)
    check('undone: the old Ferestre is back, and nothing else is there', installed.read_text() == OLD_FERESTRE
          and os.access(installed, os.X_OK)
          and sorted(p.name for p in preview.programs.iterdir()) == ['ferestre', 'ferestre.AppImage'])
    check('and the released runtime is the only one', list(runtimes.iterdir()) == [released])
    finish()


if __name__ == '__main__':
    main()
