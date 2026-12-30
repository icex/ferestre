"""What a player does in Ferestre's window: ui.py start | COMMAND ARGS...

  names [ROLE]        every name that the window shows
  press NAME [N]      press the button, row or switch of this name
  wait NAME [S]       until something has this name, or has it in it
  gone NAME [S]       until nothing has

With UI_OF=ferestre-guard it is about the window before a shutdown."""
import os, subprocess, sys, time
import gi
gi.require_version('Atspi', '2.0')
from gi.repository import Atspi

A = '/home/player/app/usr/bin/'
OF = os.environ.get('UI_OF', '')


def app():
    root = Atspi.get_desktop(0)
    for i in range(root.get_child_count()):
        one = root.get_child_at_index(i)
        try:
            with open(f'/proc/{one.get_process_id()}/comm') as file:
                comm = file.read().strip()
            if 'ferestre' in (one.get_name() or '').lower() and (comm == OF if OF else comm != 'ferestre-guard'):
                return one
        except Exception:
            pass


def walk(node, depth=0):
    if node is None or depth > 60:
        return
    yield node
    try:
        count = node.get_child_count()
    except Exception:
        return
    for i in range(count):
        try:
            yield from walk(node.get_child_at_index(i), depth + 1)
        except Exception:
            pass


def shown():
    for node in walk(app()):
        try:
            if node.get_state_set().contains(Atspi.StateType.SHOWING):
                yield node
        except Exception:
            pass


def text(node):
    try:
        return (node.get_name() or '') + ' ' + (node.get_description() or '')
    except Exception:
        return ''


def main(what, *args):
    if what == 'start':
        subprocess.run(['systemctl', '--user', 'reset-failed'], stderr=subprocess.DEVNULL)
        subprocess.run(['systemd-run', '--user', '-q', f'--unit=ferestre-window-{time.time_ns()}', '-p', 'KillMode=process',
                        '-p', 'StandardOutput=append:/home/player/gui.log', '-p', 'StandardError=append:/home/player/gui.log',
                        A + 'ferestre-gui'], check=True)
        return main('wait', 'Judge', '60')
    if what == 'names':
        for node in shown():
            if not args or node.get_role_name() == args[0]:
                if text(node).strip():
                    print(node.get_role_name(), '|', node.get_name(), '|', node.get_description())
        return 0
    limit = time.monotonic() + float(args[1] if len(args) > 1 and what != 'press' else 30)
    while time.monotonic() < limit:
        if what == 'press':
            found = [n for n in shown() if n.get_name() == args[0] and n.get_role_name() != 'label']
            nth = int(args[1]) if len(args) > 1 else 0
            for node in found[nth:]:
                at = node
                for _ in range(4):
                    try:
                        action = at.get_action_iface()
                        count = action.get_n_actions() if action else 0
                    except Exception:
                        count = 0
                    if count:
                        role = at.get_role_name()    # it may be gone after that
                        at.do_action(0)
                        print('pressed', role, args[0])
                        return 0
                    at = at.get_parent()
        else:
            is_there = [text(n).strip() for n in shown() if args[0] in text(n)]
            if bool(is_there) == (what == 'wait'):
                print(what, args[0], is_there[:2])
                return 0
        time.sleep(.3)
    print('NOT', what, args)
    return 1


sys.exit(main(*sys.argv[1:]))
