#!/usr/bin/env python3
"""Drive the window the way a person does, and check what it says.

The unit tests cover every decision the GUI makes, because that logic lives in
`model.rs` and imports no toolkit. What they cannot cover is whether any of it
is wired to a widget: a row that renders with the wrong label, a button that
calls nothing, a section that never draws. That is what this checks, and it
checks it by pressing the buttons rather than by comparing screenshots -- a
pixel diff fails on a font change and passes on a dead button, which is exactly
backwards.

It drives the real window through AT-SPI, the accessibility bus, so the thing
under test is the shipped binary with no test hooks compiled into it.

    tests/gui_smoke.py [--binary target/debug/ferestre-gui] [--keep]

Needs at-spi2-core and the Atspi GObject bindings. Exits non-zero on the first
failed expectation, and prints what it found so a failure is diagnosable
without a rerun.
"""

import argparse
import ctypes
import ctypes.util
import glob
import json
import os
import re
import shutil
import shlex
import http.server
import threading
import subprocess
import struct
import sys
import tempfile
import time
import tomllib
import warnings

import gi

# PyGObject warns that Atspi.Action.get_action_name is deprecated. The
# replacement is not in this version, and the noise buries real output.
warnings.filterwarnings("ignore", category=DeprecationWarning, module="gui_smoke")

gi.require_version("Atspi", "2.0")
from gi.repository import Atspi, GLib  # noqa: E402

# Long enough for a redraw to land on a loaded machine, short enough that a
# hang is reported as a failure rather than as a hung test run.
TIMEOUT = 20.0
POLL = 0.2


SMOKE_APP_ID = "io.github.icex.ferestre.SmokeTest"


class Failure(Exception):
    pass


def find_app(pid, deadline):
    """The application object *this* launcher registered, once it appears.

    By process id, not by name. A leftover window from an earlier run answers to
    the same name, and attaching to it produces failures that describe a process
    the test did not start -- which is a long way to walk before noticing.
    """
    while time.monotonic() < deadline:
        desktop = Atspi.get_desktop(0)
        for i in range(desktop.get_child_count()):
            child = desktop.get_child_at_index(i)
            if child is None:
                continue
            try:
                if child.get_process_id() == pid:
                    return child
            except Exception:
                continue
        time.sleep(POLL)
    raise Failure(f"no accessible application with pid {pid}; is AT-SPI running?")


# libadwaita nests hard: ToolbarView > ToastOverlay > ScrolledWindow > Box >
# PreferencesPage > its own scroller > Clamp > Box > PreferencesGroup > Box >
# ListBox > row > Box > Label is fourteen deep before any text appears.
TREE_DEPTH = 30


def walk(node, depth=0, limit=TREE_DEPTH):
    """Every node in the tree, breadth of the whole window.

    A vanished node is skipped rather than raised. The tree is live and a
    redraw destroys widgets while this is reading them, so asking a node that
    has just gone fails with "No such interface" -- which is the window working
    normally, not a failed expectation. Every caller here polls, so the next
    pass sees the tree that replaced it.
    """
    yield node, depth
    if depth >= limit:
        return
    try:
        count = node.get_child_count()
    except GLib.GError:
        return
    for i in range(count):
        try:
            child = node.get_child_at_index(i)
        except GLib.GError:
            continue
        if child is not None:
            yield from walk(child, depth + 1, limit)


def describe(node):
    try:
        role = node.get_role_name()
        name = node.get_name() or ""
    except GLib.GError:
        return "<gone>"
    return f"{role}:{name!r} description={node.get_description()!r}"


def texts(root):
    """Every label and name in the tree, for substring assertions."""
    found = []
    for node, _ in walk(root):
        try:
            name = node.get_name()
        except GLib.GError:
            continue
        if name:
            found.append(name)
        description=node.get_description() or ""
        if " · " in description:
            found.append(description)
    return found


def wait_for(root, predicate, what, deadline):
    last = None
    while time.monotonic() < deadline:
        # A node can vanish between being listed and being asked about while
        # the list it sits in is rebuilt; that is "not yet", not a failure.
        try:
            last = predicate(root)
        except GLib.GError:
            last = None
        if last:
            return last
        time.sleep(POLL)
    raise Failure(f"timed out waiting for {what}")


# at-spi2 does not spell every role the same way across versions: a GtkButton
# comes back as "button" on one machine and "push button" on another, and a test
# that hard-codes either finds nothing on the other. It found nothing on CI for
# five commits, which is exactly as useful as having no test.
ROLE_ALIASES = {
    "button": ("button", "push button"),
    "push button": ("button", "push button"),
    # The other two pairs this test depends on. Widening is safe because every
    # lookup that uses them also matches on an exact name.
    "text": ("text", "entry"),
    "entry": ("text", "entry"),
    "dialog": ("dialog", "alert"),
    "alert": ("dialog", "alert"),
}


def role_matches(node_role, wanted):
    return node_role in ROLE_ALIASES.get(wanted, (wanted,))


def find_all(root, role=None, name=None, name_contains=None):
    """Matching nodes, each once.

    The tree reaches some objects by more than one path, so a raw walk reports
    one dialog as three and one button as two. `path` is the object's identity
    on the bus, which is the only thing that deduplicates correctly.
    """
    out = []
    seen = set()
    for node, _ in walk(root):
        try:
            if node.path in seen:
                continue
            seen.add(node.path)
            if role and not role_matches(node.get_role_name(), role):
                continue
            node_name = node.get_name() or ""
        except GLib.GError:
            continue
        if name is not None and node_name != name:
            continue
        if name_contains is not None and name_contains not in node_name:
            continue
        out.append(node)
    return out


def actionable(node, levels=6):
    """The nearest thing that can be clicked: this node, or an ancestor.

    A name in the tree usually belongs to a label, and a label does nothing.
    What responds is the row or button that contains it, so a search by text
    has to climb before it clicks.
    """
    at = node
    for _ in range(levels):
        if at is None:
            break
        action = at.get_action_iface()
        if action is not None and action.get_n_actions() > 0:
            return at, action
        at = at.get_parent()
    return None, None


def click(node):
    target, action = actionable(node)
    if action is None:
        raise Failure(f"nothing around {describe(node)} can be clicked")
    for i in range(action.get_n_actions()):
        if action.get_action_name(i) in ("click", "activate", "press"):
            action.do_action(i)
            return target
    action.do_action(0)
    return target


def window_origin(pid):
    """Where on the X screen the window this process mapped begins.

    GTK 4 reports every extent relative to its own window and answers zero for
    screen coordinates, so a pointer event cannot be aimed from AT-SPI alone.
    The X server knows where the window went; ask it, by the same process id
    the application was found by.
    """
    x11 = ctypes.CDLL(ctypes.util.find_library("X11"))
    x11.XOpenDisplay.restype = ctypes.c_void_p
    x11.XOpenDisplay.argtypes = [ctypes.c_char_p]
    x11.XDefaultRootWindow.restype = ctypes.c_ulong
    x11.XDefaultRootWindow.argtypes = [ctypes.c_void_p]
    x11.XInternAtom.restype = ctypes.c_ulong
    x11.XInternAtom.argtypes = [ctypes.c_void_p, ctypes.c_char_p, ctypes.c_int]
    x11.XQueryTree.argtypes = [ctypes.c_void_p, ctypes.c_ulong] + [ctypes.c_void_p] * 4
    x11.XGetWindowProperty.argtypes = (
        [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_ulong, ctypes.c_long, ctypes.c_long]
        + [ctypes.c_int, ctypes.c_ulong]
        + [ctypes.c_void_p] * 5
    )
    x11.XTranslateCoordinates.argtypes = (
        [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_ulong, ctypes.c_int, ctypes.c_int]
        + [ctypes.c_void_p] * 3
    )
    x11.XFree.argtypes = [ctypes.c_void_p]
    x11.XCloseDisplay.argtypes = [ctypes.c_void_p]

    display = x11.XOpenDisplay(None)
    if not display:
        raise Failure("cannot open the X display to aim the pointer; is DISPLAY set?")
    try:
        root = x11.XDefaultRootWindow(display)
        wm_pid = x11.XInternAtom(display, b"_NET_WM_PID", 1)

        def owner(window):
            kind, fmt = ctypes.c_ulong(), ctypes.c_int()
            count, left = ctypes.c_ulong(), ctypes.c_ulong()
            data = ctypes.POINTER(ctypes.c_ulong)()
            if x11.XGetWindowProperty(
                display, window, wm_pid, 0, 1, 0, 0,
                ctypes.byref(kind), ctypes.byref(fmt), ctypes.byref(count),
                ctypes.byref(left), ctypes.byref(data),
            ) != 0 or not data:
                return None
            try:
                return data[0] if count.value else None
            finally:
                x11.XFree(data)

        def search(window):
            if owner(window) == pid:
                return window
            root_out, parent = ctypes.c_ulong(), ctypes.c_ulong()
            children = ctypes.POINTER(ctypes.c_ulong)()
            count = ctypes.c_uint()
            if not x11.XQueryTree(
                display, window, ctypes.byref(root_out), ctypes.byref(parent),
                ctypes.byref(children), ctypes.byref(count),
            ):
                return None
            try:
                for i in range(count.value):
                    found = search(children[i])
                    if found:
                        return found
            finally:
                if children:
                    x11.XFree(children)
            return None

        window = search(root) if wm_pid else None
        if window is None:
            raise Failure(f"no X window belongs to pid {pid}")
        x, y, child = ctypes.c_int(), ctypes.c_int(), ctypes.c_ulong()
        x11.XTranslateCoordinates(
            display, window, root, 0, 0, ctypes.byref(x), ctypes.byref(y), ctypes.byref(child)
        )
        return x.value, y.value
    finally:
        x11.XCloseDisplay(display)


def press(node, pid):
    """Click a widget with the pointer, the way a person does.

    Not the same as `click`. An accessibility action activates a button and
    leaves the keyboard focus where it was; a real click gives the button the
    focus first. The window has to survive that button being destroyed under
    its own focus, and only a pointer click puts it in that position.
    """
    origin_x, origin_y = window_origin(pid)
    box = node.get_component_iface().get_extents(Atspi.CoordType.WINDOW)
    x = origin_x + box.x + box.width // 2
    y = origin_y + box.y + box.height // 2
    Atspi.generate_mouse_event(x, y, "abs")
    time.sleep(0.15)
    Atspi.generate_mouse_event(x, y, "b1c")


# A GtkLabel advertises clipboard and selection actions. They are real, and
# none of them is "press this". Treating them as a click is how a test reports
# success while nothing happened.
TEXT_ACTIONS = {
    "clipboard.copy",
    "clipboard.cut",
    "clipboard.paste",
    "selection.delete",
    "selection.select-all",
    "link.open",
    "link.copy",
    "menu.popup",
}


def press_actions(node):
    """The actions on this node that actually do something, if any."""
    action = node.get_action_iface()
    if action is None:
        return None, []
    names = [action.get_action_name(i) for i in range(action.get_n_actions())]
    useful = [n for n in names if n not in TEXT_ACTIONS]
    return action, useful


def click_named(root, name, what=None):
    """Wait for action export, then click once; GTK can export the name first."""
    def ready(root):
        for candidate in find_all(root, name=name):
            action, useful = press_actions(candidate)
            if useful:
                # Gone between the two questions: not yet, as in wait_for.
                index = next((i for i in range(action.get_n_actions())
                              if action.get_action_name(i) == useful[0]), None)
                if index is not None:
                    return candidate, action, index
        return None
    candidate, action, index = wait_for(root, ready, what or f"clickable {name!r}", time.monotonic()+TIMEOUT)
    action.do_action(index)
    return candidate


def select_in_list(root, name, what=None):
    """Select a row by name, and once more if the window is drawn anew meanwhile."""
    until = time.monotonic() + TIMEOUT
    while True:
        try:
            return select_once(root, name, what)
        except GLib.GError:
            if time.monotonic() >= until:
                raise
            time.sleep(POLL)


def select_once(root, name, what=None):
    """Select a row by name through the Selection interface.

    A `GtkListBoxRow` exposes no action at all -- what it exposes is being
    selectable, on its parent list -- so a sidebar is driven by selecting,
    not by pressing.
    """
    name={"Library":"My Library","Runtime":"Settings"}.get(name,name)
    def settled(result):
        section = "Runtime" if name == "Settings" else name
        wait_for(root, lambda r: find_all(r, name=section + " page"),
                 section + " page to replace the previous content", time.monotonic() + TIMEOUT)
        return result
    if name in ("Installed", "Updates", "Downloads"):
        select_in_list(root, "My Library")
        until = time.monotonic() + TIMEOUT
        while True:
            try:
                click_named(root, "Install queue" if name == "Downloads" else name)
                wait_for(root, lambda r: find_all(r, name=name + " page"),
                         name + " page", min(until, time.monotonic() + 2))
                return
            except Failure:
                if time.monotonic() >= until:
                    raise
    if name == "Settings":
        return settled(click_named(root, "Settings"))
    if name == "My Library" and find_all(root, name="My Library page"):
        return root
    for node, _ in walk(root):
        if node.get_role_name() != "list":
            continue
        selection = node.get_selection_iface()
        if selection is None:
            continue
        for index in range(node.get_child_count()):
            child = node.get_child_at_index(index)
            if child is not None and child.get_name() == name:
                # A selected Library row can currently display Installed or
                # Updates. Use the visible sidebar rather than an offscreen
                # tab, whose action GTK 4.14 may omit from AT-SPI.
                if name == "My Library":
                    selection.clear_selection()
                selection.select_child(index)
                if name != "My Library":
                    return settled(child)
                # It opens on Installed; the whole library is the next tab.
                until = time.monotonic() + TIMEOUT
                while not find_all(root, name="My Library page"):
                    click_named(root, "My games")
                    try:
                        wait_for(root, lambda r: find_all(r, name="My Library page"),
                                 "My Library page", min(until, time.monotonic() + 2))
                    except Failure:
                        if time.monotonic() >= until:
                            raise
                return child
    dump(root, f"looking for a selectable {name!r}")
    raise Failure(f"no selectable row called {what or name!r}")


def open_install(frame, title):
    """From a title's tile, through its details, to the Install confirmation."""
    # A redraw can replace the tile between finding and pressing it.
    until = time.monotonic() + TIMEOUT
    while not find_all(frame, role="button", name=f"Install {title}"):
        if time.monotonic() >= until:
            raise Failure(f"the details of {title} did not open")
        click_named(frame, f"{title} · Install")
        time.sleep(1.5)
    click_named(frame, f"Install {title}", "the details' Install button")


def row_button(root, title, label):
    """The button on the row for `title` that reads `label`.

    Two things make this less obvious than it sounds. A row's action button
    takes its accessible name from the row rather than from its own text, so
    there is no button called "Install" to find -- what says Install is a label
    inside it. And the row is only identified by its title, so the search has to
    start there: the moment two titles are installable, "the Install button" is
    ambiguous.
    """
    for button in find_all(root, role="button"):
        if button.get_name() == f"{title} · {label}":
            return button
        if button.get_name() != title:
            continue
        for node, _ in walk(button):
            if node.get_role_name() == "label" and (node.get_name() or "") == label:
                return button
    return None


MENU_PREFIX = "More actions for "


def row_menus(root):
    """Every row's "More actions" toggle, by the title it names.

    The menu button is two nodes with one name: an outer button with no
    actions and the toggle inside it that opens the popover. Clicking the
    outer one climbs to the row and activates that instead.
    """
    return {
        (node.get_name() or "")[len(MENU_PREFIX):]: node
        for node in find_all(root, role="toggle button", name_contains=MENU_PREFIX)
        if (node.get_name() or "").startswith(MENU_PREFIX)
    }


def open_menu_items(root):
    return {node.get_name(): node for node in find_all(root, role="button") if node.get_name() in MENU_ITEMS}


def toggle_row_menu(app, frame, title, want_open):
    """Open or close `title`'s row menu and return its items when opening.

    The popover's contents are in the accessible tree only while it is open,
    so there is no Edit button to find until this has run. The toggle is
    looked up afresh on every attempt: the list is redrawn whenever names or
    art arrive, and a node from before that is gone. Older GTK (CI's 4.14)
    can also swallow the first activation that follows a popover closing;
    a toggle that did not change is simply clicked again.
    """
    for _ in range(6):
        if bool(open_menu_items(app)) == want_open:
            return open_menu_items(app)
        menu = wait_for(frame, lambda root: row_menus(root).get(title), f"{title}'s menu", time.monotonic() + TIMEOUT)
        try:
            click(menu)
        except GLib.GError:
            continue
        try:
            return wait_for(
                app,
                lambda root: (open_menu_items(root) if want_open else not open_menu_items(root)) or None,
                "the row's menu to " + ("open" if want_open else "close"),
                time.monotonic() + 5,
            )
        except Failure:
            continue
    raise Failure(f"timed out waiting for {title}'s menu to " + ("open" if want_open else "close"))


MENU_ITEMS = {"Launch", "Game details", "Move location", "Remove from library", "Add to Steam", "Edit launch settings", "Delete",
              "Sync saves", "Stop syncing saves"}


def row_menu_offers(app, frame, title):
    """The items `title`'s row menu offers, leaving it closed."""
    items = set(toggle_row_menu(app, frame, title, True))
    toggle_row_menu(app, frame, title, False)
    return items


def row_action(app, frame, item, title=None):
    """Click `item` in the menu of `title`'s row, or of the first row that has it."""
    for name in [title] if title else list(row_menus(frame)):
        items = toggle_row_menu(app, frame, name, True)
        if item in items:
            click(items[item])
            return name
        toggle_row_menu(app, frame, name, False)
    raise Failure(f"no row offers {item!r}")


def decline_report(root, what="the offer to report the failed launch"):
    """A launch that fails asks whether to report it on GitHub; answer Not
    now, which opens nothing, and wait for the question to go."""
    def not_now(r):
        return next(iter(find_all(r, role="push button", name="Not now")), None) \
            or next(iter(find_all(r, name="Not now")), None)
    button = wait_for(root, not_now, what, time.monotonic() + TIMEOUT)
    click(button)
    wait_for(root, lambda r: not_now(r) is None or None, "the report offer to close",
             time.monotonic() + TIMEOUT)


def details_action(app, frame, button, title):
    """Click `button` on `title`'s details page, which closes it: Move
    location and Remove from library live there, not in the row menu."""
    row_action(app, frame, "Game details", title)
    click_named(app, button, f"{button!r} on the details page")


def check_game_row_layout(root, title, size, action):
    def find_button(root):
        return row_button(root, title, action)

    what = f"{title}'s {action} action"
    button = wait_for(root, find_button, what, time.monotonic() + TIMEOUT)
    check(True, f"{title} keeps its {action} action")
    bounds = lambda node: node.get_component_iface().get_extents(Atspi.CoordType.WINDOW)
    viewport = button.get_parent()
    while viewport and viewport.get_role_name() != "scroll pane":
        viewport = viewport.get_parent()
    # Offscreen label coordinates differ between GTK versions. Measure an
    # actually visible row, using the same scrollbar path as pointer tests.
    for _ in range(3):
        control, view = bounds(button), bounds(viewport)
        center = control.y + control.height / 2
        if view.y <= center < view.y + view.height:
            break
        values = [node.get_value_iface() for node in find_all(root, role="scroll bar")]
        value = next(v for v in values if v and v.get_maximum_value() > 200)
        target = value.get_current_value() + center - (view.y + view.height / 2)
        value.set_current_value(max(0, min(target, value.get_maximum_value())))
        time.sleep(0.25)
        button = wait_for(root, find_button, what, time.monotonic() + TIMEOUT)
    images=find_all(button,role="image")
    if any(bounds(image).height>=200 for image in images):
        title_label=find_all(button,role="label",name=title)[0]
        top,whole=bounds(title_label),bounds(button)
        check(whole.width>=140 and whole.height>=200,"cover tiles have a generous touch target",button)
        check(top.y>=whole.y+whole.height*.6,"the title sits below the cover artwork, or on its lower part",button)
        check(any(bounds(image).width>=120 and bounds(image).height>=200 for image in images),"the card uses large cover art",button)
    else:
        # A missing image still produces a usable, labelled tile.
        check(bounds(button).width>=44 and bounds(button).height>=44,"game action remains touch accessible",button)


def dump(root, why):
    print(f"\n--- accessibility tree ({why}) ---", file=sys.stderr)
    for node, depth in walk(root):
        print("  " * depth + describe(node), file=sys.stderr)
    print("--- end ---\n", file=sys.stderr)


def check(condition, message, root=None):
    if not condition:
        if root is not None:
            dump(root, "at failure")
        raise Failure(message)
    print(f"  ok: {message}")


# How Rust reports a panic, on any thread. The line around it has changed
# between releases -- current ones put the thread id after the name, as in
# "thread 'main' (2848203) panicked at src/main.rs:1:62:" -- so only the part
# every release writes is matched. A child's message can mention a panic too --
# the unreachable-client stub prints the real client's "panicked:" line, and
# the window may pass that on -- but only a panic hook writes "panicked at".
PANIC = re.compile(r"\bpanicked at ")
# GTK's theme parser complains about the system theme on every start and it
# says nothing about this launcher.
STDERR_NOISE = ("Theme parser error", "prefer-dark-theme", "radv is not a conformant")


class Windows:
    """Every window a run starts, each with its stderr in a file of its own.

    A worker thread that panics prints its message and leaves the window
    running, and the window still closes with status 0, so stderr is the only
    place it shows. Reading it for some windows and not others is how a panic
    in an error path passes unnoticed; a file per window is also never a pipe
    that fills up while nobody reads it.
    """

    def __init__(self, home):
        self.home = home
        self.logs = []

    def start(self, command, env, what, stdout=subprocess.DEVNULL):
        path = os.path.join(self.home, f"gui-stderr-{len(self.logs) + 1}.log")
        with open(path, "wb") as stderr:
            process = subprocess.Popen(command, env=env, stdout=stdout, stderr=stderr)
        self.logs.append((what, path))
        return process

    def problems(self, quiet=False):
        """Print what each window said on stderr, and return a failure for
        every window that panicked."""
        failures = []
        for what, path in self.logs:
            try:
                with open(path, "rb") as f:
                    text = f.read().decode(errors="replace")
            except FileNotFoundError:
                continue
            interesting = [line for line in text.splitlines()
                           if line.strip() and not any(n in line for n in STDERR_NOISE)]
            if interesting and not quiet:
                print(f"\nstderr of the {what} window:", file=sys.stderr)
                print("\n".join(interesting), file=sys.stderr)
            if any(PANIC.search(line) for line in interesting):
                failures.append(f"the {what} window panicked; see its stderr above")
        return failures


def check_panic_detection(home):
    """Make sure a panic in a window would be reported, before trusting a
    clean run to mean there was none.

    The pattern above silently matched nothing once, when Rust added the
    thread id to its panic line, and every run still said "all good". So this
    checks it against the lines each Rust release writes, against the stub's
    line that must not count, and, when a compiler is at hand, against what a
    real panicking program prints today.
    """
    scratch = os.path.join(home, "panic-check")
    os.makedirs(scratch, exist_ok=True)
    samples = {
        "current": "thread 'main' (2848203) panicked at src/main.rs:1:62:\n",
        "unnamed": "thread '<unnamed>' (2848204) panicked at src/app.rs:9:5:\n",
        "older": "thread 'main' panicked at src/main.rs:1:62:\n",
        "oldest": "thread 'main' panicked at 'boom', src/main.rs:1:62\n",
    }
    for what, line in samples.items():
        windows = Windows(scratch)
        path = os.path.join(scratch, f"{what}.log")
        with open(path, "w") as f:
            f.write(line)
        windows.logs.append((f"panic-check {what}", path))
        if not windows.problems(quiet=True):
            raise Failure(f"a {what} Rust panic line is not reported as a panic: {line!r}")
    stub = Windows(scratch)
    path = os.path.join(scratch, "stub.log")
    with open(path, "w") as f:
        f.write("thread 'main' panicked: Failed to authenticate Xbox user\n")
    stub.logs.append(("panic-check stub", path))
    if stub.problems(quiet=True):
        raise Failure("the unreachable-client stub's message is reported as a window panic")

    rustc = shutil.which("rustc")
    if rustc is None:
        print("  ok: panic lines are recognised (no rustc for a live check)")
        return
    source = os.path.join(scratch, "panics.rs")
    program = os.path.join(scratch, "panics")
    with open(source, "w") as f:
        f.write('fn main() { let _ = std::thread::spawn(|| panic!("worker")).join(); }\n')
    subprocess.run([rustc, "-o", program, source], check=True,
                   stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    live = Windows(scratch)
    live.start([program], dict(os.environ), "panic-check program").wait(timeout=30)
    if not live.problems(quiet=True):
        raise Failure("a real worker-thread panic from this rustc is not reported as a panic")
    print("  ok: a real Rust panic in a window is reported")


def cli_calls(home, command):
    """How many times the stub CLI has been asked to run `command`."""
    try:
        with open(os.path.join(home, "cli-calls")) as f:
            return sum(1 for line in f if line.split()[:1] == [command])
    except FileNotFoundError:
        return 0


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/ferestre-gui")
    parser.add_argument(
        "--keep",
        action="store_true",
        help="keep the throwaway HOME, to look at what the run wrote",
    )
    args = parser.parse_args()

    binary = os.path.abspath(args.binary)
    if not os.path.isfile(binary):
        raise Failure(f"{binary} is not there; cargo build -p ferestre-gui")

    # GApplication is single-instance by design -- opening the launcher twice
    # should raise the window you already have, not give you a second one -- so
    # a window left open would make the run under test exit at once, having
    # handed its arguments to that other process. The run takes an application
    # id of its own, as the other GUI tests do, so a Ferestre someone is using
    # neither blocks it nor gets driven by it. Only a leftover smoke run can
    # hold this name, and that one is reported rather than attached to.
    owner = subprocess.run(
        ["gdbus", "call", "--session", "--dest", "org.freedesktop.DBus",
         "--object-path", "/org/freedesktop/DBus",
         "--method", "org.freedesktop.DBus.NameHasOwner", SMOKE_APP_ID],
        capture_output=True, text=True,
    )
    if "true" in owner.stdout:
        raise Failure(
            f"an earlier smoke run still owns {SMOKE_APP_ID} on this session bus; "
            "close it first, or this run exits into it instead of starting"
        )

    # A throwaway HOME, so the test cannot read a real account's cached library
    # or write into one. It also means the run starts from the state a new user
    # has, which is the state most worth testing.
    home = tempfile.mkdtemp(prefix="ferestre-gui-smoke-")
    windows = Windows(home)
    check_panic_detection(home)
    recipes_dir = os.path.join(home, "titles")
    shutil.copytree(os.path.join(os.getcwd(), "titles"), recipes_dir)
    # A fixed fixture keeps this warning check independent of live compatibility.
    with open(os.path.join(recipes_dir, "9ZZBROKEN001.toml"), "w") as f:
        f.write('''schema = 1
[title]
product-id = "9ZZBROKEN001"
name = "Smoke Test Broken Game"
slug = "smoke-broken-game"
[launch]
executable = "Game.exe"
[status]
state = "broken"
summary = "Synthetic failure fixture"
stops-at = "Synthetic startup failure"
blocked-by = "unknown"
last-verified = 2026-10-10
''')
    env = dict(os.environ)
    env.update(
        {
            "HOME": home,
            "XDG_CACHE_HOME": os.path.join(home, "cache"),
            "XDG_STATE_HOME": os.path.join(home, "state"),
            "XDG_CONFIG_HOME": os.path.join(home, "config"),
            "GTK_A11Y": "atspi",
            "FERESTRE_APPLICATION_ID": SMOKE_APP_ID,
            # Startup now refreshes the public catalog. Keep this fixture
            # offline: a refused local proxy exercises cached fallback and
            # prevents real Microsoft data from replacing its seeded rows.
            "HTTPS_PROXY": "http://127.0.0.1:9",
            "https_proxy": "http://127.0.0.1:9",
            "HTTP_PROXY": "http://127.0.0.1:9",
            "http_proxy": "http://127.0.0.1:9",
            "ALL_PROXY": "http://127.0.0.1:9",
            "all_proxy": "http://127.0.0.1:9",
            "NO_PROXY": "",
            "no_proxy": "",
            "FERESTRE_TITLES": recipes_dir,
            # Recipes come from the checkout, but nothing else should: no Steam,
            # no runtime, no client.
            "XODUS_GAMES_DIR": os.path.join(home, "games"),
            "XODUS_STEAM_DIR": os.path.join(home, "steam"),
            "XODUS_PROTON_DIR": os.path.join(home, "runtime"),
            "FERESTRE_PACKAGE_VERSION": "0.1.3-smoke",
            "XODUS_CLI_DIR": os.path.join(home, "client"),
        }
    )

    # A runtime that declares it can satisfy everything the packaged recipes ask
    # for. Without one, every title is blocked on "install the runtime first" and
    # the test can only ever exercise that one path -- which is not the path most
    # of the window is about.
    runtime = os.path.join(home, "runtime")
    os.makedirs(os.path.join(runtime, "files", "share", "ferestre"), exist_ok=True)
    with open(os.path.join(runtime, "proton"), "w") as f:
        f.write("#!/bin/sh\nexit 0\n")
    with open(os.path.join(runtime, "version"), "w") as f:
        f.write("0 smoke-test-runtime\n")
    wanted = set()
    for name in os.listdir(recipes_dir):
        if not name.endswith(".toml") or name == "capabilities.toml":
            continue
        with open(os.path.join(recipes_dir, name), "rb") as f:
            recipe = tomllib.load(f)
        wanted |= set(recipe.get("runtime", {}).get("requires", []))
        wanted |= set(recipe.get("runtime", {}).get("wants", []))
    with open(os.path.join(runtime, "files", "share", "ferestre", "capabilities.json"), "w") as f:
        json.dump({"capabilities": sorted(wanted)}, f)

    # A title that is installed but whose build nothing can identify: a manifest,
    # so there is a version, and no package header, so there is no content id.
    # This is the state the window must not draw the same as "up to date" --
    # same row, same button, so only the words can separate them.
    unrecorded = os.path.join(home, "games", "bedrock", "game")
    os.makedirs(unrecorded, exist_ok=True)
    with open(os.path.join(unrecorded, "appxmanifest.xml"), "w") as f:
        f.write('<Package><Identity Name="Microsoft.MinecraftUWP" Version="9.9.9.9" /></Package>')

    # An owned library, cached the way a signed-in run leaves it, because the
    # three things this section checks are all invisible without one: names
    # instead of product ids, the filter that keeps the unrunnable majority out
    # of the way, and the confirmation before a download starts.
    #
    # A sizeable unsupported group exercises filtering and its explanation.
    # Explicit owned games below also give the scrolling checks enough rows;
    # unrelated compatibility recipes must not be used to populate a library.
    # The cache refuses an entry written by a different build, which is the
    # whole point of the field -- so a fixture that hardcodes a number seeds a
    # cache the window correctly ignores, and every check below times out
    # waiting for a row that will never draw. Read it from the constant instead.
    catalog_rs = os.path.join(os.getcwd(), "crates", "ferestre-core", "src", "catalog.rs")
    schema = re.search(r"const CACHE_SCHEMA: u32 = (\d+);", open(catalog_rs).read())
    if not schema:
        raise Failure(f"no CACHE_SCHEMA in {catalog_rs}; has it been renamed?")
    schema = int(schema.group(1))

    state = os.path.join(home, "state", "ferestre")
    catalog = os.path.join(home, "cache", "ferestre", "catalog")
    os.makedirs(state, exist_ok=True)
    os.makedirs(catalog, exist_ok=True)
    owned = [
        ("9ZZSMOKEGDK1", "Smoke Test Racer", "MSIXVC", 12_500_000_000),
        ("9ZZBROKEN001", "Smoke Test Broken Game", "MSIXVC", 100_000_000),
        ("9NNX1VVR3KNQ", "Forza Horizon 5", "MSIXVC", 1_000_000_000),
    ]
    owned += [
        (f"9ZZSCROL{n:04}", f"ZZ Scroll Fixture {n}", "MSIXVC", 100_000_000)
        for n in range(1, 9)
    ]
    owned += [
        (f"9ZZSMOKEUWP{n}", f"Uwp Puzzle {n}", "AppxBundle", 90_000_000) for n in range(1, 26)
    ]
    with open(os.path.join(state, "library.json"), "w") as f:
        json.dump(
            {
                "count": len(owned),
                "items": [
                    {"productId": pid, "productType": "Game", "status": "Active"}
                    for pid, _, _, _ in owned
                ],
            },
            f,
        )
    for pid, name, package_format, size in owned:
        with open(os.path.join(catalog, f"{pid}.json"), "w") as f:
            json.dump(
                {
                    "schema": schema,
                    "market": "US",
                    "language": "en-us",
                    "product": {
                        "product_id": pid,
                        "name": name,
                        "publisher": "Smoke Test Studios",
                        "download_bytes": size,
                        "content_ids": [f"contentid-{pid.lower()}"],
                        "has_packages": True,
                        "has_pc_package": True,
                        "package_format": package_format,
                    },
                },
                f,
            )

    # A Game Pass listing, cached, so the section draws from disk. Seeded rather
    # than fetched: this test must not depend on a Microsoft endpoint being up,
    # and a listing already present is one the window will not go and refetch.
    pass_titles = [
        ("9ZZSMOKEPASS", "Subscription Racer", "MSIXVC", 8_100_000_000),
        ("9ZZSMOKEPUWP", "Subscription Puzzler", "AppxBundle", 120_000_000),
        ("9ZZSMOKETIER", "Higher Tier Only", "MSIXVC", 5_000_000_000),
    ]
    # The tier map is seeded with the listing, and its presence is what stops
    # the window going to the network for one: a section that fetched on every
    # open would make this suite depend on a Microsoft endpoint being up.
    listing_schema = re.search(
        r"const LISTING_SCHEMA: u32 = (\d+);",
        open(os.path.join(os.getcwd(), "crates", "ferestre-core", "src", "gamepass.rs")).read(),
    )
    if not listing_schema:
        raise Failure("no LISTING_SCHEMA in gamepass.rs; has it been renamed?")
    with open(os.path.join(state, "gamepass.json"), "w") as f:
        json.dump(
            {
                "schema": int(listing_schema.group(1)),
                "fetched": 0,
                "market": "US",
                "product_ids": [pid for pid, _, _, _ in pass_titles],
                # Without it the file counts as an old one, to be fetched again.
                "popular": [],
                "tiers": {
                    "included": {
                        # In the tier the seeded account holds, and not.
                        "9ZZSMOKEPASS": ["StandardSubMetadata", "PCSubMetadata"],
                        "9ZZSMOKETIER": ["PCSubMetadata"],
                    }
                },
            },
            f,
        )
    for pid, name, package_format, size in pass_titles:
        with open(os.path.join(catalog, f"{pid}.json"), "w") as f:
            json.dump(
                {
                    "schema": schema,
                    "market": "US",
                    "language": "en-us",
                    "product": {
                        "product_id": pid,
                        "name": name,
                        "publisher": "Smoke Test Studios",
                        "download_bytes": size,
                        "content_ids": [f"contentid-{pid.lower()}"],
                        "has_packages": True,
                        "has_pc_package": True,
                        "package_format": package_format,
                    },
                },
                f,
            )

    # Local PNGs exercise actual Add to Steam downloads, cache reuse and grid
    # installation without reaching an external artwork service.
    art_png = open("crates/ferestre-core/tests/fixtures/steam-art.png", "rb").read()
    class ArtworkServer(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            self.send_response(200)
            self.send_header("Content-Type", "image/png")
            self.send_header("Content-Length", str(len(art_png)))
            self.end_headers()
            self.wfile.write(art_png)
        def log_message(self, *args):
            pass
    art_server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), ArtworkServer)
    threading.Thread(target=art_server.serve_forever, daemon=True).start()
    art_url = f"http://127.0.0.1:{art_server.server_port}/art.png"
    env["NO_PROXY"] = env["no_proxy"] = "127.0.0.1,localhost"
    # The seeded Game Pass listing is the US one; the market otherwise follows
    # the locale, which is not this test's to choose.
    env["FERESTRE_MARKET"] = "US"
    for filename in glob.glob(os.path.join(recipes_dir, "*.toml")):
        with open(filename, "rb") as f:
            title = tomllib.load(f).get("title", {})
        pid = title.get("product-id")
        if not pid:
            continue
        path = os.path.join(catalog, f"{pid.upper()}.json")
        entry = json.load(open(path)) if os.path.exists(path) else {
            "schema": schema, "market": "US", "language": "en-us",
            "product": {"product_id": pid, "name": title["name"]}}
        entry["product"]["image"] = art_url
        entry["product"]["artwork"] = {slot: art_url for slot in ("portrait", "landscape", "hero", "logo")}
        with open(path, "w") as f:
            json.dump(entry, f)

    # The window is run from a copy, with a stub `ferestre` beside it, because
    # that is how it picks its CLI -- a sibling first, the path second. Two
    # things follow. The window under test can never reach the real client, so
    # no check here can sign in, spend a download or touch an account. And the
    # install path becomes drivable: the stub prints the progress lines the real
    # client prints under XODUS_PROGRESS=json, which is the only way to see the
    # bar without downloading a game to watch it.
    bindir = os.path.join(home, "bin")
    os.makedirs(bindir, exist_ok=True)
    binary_copy = os.path.join(bindir, os.path.basename(binary))
    shutil.copy2(binary, binary_copy)
    stub = os.path.join(bindir, "ferestre")
    with open(stub, "w") as f:
        f.write(
            """#!/usr/bin/env python3
import json, os, select, sys, time
from pathlib import Path
home = Path(os.environ["HOME"])
# Every call, so a check can count what the window started rather than look
# for a marker only one path through this stub writes.
with (home / "cli-calls").open("a") as calls:
    calls.write(" ".join(sys.argv[1:]) + "\\n")
if sys.argv[1:2] == ["uninstall"]:
    (home / "removal-started").touch()
    while not (home / "release-removal").exists():
        time.sleep(0.05)
    (home / "removal-finished").touch()
    sys.exit(0)
if sys.argv[1:2] == ["run"]:
    # Long enough that starting and exiting are separate redraws, as they are
    # for a real title: each one rebuilds the row the person just clicked.
    (home / "run-started").touch()
    time.sleep(4)
    sys.exit(0)
if sys.argv[1:2] != ["install"]:
    sys.exit(0)
if os.environ.get("XODUS_PROGRESS") != "json":
    # The real client only emits these when asked. A window that forgets to ask
    # would then sit on an empty bar, and this is where that gets noticed.
    sys.exit("progress was not requested")
if (home / "hold-download").exists():
    (home / "download-started").touch()
    while not select.select([sys.stdin], [], [], 0.05)[0]:
        pass
    sys.stdin.buffer.read(1)
    (home / "download-stopping").touch()
    while not (home / "release-cleanup").exists():
        time.sleep(0.05)
    (home / "download-stopped").touch()
    sys.exit(130)
total = 800_000_000
# Ten seconds of it: the estimate deliberately says nothing until it has a
# couple of seconds to average over, and on a loaded machine one walk of the
# accessibility tree can take most of a second, so a four-second run left the
# check only a moment to see the rate before the download ended.
for step in range(1, 101):
    print(json.dumps({"progress": {"done": total * step // 100, "total": total}}), flush=True)
    time.sleep(0.1)
print(":: done", flush=True)
"""
        )
    os.chmod(stub, 0o755)

    # The mount-local CLI is fine for children; a saved Steam target must use
    # APPIMAGE. Spaces exercise Steam's quoted Exe/StartDir fields as well.
    image = os.path.join(home, "My Games", "Ferestre.AppImage")
    os.makedirs(os.path.dirname(image))
    with open(image, "w") as f:
        f.write("#!/usr/bin/env python3\nimport json, sys\nprint(json.dumps(sys.argv[1:]))\n")
    os.chmod(image, 0o755)
    env["APPIMAGE"] = image
    # The AppImage runtime sets both; APPIMAGE only counts for the CLI inside
    # APPDIR, so an AppImage launcher's own APPIMAGE is not mistaken for ours.
    env["APPDIR"] = home
    shortcuts = os.path.join(home, "steam", "userdata", "1", "config", "shortcuts.vdf")
    os.makedirs(os.path.dirname(shortcuts))

    gui = windows.start([binary_copy], env, "first")
    deadline = time.monotonic() + TIMEOUT
    failures = []
    try:
        Atspi.init()
        app = find_app(gui.pid, deadline)
        frame = wait_for(
            app,
            lambda root: next(iter(find_all(root, role="frame")), None),
            "the window",
            deadline,
        )

        print("sidebar")
        labels = texts(frame)
        for section in ("Home", "Game Pass", "My Library", "Settings"):
            check(section in labels, f"{section} is in the sidebar", frame)
        for removed in ("Install Queue", "Fullscreen", "Controller help"):
            check(not any(n.get_state_set().contains(Atspi.StateType.SHOWING)
                          for n in find_all(frame, role="button", name=removed)),
                  f"{removed} does not clutter the sidebar", frame)
        # The account loads in the background after the window appears; on a
        # busy runner the first read of the tree can come before it.
        signed_out = wait_for(frame, lambda root: "Not signed in" in texts(root) or None,
                              "the signed-out label", time.monotonic() + 20)
        check(bool(signed_out), "says plainly that nobody is signed in", frame)

        select_in_list(frame,"My Library")
        print("library, with no account")
        # Local installations and cached account titles remain usable when
        # sign-in is unreachable. A compatibility recipe alone adds no row.
        labels = wait_for(
            frame,
            lambda root: texts(root) if any("Minecraft" in t for t in texts(root)) else None,
            "the library to draw its rows",
            time.monotonic() + TIMEOUT,
        )
        check(
            any("Minecraft" in label for label in labels),
            "an installed game remains visible while sign-in is unavailable",
            frame,
        )
        check(
            any("Smoke Test Broken Game" in label for label in labels),
            "a broken title is listed rather than hidden",
            frame,
        )
        check(
            any("known not to run" in label for label in labels),
            "and it says what is known about it, without refusing to run it",
            frame,
        )

        check(len(find_all(frame, role="button", name="Installed")) == 1,
              "Library has one navigation row without duplicate Installed filters", frame)
        print("the owned library")
        labels = wait_for(
            frame,
            lambda root: texts(root) if any("Smoke Test Racer" in t for t in texts(root)) else None,
            "the cached library to draw",
            time.monotonic() + TIMEOUT,
        )
        # The bug this replaces: every owned row drew its twelve-character
        # product id, because nothing ever asked the catalog for the names of
        # the rows the pager had put on screen.
        check(
            not any(t.startswith("9ZZSMOKE") for t in labels),
            f"no row is showing a raw product id: {[t for t in labels if t.startswith('9ZZSMOKE')]}",
            frame,
        )
        check(
            not any("Uwp Puzzle" in t for t in labels),
            "the titles this runtime cannot open are kept out of the way",
            frame,
        )
        print("showing them anyway")
        # Three nodes carry this name -- the row, its label, and the switch
        # inside it -- and only the last of them does anything, so this goes
        # through the by-name search that skips the ones that cannot act.
        SWITCH = "Show titles you cannot install"

        def set_show_unsupported(active):
            def observed(root):
                for node in find_all(root, name=SWITCH):
                    if node.get_role_name() in ("check box", "toggle button", "switch"):
                        return (node.get_state_set().contains(Atspi.StateType.CHECKED),)
                return None

            deadline = time.monotonic() + TIMEOUT
            while time.monotonic() < deadline:
                if wait_for(frame, observed, "the show-everything switch state", deadline) == (active,):
                    return
                try:
                    click_named(frame, SWITCH, "the show-everything switch")
                    wait_for(frame, lambda root: observed(root) == (active,),
                             "the switch to change", min(deadline, time.monotonic() + 2))
                    return
                except (GLib.GError, Failure):
                    # The catalogue can replace the switch as GTK activates
                    # it. Read the new widget's state before retrying.
                    continue
            raise Failure("the show-everything switch did not change state")

        def through_settings(active):
            click_named(frame, "Settings")
            set_show_unsupported(active)
            select_in_list(frame, "My Library")

        through_settings(True)
        wait_for(
            frame,
            lambda root: any("Uwp Puzzle" in t for t in texts(root)),
            "the hidden titles to appear",
            time.monotonic() + TIMEOUT,
        )
        # A row's texts do not all come at once.
        wait_for(
            frame,
            lambda root: any("AppxBundle package, not MSIXVC" in t for t in texts(root)),
            "each to say which container it ships in",
            time.monotonic() + TIMEOUT,
        )
        check(True, "each says which container it ships in, not just that it failed")
        through_settings(False)
        wait_for(
            frame,
            lambda root: not any("Uwp Puzzle" in t for t in texts(root)),
            "the filter to come back on",
            time.monotonic() + TIMEOUT,
        )
        check(True, "and the switch turns them back off")

        print("scroll position on title actions")
        def scroll_value():
            for node in find_all(frame, role="scroll bar"):
                value = node.get_value_iface()
                if value is not None and value.get_maximum_value() > 200:
                    return value
            return None
        value = scroll_value()
        # A page holds the tiles that fit the view, so it may not scroll at
        # all; one that does must stay where it was.
        def scroll_position():
            value = scroll_value()
            return value.get_current_value() if value is not None else 0

        scrolls = value is not None
        if scrolls:
            value.set_current_value(200)
            time.sleep(0.25)
        play = row_button(frame, "Minecraft for Windows", "Play")
        check(play is not None, "the installed fixture can be selected to play", frame)
        # The title list grows with the recipe set. A fixed offset does not
        # guarantee this button is in the viewport; pointer events aimed at an
        # offscreen accessible hit another widget or empty space.
        # Check the target against its viewport before generating the pointer
        # event. This still tests a real focus-changing click, not activation.
        viewport = play.get_parent()
        while viewport is not None and viewport.get_role_name() != "scroll pane":
            viewport = viewport.get_parent()
        check(viewport is not None, "the Play button belongs to the title viewport", frame)
        # GTK4's AT-SPI ScrollTo method is unsupported. Use the same exposed
        # scrollbar Value interface as the rest of this check, aiming from the
        # target's current geometry instead of guessing a catalog-size offset.
        for _ in range(3):
            play = row_button(frame, "Minecraft for Windows", "Play")
            button_box = play.get_component_iface().get_extents(Atspi.CoordType.WINDOW)
            view_box = viewport.get_component_iface().get_extents(Atspi.CoordType.WINDOW)
            # All of it: GTK scrolls to the rest of a button clicked while
            # partly out of view, which is not the jump looked for here.
            if view_box.y <= button_box.y and button_box.y + button_box.height <= view_box.y + view_box.height:
                break
            value = scroll_value()
            target = value.get_current_value() + button_box.y - view_box.y - 12
            value.set_current_value(max(0, min(target, value.get_maximum_value())))
            time.sleep(0.25)
        position = scroll_position()
        check(not scrolls or position > 50, f"the library is scrolled before the click ({position})", frame)
        button_box = play.get_component_iface().get_extents(Atspi.CoordType.WINDOW)
        view_box = viewport.get_component_iface().get_extents(Atspi.CoordType.WINDOW)
        check(
            view_box.y <= button_box.y and button_box.y + button_box.height <= view_box.y + view_box.height,
            f"the pointer target is visible (button y={button_box.y}, viewport y={view_box.y}, height={view_box.height})",
            frame,
        )
        # With the pointer, not an action: the click focuses the button, the
        # redraw destroys it, and GTK hands the focus to the first widget left
        # in the list -- scrolling the library to the top to show it.
        #
        # A synthetic click needs an X server that accepts XTest. A nested
        # Xwayland (the way to run this without driving the real desktop's
        # pointer) ignores it, so FERESTRE_SMOKE_NO_POINTER=1 skips this one
        # step there and says so; CI's Xvfb runs it.
        if os.environ.get("FERESTRE_SMOKE_NO_POINTER") == "1":
            print("  SKIPPED: the pointer click (FERESTRE_SMOKE_NO_POINTER=1)")
        else:
            press(play, gui.pid)
            wait_for(
                frame,
                lambda root: row_button(root, "Minecraft for Windows", "Stop"),
                "the row to say the title is running",
                time.monotonic() + TIMEOUT,
            )
            time.sleep(0.5)
            after = scroll_position()
            check(abs(after - position) < 2, f"starting a title keeps the scroll position ({position} -> {after})", frame)
            wait_for(
                frame,
                lambda root: row_button(root, "Minecraft for Windows", "Play"),
                "the title to exit",
                time.monotonic() + TIMEOUT,
            )
            time.sleep(0.5)
            after = scroll_position()
            check(abs(after - position) < 2, f"and so does its exit ({position} -> {after})", frame)

        select_in_list(frame, "Runtime")
        wait_for(frame, lambda root: "Ferestre release" in texts(root), "section navigation", time.monotonic() + TIMEOUT)

        def runtime_extents(root):
            for page in find_all(root, name="Runtime page"):
                viewport = page.get_parent()
                while viewport is not None and viewport.get_role_name() != "scroll pane":
                    viewport = viewport.get_parent()
                if viewport is None:
                    continue
                page_component = page.get_component_iface()
                view_component = viewport.get_component_iface()
                if page_component is None or view_component is None:
                    continue
                page_box = page_component.get_extents(Atspi.CoordType.WINDOW)
                view_box = view_component.get_extents(Atspi.CoordType.WINDOW)
                if page_box.height > 0 and view_box.height > 0:
                    return page_box, view_box
            return None

        # Updates can replace the page during the parent or geometry query.
        # Poll the whole lookup so every retry starts with fresh objects.
        page_box, view_box = wait_for(
            frame, runtime_extents, "Settings to use the shared content viewport", time.monotonic() + TIMEOUT,
        )
        check(view_box.y <= page_box.y <= view_box.y + 32,
              "a different section starts at the top even when Settings fits without scrolling", frame)
        select_in_list(frame, "Library")
        wait_for(frame, lambda root: "Minecraft for Windows" in texts(root), "return to library", time.monotonic() + TIMEOUT)

        # The size is measured in the background, so it can arrive after the
        # page does.
        labels = wait_for(
            frame,
            lambda root: (lambda t: t if any("on disk" in x for x in t) else None)(texts(root)),
            "installed rows to show measured disk usage in Library",
            time.monotonic() + TIMEOUT,
        )
        check(True, "installed rows show measured disk usage in Library")
        check(any("Purchased" in t and "12.5 GB" in t for t in labels), "purchased games show their access source", frame)
        check(not any("not in this account's library listing" in t.lower() for t in labels), "missing direct purchase entries never claim missing access", frame)
        check(any("12.5 GB download" in t for t in labels), "catalog rows show download size in their details", frame)
        check_game_row_layout(frame, "Smoke Test Racer", "12.5 GB", "Install")
        check_game_row_layout(frame, "Minecraft for Windows", "on disk", "Play")
        print("installing asks before it downloads")
        install = row_button(frame, "Smoke Test Racer", "Install")
        check(install is not None, "an owned MSIXVC title offers an install", frame)
        click(install)
        click_named(frame, "Install Smoke Test Racer", "the details' Install button")
        labels = wait_for(
            frame,
            lambda root: texts(root) if any("Install Smoke Test Racer?" in t for t in texts(root)) else None,
            "the confirmation to open",
            time.monotonic() + TIMEOUT,
        )
        # 12.5 GB is a long way to get without being asked, and the destination
        # is a decision -- these machines have more than one disk and the
        # default is not always the roomy one.
        check(
            any("12.5 GB to download" in t for t in labels),
            f"the size is shown before the download starts: {[t for t in labels if 'GB' in t]}",
            frame,
        )
        destination = next(iter(find_all(frame, role="text", name="Install to")), None)
        check(destination is not None, "and the destination can be changed", frame)
        check(bool(find_all(frame, name="Destination drive")),
              "the install dialog offers a drive selector", frame)
        check(
            bool(Atspi.Text.get_text(destination.get_text_iface(), 0, -1).strip()),
            "prefilled with somewhere to put it",
            frame,
        )
        installs = cli_calls(home, "install")
        click_named(frame, "Cancel")
        wait_for(
            frame,
            lambda root: "Install Smoke Test Racer?" not in texts(root),
            "the confirmation to close",
            time.monotonic() + TIMEOUT,
        )
        time.sleep(1)
        check(
            cli_calls(home, "install") == installs and not any("Installing" in t for t in texts(frame)),
            "and saying no starts nothing",
            frame,
        )

        print("an install whose build cannot be identified")
        unknown = [t for t in labels if "9.9.9.9" in t]
        check(bool(unknown), "the installed version is shown", frame)
        check(
            all("cannot be checked" in t for t in unknown),
            f"and it says the build is unknown rather than implying it is current: {unknown}",
            frame,
        )
        check(
            not any("up to date" in t for t in labels),
            "nothing claims to be up to date on no evidence",
            frame,
        )
        check(
            not os.path.exists(os.path.join(home, "state", "ferestre", "installed")),
            "and nothing was recorded, because there was no package header to read",
        )

        print("runtime section")
        select_in_list(frame, "Runtime")
        check(True, "the Runtime section can be selected")
        labels = wait_for(
            frame,
            lambda root: texts(root) if "Game runtime" in texts(root) else None,
            "the runtime section to draw",
            time.monotonic() + TIMEOUT,
        )
        check(
            any("smoke-test-runtime" in t for t in labels),
            "the runtime it found is named",
            frame,
        )

        check(
            "Ferestre release" in labels and "0.1.3-smoke" in labels,
            "the launcher release uses the packaged version",
            frame,
        )
        check(
            labels.index("Ferestre release") < labels.index("Game runtime"),
            "the launcher release appears before the Proton runtime",
            frame,
        )

        check("Installed versions" not in labels and "Capabilities" not in labels,
              "Settings omits redundant versions and technical capability lists", frame)
        check("Neural rendering (experimental)" in labels,
              "Settings has the neural rendering group", frame)
        check("nvngx_dlssnr.dll download address" in labels,
              "with a field for the DLL's download address", frame)
        check("Models" in labels and "None cached" in labels,
              "and says no model is cached yet", frame)
        check(not any("Could not read settings" in t for t in labels),
              "a missing settings file is not an error", frame)
        check(bool(find_all(frame, role="button", name="Set up")),
              "the models row offers Set up", frame)

        print("installed section")
        select_in_list(frame, "Installed")
        labels = wait_for(
            frame,
            lambda root: texts(root) if any("9.9.9.9" in t for t in texts(root)) else None,
            "the installed title",
            time.monotonic() + TIMEOUT,
        )
        check(
            not any("Forza" in t for t in labels),
            "the section lists only what is on disk, not every recipe",
            frame,
        )

        print("updates section")
        select_in_list(frame, "Updates")
        labels = wait_for(
            frame,
            lambda root: texts(root) if any("up to date" in t for t in texts(root)) else None,
            "the empty-updates message",
            time.monotonic() + TIMEOUT,
        )
        # A title whose build cannot be identified is not an update, and must not
        # be listed as one: "we cannot tell" is not "there is something newer".
        check(
            not any("9.9.9.9" in t for t in labels),
            "a title of unknown build is not reported as needing an update",
            frame,
        )

        print("game pass")
        select_in_list(frame, "Game Pass")
        labels = wait_for(
            frame,
            lambda root: texts(root)
            if any("Subscription Racer" in t for t in texts(root))
            else None,
            "the Game Pass section",
            time.monotonic() + TIMEOUT,
        )
        # Counted from the rows below it: the AppxBundle is held back, so two.
        check(
            any(node.get_description() == "2 games in PC Game Pass for the US Store"
                for node in find_all(frame, name="Game Pass")),
            "the sidebar counts the games that can be installed, and where",
            frame,
        )
        # The distinction the whole section rests on: what the catalogue
        # includes is not the same as what this account may install, and saying
        # so is what stops a licence refusal from reading as a bug.
        check(
            any("Sign in to see which of these your Store account can play" in t for t in labels),
            "and says that nobody signed in means nothing is known about access",
            frame,
        )
        check(
            any("Game Pass catalogue" in t and "8.1 GB" in t for t in labels),
            f"a row carries the size before the download: {[t for t in labels if 'GB' in t]}",
            frame,
        )
        check(
            not any("Subscription Puzzler" in t for t in labels),
            "the same filter applies: an AppxBundle is held back here too",
            frame,
        )
        # The seeded account holds nothing, so nothing is known about tiers and
        # nothing may be hidden on that basis -- hiding a title because a lookup
        # has not happened is the same mistake as refusing one.
        check(
            any("Higher Tier Only" in t for t in labels),
            "with no subscription known, no title is hidden for being outside a tier",
            frame,
        )
        check(
            row_button(frame, "Subscription Racer", "Install") is not None,
            "and an included title offers an install",
            frame,
        )

        check(any("8.1 GB download" in t for t in labels), "Game Pass rows use the same size details", frame)
        check_game_row_layout(frame, "Subscription Racer", "8.1 GB", "Install")
        print("a download says how far, how fast and how long")
        select_in_list(frame, "Library")
        wait_for(
            frame,
            lambda root: row_button(root, "Smoke Test Racer", "Install"),
            "the library to come back",
            time.monotonic() + TIMEOUT,
        )
        open_install(frame, "Smoke Test Racer")
        wait_for(
            frame,
            lambda root: any("Install Smoke Test Racer?" in t for t in texts(root)),
            "the confirmation",
            time.monotonic() + TIMEOUT,
        )
        click_named(frame, "Install", "the confirm button")
        labels = wait_for(
            frame,
            lambda root: texts(root)
            if any("Installing Smoke Test Racer" in t for t in texts(root))
            else None,
            "the download bar",
            time.monotonic() + TIMEOUT,
        )
        check(True, "the bar says what is being installed")
        installing = wait_for(
            frame,
            lambda root: row_button(root, "Smoke Test Racer", "Installing.."),
            "the row to say it is installing",
            time.monotonic() + TIMEOUT,
        )
        check(
            installing is not None
            and not installing.get_state_set().contains(Atspi.StateType.SENSITIVE),
            "the active install immediately shows a disabled Installing.. button",
            frame,
        )
        other = row_button(frame, "Forza Horizon 5", "Install")
        check(other is not None and other.get_state_set().contains(Atspi.StateType.SENSITIVE),
              "other games can be added to the queue during a download", frame)
        # The three things a progress bar is for. Waited for rather than read
        # once: the rate and the estimate deliberately say nothing until there
        # is enough history to divide by.
        detail = wait_for(
            frame,
            lambda root: next(
                (t for t in texts(root) if " of 800 MB" in t and "left" in t), None
            ),
            "the byte count, the rate and the time remaining",
            time.monotonic() + TIMEOUT,
        )
        check("MB/s" in detail, f"a transfer rate: {detail!r}", frame)
        check("left" in detail, f"and a time remaining: {detail!r}", frame)
        wait_for(
            frame,
            lambda root: not any("Installing Smoke Test Racer" in t for t in texts(root)),
            "the bar to go away when the download ends",
            time.monotonic() + TIMEOUT,
        )
        check(True, "and it disappears when the download finishes")
        def install_enabled(root):
            button = row_button(root, "Smoke Test Racer", "Install")
            return button is not None and button.get_state_set().contains(Atspi.StateType.SENSITIVE)

        wait_for(frame, install_enabled, "the Install button to be enabled again after completion",
                 time.monotonic() + TIMEOUT)

        print("the editor")
        select_in_list(frame, "Library")
        wait_for(
            frame,
            lambda root: any("Minecraft" in t for t in texts(root)),
            "the library to come back",
            time.monotonic() + TIMEOUT,
        )
        # Only recipe-backed games in this fixture's library have these
        # actions. Adding an unrelated support recipe must not add a row.
        recipe_titles = {"Minecraft for Windows", "Smoke Test Broken Game", "Forza Horizon 5"}
        # The page before can name a game too, and the rows come after it.
        wait_for(
            frame,
            lambda root: recipe_titles <= set(row_menus(root)),
            "the menus of the library's rows",
            time.monotonic() + TIMEOUT,
        )
        offered = {name: row_menu_offers(app, frame, name) for name in list(row_menus(frame))}
        edit = [name for name, items in offered.items() if "Edit launch settings" in items]
        steam = [name for name, items in offered.items() if "Add to Steam" in items]
        check(
            set(edit) == recipe_titles,
            f"each managed recipe offers an edit ({edit!r})",
            frame,
        )
        check(
            set(steam) == recipe_titles,
            f"each managed recipe offers Add to Steam ({steam!r})",
            frame,
        )
        check("Launch" in offered["Minecraft for Windows"], "an installed game's menu launches it", frame)
        row_action(app, frame, "Game details", "Minecraft for Windows")
        wait_for(app, lambda root: find_all(root, role="button", name="Open Store page"),
                 "the Store page button in Game details", time.monotonic() + TIMEOUT)
        click_named(app, "Close")
        wait_for(app, lambda root: not find_all(root, role="button", name="Open Store page"),
                 "Game details to close", time.monotonic() + TIMEOUT)
        steam_title = steam[0]
        row_action(app, frame, "Add to Steam", steam_title)
        wait_for(frame, lambda root: os.path.isfile(shortcuts),
                 "the saved Steam shortcut", time.monotonic() + TIMEOUT)
        # The worker publishes the file before the window clears its busy
        # state. Wait for the completion toast before asking it to re-add.
        wait_for(frame, lambda root: any(t.startswith(f'Added "{steam_title}" in Steam.') for t in texts(root)),
                 "the first Steam shortcut operation to complete", time.monotonic() + TIMEOUT)
        with open(shortcuts, "rb") as f:
            shortcut_bytes = f.read()

        def shortcut_string(key):
            return shortcut_bytes.split(b"\x01" + key.encode() + b"\0", 1)[1].split(b"\0", 1)[0].decode()

        check(shortcut_string("Exe") == f'"{image}"', "Steam target is the persistent AppImage", frame)
        check(shortcut_string("StartDir") == f'"{os.path.dirname(image)}"', "Steam start directory is persistent", frame)
        saved_options = shortcut_string("LaunchOptions")
        check(saved_options.startswith("run "), "Steam shortcut keeps the title launch options", frame)
        stored_id = struct.unpack("<I", shortcut_bytes.split(b"\x02appid\0", 1)[1][:4])[0]
        icon_path = shortcut_string("icon")
        grid = os.path.join(os.path.dirname(shortcuts), "grid")
        check(icon_path == os.path.join(grid, f"{stored_id}_icon.png") and os.path.isfile(icon_path),
              "Steam gets a persistent game icon in its own directory", frame)
        for suffix in ("p", "", "_hero", "_logo"):
            check(open(os.path.join(grid, f"{stored_id}{suffix}.png"), "rb").read() == art_png,
                  f"Steam artwork {suffix or 'landscape'} uses the stored app id", frame)
        # Reproduce an older shortcut, including a renamed title and vanished
        # AppImage mount, then re-add. Keep the id/controller configuration.
        saved_name = shortcut_string("AppName")
        legacy = shortcut_bytes.replace(b"\x01Exe\0" + shortcut_string("Exe").encode() + b"\0",
                                        b'\x01Exe\0"/tmp/.mount_old/usr/bin/ferestre"\0')
        legacy = legacy.replace(b"\x01AppName\0" + saved_name.encode() + b"\0", b"\x01AppName\0Old title name\0")
        legacy = legacy.replace(b"\x01icon\0" + icon_path.encode() + b"\0", b"\x01icon\0\0")
        with open(shortcuts, "wb") as f:
            f.write(legacy)
        os.unlink(icon_path)
        previous_mtime = os.stat(shortcuts).st_mtime_ns
        row_action(app, frame, "Add to Steam", steam_title)
        wait_for(frame, lambda root: os.stat(shortcuts).st_mtime_ns != previous_mtime,
                 "the existing Steam shortcut to update", time.monotonic() + TIMEOUT)
        shortcut_bytes = open(shortcuts, "rb").read()
        check(shortcut_bytes.count(b"\x01AppName\0") == 1, "re-adding updates instead of duplicating the shortcut", frame)
        check(shortcut_string("AppName") == saved_name and shortcut_string("Exe") == f'"{image}"',
              "re-adding repairs the old title and mount-local executable", frame)
        check(struct.unpack("<I", shortcut_bytes.split(b"\x02appid\0", 1)[1][:4])[0] == stored_id,
              "updating preserves the Steam app id and controller configuration identity", frame)
        check(os.path.isfile(shortcut_string("icon")), "re-adding fills the missing game icon", frame)

        # Installed's header adds every installed title at once, and doing it
        # again updates them in place. A second title goes on disk for this,
        # so the bulk path really runs over more than one.
        def launch_targets():
            data = open(shortcuts, "rb").read()
            return [part.split(b"\0", 1)[0].decode() for part in data.split(b"\x01LaunchOptions\0")[1:]]

        def add_all(heading, summary):
            # A refresh's follow-up work (update check, disk usage) keeps the
            # window busy for a moment, and a busy window says so instead of
            # asking. Ask again until it asks back.
            until = time.monotonic() + TIMEOUT
            while True:
                click_named(frame, "Library actions")
                click_named(frame, "Add all games to Steam")
                try:
                    wait_for(frame, lambda root: any(t == f"Add {heading} to Steam?" for t in texts(root)),
                             "the add-all confirmation", min(until, time.monotonic() + 3))
                    break
                except Failure:
                    if time.monotonic() >= until:
                        raise
            click_named(frame, "Add All")
            # The summary is drawn once the work is done and the window is
            # free again. Allow for the catalogue lookup (15 seconds) and
            # artwork for two titles (up to 60 seconds each, sequentially).
            wait_for(frame, lambda root: any(t.startswith(summary) and "Restart Steam to see them." in t
                                             for t in texts(root)),
                     f"the summary {summary!r}", time.monotonic() + 150)

        stardew = os.path.join(home, "games", "stardew-valley")
        os.makedirs(stardew, exist_ok=True)
        with open(os.path.join(stardew, "appxmanifest.xml"), "w") as f:
            f.write('<Package><Identity Name="ConcernedApe.StardewValleyPC" Version="1.6.15.0" /></Package>')
        click_named(frame, "Refresh library, subscriptions and catalogue")
        select_in_list(frame, "Installed")
        wait_for(frame, lambda root: any(b.get_description() == "2 games" for b in find_all(root, role="button", name="Installed")),
                 "two installed games", time.monotonic() + TIMEOUT)
        wait_for(frame, lambda root: not any("Checking for game updates" in t for t in texts(root)),
                 "the automatic update check to finish", time.monotonic() + TIMEOUT)
        before = launch_targets()
        installed = {"run 9NBLGGH2JHXJ", "run 9MWR1NC6VQ6L"}
        new = len(installed - set(before))
        first = (f"Added {new} games to Steam." if new == 2
                 else f"Added 1 game and updated 1 in Steam.")
        add_all("2 games", first)
        after = launch_targets()
        check(installed <= set(after), "Add All gives every installed title a shortcut", frame)
        check(len(after) == len(set(after)), "Add All never duplicates a shortcut", frame)
        check(set(after) - set(before) == installed - set(before), "Add All adds only installed titles", frame)
        add_all("2 games", "Updated 2 games in Steam.")
        check(launch_targets() == after, "Add All again updates in place", frame)
        shutil.rmtree(stardew)
        click_named(frame, "Refresh library, subscriptions and catalogue")
        wait_for(frame, lambda root: any(b.get_description() == "1 game" for b in find_all(root, role="button", name="Installed")), "one installed game again", time.monotonic() + TIMEOUT)
        select_in_list(frame, "Library")
        wait_for(frame, lambda root: any("Minecraft" in t for t in texts(root)),
                 "the library after Add All", time.monotonic() + TIMEOUT)
        row_action(app, frame, "Edit launch settings", edit[0])
        labels = wait_for(
            frame,
            lambda root: texts(root) if any("Executable" in t for t in texts(root)) else None,
            "the editor to open",
            time.monotonic() + TIMEOUT,
        )
        check(
            any("saved to your own titles directory" in t for t in labels),
            "the editor says where an edit goes",
            frame,
        )
        # Settings are switches and menus, so nobody has to know a variable's
        # name; anything else goes in a list of its own.
        # They are spread over tabs, and only the shown tab's are readable.
        for tab, settings in (("Display", ("Native Wayland", "Gamescope")),
                              ("Compatibility", ("Strict manual task queues", "Easy Anti-Cheat Linux library")),
                              ("Upscaling", ("FSR 4 upgrade",)),
                              ("Proton", ("Runtime", "No NVIDIA API")),
                              ("Variables", ("Other variables",))):
            click_named(app, tab)
            for setting in settings:
                wait_for(app, lambda root, setting=setting: setting in texts(root),
                         f"{setting!r} on the {tab} tab", time.monotonic() + TIMEOUT)
        check(
            bool(find_all(frame, role="button", name="Add a variable")),
            "and a variable can be added",
            frame,
        )
        for field in (
            "Name",
            "Executable, inside the installed title",
            "Install directory",
            "Wine prefix directory",
        ):
            check(field in labels, f"the editor offers {field!r}", frame)
        check(
            bool(find_all(frame, role="button", name="Cancel")),
            "the editor can be dismissed",
            frame,
        )
        click_named(frame, "Cancel")
        wait_for(
            frame,
            lambda root: not find_all(root, role="dialog"),
            "the editor to close",
            time.monotonic() + TIMEOUT,
        )
        check(True, "and closing it leaves the library where it was")

        print("neural rendering dialog")
        # Minecraft is the fixture on disk; the tab reads its files.
        row_action(app, frame, "Edit launch settings", "Minecraft for Windows")
        click_named(app, "Neural rendering (experimental)")
        labels = wait_for(
            app,
            lambda root: texts(root) if any(t.startswith("Experimental: DLSSNR-AMD") for t in texts(root)) else None,
            "the neural rendering tab to open",
            time.monotonic() + TIMEOUT,
        )
        check(any(t.startswith("Experimental: DLSSNR-AMD") for t in labels),
              "the tab says it is experimental", frame)
        check(any(t.startswith("Off") for t in labels),
              "and that neural rendering is off for this game", frame)
        check("Route" in labels and "Starting network" in labels,
              "it offers a route and a starting network", frame)
        check(any(t.startswith("Automatic (") for t in labels),
              "the route starts on the detected one", frame)
        enable = next(iter(find_all(app, role="button", name="Enable")), None)
        check(enable is not None, "it has an Enable button", frame)
        check(not find_all(app, role="button", name="Disable"),
              "and no Disable while it is off", frame)
        click_named(app, "Cancel")
        wait_for(
            app,
            lambda root: not any(t.startswith("Experimental: DLSSNR-AMD") for t in texts(root)),
            "the neural rendering tab to close",
            time.monotonic() + TIMEOUT,
        )
        check(True, "Cancel closes it without enabling anything")
        check(not os.path.exists(os.path.join(home, "config", "ferestre", "neural-rendering.toml")),
              "and nothing about neural rendering was written")

        print("saving an edit")
        user_titles = os.path.join(home, "config", "ferestre", "titles")
        check(
            not glob.glob(os.path.join(user_titles, "*.toml")),
            "nothing has been written yet",
        )
        row_action(app, frame, "Edit launch settings")
        wait_for(
            frame,
            lambda root: any("Executable" in t for t in texts(root)),
            "the editor to open again",
            time.monotonic() + TIMEOUT,
        )
        # By role as well as name: the row's title string turns up on more than
        # one node, and only one of them is the field.
        executable = next(
            iter(find_all(frame, role="text", name="Executable, inside the installed title")),
            None,
        )
        check(executable is not None, "the executable field is reachable", frame)
        editable = executable.get_editable_text_iface()
        check(editable is not None, "and editable", frame)
        Atspi.EditableText.set_text_contents(editable, "SmokeTest/Changed.exe")
        click_named(app, "Display")
        click_named(frame, "Native Wayland")
        click_named(app, "Variables")
        click_named(frame, "Add a variable")
        for field, value in (("Variable name", "SMOKE_TEST_VARIABLE"), ("Variable value", "kept")):
            entry = wait_for(
                frame,
                lambda root, field=field: next(iter(find_all(root, role="text", name=field)), None),
                f"an empty {field.lower()}",
                time.monotonic() + TIMEOUT,
            )
            Atspi.EditableText.set_text_contents(entry.get_editable_text_iface(), value)
        click_named(frame, "Save")
        wait_for(
            frame,
            lambda root: not find_all(root, role="dialog"),
            "the editor to close after saving",
            time.monotonic() + TIMEOUT,
        )

        written = glob.glob(os.path.join(user_titles, "*.toml"))
        check(len(written) == 1, f"one recipe was written (found {written})")
        body = open(written[0]).read()
        check(
            'executable = "SmokeTest/Changed.exe"' in body,
            "with the change in it",
        )
        environment = tomllib.loads(body)["launch"].get("env", {})
        check(
            environment.get("FERESTRE_NATIVE_WAYLAND") == "1",
            f"the switch wrote its variable ({environment})",
        )
        check(
            environment.get("SMOKE_TEST_VARIABLE") == "kept",
            f"and the added variable was kept ({environment})",
        )
        check(
            "open an issue" in body,
            "and a note saying what to do with it",
        )
        # The packaged recipe is untouched: an edit is an override, not a fork.
        packaged = os.path.join(os.getcwd(), "titles")
        check(
            "SmokeTest" not in open(os.path.join(packaged, os.path.basename(written[0]))).read(),
            "and the packaged recipe is left alone",
        )

        print("removal status and graceful close")
        # Earlier checks deliberately used an unrecorded manifest-only title.
        # Removal operates on the install record that a real download writes.
        installed_records = os.path.join(state, "installed")
        os.makedirs(installed_records, exist_ok=True)
        with open(os.path.join(installed_records, "9NBLGGH2JHXJ.json"), "w") as f:
            json.dump({"product_id": "9NBLGGH2JHXJ", "dir": unrecorded,
                       "content_ids": ["fixture-content-id"], "package_version": "9.9.9.9"}, f)
        click_named(frame, "Refresh library, subscriptions and catalogue")
        select_in_list(frame, "Installed")
        time.sleep(0.5)
        wait_for(frame, lambda root: any("on disk" in t for t in texts(root)),
                 "measured disk usage in Installed", time.monotonic() + TIMEOUT)
        check(True, "Installed rows show disk usage too")
        check(any(any(source in t for source in ("Purchased", "Game Pass", "Access not checked")) and "on disk" in t for t in texts(frame)),
              "Installed rows show the access source beside their details", frame)
        check(not any("not in this account's library listing" in t.lower() for t in texts(frame)),
              "Installed never confuses purchase-list absence with missing access", frame)
        wait_for(frame, lambda root: not any("Checking for game updates" in t for t in texts(root)),
                 "the automatic update check to finish", time.monotonic() + TIMEOUT)
        wait_for(frame, lambda root: row_menus(root) or None,
                 "the installed game's row menu", time.monotonic() + TIMEOUT)
        details_action(app, frame, "Uninstall Minecraft for Windows", "Minecraft for Windows")
        wait_for(frame, lambda root: any("Remove Minecraft for Windows?" in t for t in texts(root)),
                 "the removal confirmation", time.monotonic() + TIMEOUT)
        click_named(frame, "Remove")
        wait_for(frame, lambda root: os.path.exists(os.path.join(home, "removal-started")),
                 "the removal to start", time.monotonic() + TIMEOUT)
        # Let the short starting toast expire: the persistent status must remain.
        time.sleep(6)
        check("Removing Minecraft for Windows" in texts(frame), "removal status remains visible", frame)
        tooltip = wait_for(
            frame, lambda root: next(iter(find_all(root, role="progress bar",
                                                  name_contains="Removing Minecraft for Windows")), None),
            "the spinner's activity tooltip", time.monotonic() + TIMEOUT,
        )
        check("Please wait" in tooltip.get_name(), "the spinner tooltip identifies the operation and game", frame)
        select_in_list(frame, "Library")
        installs = cli_calls(home, "install")
        open_install(frame, "Smoke Test Racer")
        wait_for(frame, lambda root: any("Removing Minecraft for Windows. Please wait" in t for t in texts(root)),
                 "a specific busy message", time.monotonic() + TIMEOUT)
        # Long enough for a wrongly started install to reach the stub, or its
        # confirmation to draw.
        time.sleep(1)
        check(cli_calls(home, "install") == installs, "busy click did not start another operation")
        check(not any("Install Smoke Test Racer?" in t for t in texts(frame)),
              "and did not ask to start one either", frame)
        click_named(frame, "Close")
        wait_for(frame, lambda root: bool(find_all(root, role="button", name="Finish and Close")),
                 "the close confirmation during removal", time.monotonic() + TIMEOUT)
        click_named(frame, "Keep Open")
        wait_for(frame, lambda root: not find_all(root, role="dialog"),
                 "the close dialog to dismiss", time.monotonic() + TIMEOUT)
        check(gui.poll() is None, "cancelling close keeps the app open")
        click_named(frame, "Close")
        wait_for(frame, lambda root: bool(find_all(root, role="button", name="Finish and Close")),
                 "the second close confirmation", time.monotonic() + TIMEOUT)
        time.sleep(0.3)  # Let the dialog finish its opening animation.
        click_named(frame, "Finish and Close")
        wait_for(frame, lambda root: any("Ferestre will close when it is safe" in t for t in texts(root)),
                 "the pending close status", time.monotonic() + TIMEOUT)
        check(gui.poll() is None, "closing waits for the removal")
        # Pending close is reversible while removal runs.
        click_named(frame, "Keep Window Open")
        click_named(frame, "Close")
        wait_for(frame, lambda root: bool(find_all(root, role="button", name="Finish and Close")),
                 "the close confirmation after keeping the window open", time.monotonic() + TIMEOUT)
        time.sleep(0.3)  # Let the dialog finish its opening animation.
        click_named(frame, "Finish and Close")
        open(os.path.join(home, "release-removal"), "w").close()
        check(gui.wait(timeout=TIMEOUT) == 0, "the app closes after removal finishes")
        check(os.path.exists(os.path.join(home, "removal-finished")), "removal completed before exit")
        # Simulate the mount-local CLI disappearing once the GUI exits.
        os.rename(stub, stub + ".unmounted")
        launched = subprocess.run([image, *shlex.split(saved_options)], env=env,
                                  capture_output=True, text=True, check=True)
        check(json.loads(launched.stdout) == shlex.split(saved_options),
              "saved shortcut launches after the GUI and its inner CLI are gone")
        os.rename(stub + ".unmounted", stub)


        print("download cancellation waits for cleanup")
        open(os.path.join(home, "hold-download"), "w").close()
        gui = windows.start([binary_copy], env, "download cancellation")
        app = find_app(gui.pid, time.monotonic() + TIMEOUT)
        frame = wait_for(app, lambda root: next(iter(find_all(root, role="frame")), None),
                         "the restarted window", time.monotonic() + TIMEOUT)
        select_in_list(frame, "Library")
        wait_for(frame, lambda root: row_button(root, "Smoke Test Racer", "Install"),
                 "the install action", time.monotonic() + TIMEOUT)
        open_install(frame, "Smoke Test Racer")
        wait_for(frame, lambda root: bool(find_all(root, role="button", name="Install")),
                 "install confirmation", time.monotonic() + TIMEOUT)
        click_named(frame, "Install")
        wait_for(frame, lambda root: os.path.exists(os.path.join(home, "download-started")),
                 "the held download", time.monotonic() + TIMEOUT)
        click_named(frame, "Close")
        wait_for(frame, lambda root: bool(find_all(root, role="button", name="Stop Download and Close")),
                 "download close confirmation", time.monotonic() + TIMEOUT)
        click_named(frame, "Keep Open")
        wait_for(frame, lambda root: not find_all(root, role="dialog"),
                 "the close dialog to dismiss", time.monotonic() + TIMEOUT)
        check(not os.path.exists(os.path.join(home, "download-stopping")), "dismissing close leaves the download running")
        click_named(frame, "Close")
        wait_for(frame, lambda root: bool(find_all(root, role="button", name="Stop Download and Close")),
                 "the next close confirmation", time.monotonic() + TIMEOUT)
        time.sleep(0.3)
        click_named(frame, "Stop Download and Close")
        wait_for(frame, lambda root: os.path.exists(os.path.join(home, "download-stopping")),
                 "cancellation to reach the downloader", time.monotonic() + TIMEOUT)
        check(gui.poll() is None, "the window stays alive during download cleanup")
        check(any("Stopping the download and cleaning up" in t for t in texts(frame)),
              "cleanup is explained while waiting", frame)
        open(os.path.join(home, "release-cleanup"), "w").close()
        check(gui.wait(timeout=TIMEOUT) == 0, "the app closes after download cleanup")
        check(os.path.exists(os.path.join(home, "download-stopped")), "download cleanup completed before exit")
        print("cached lists survive restarts; refreshing lists never blocks close")
        # Count requests at a refused local proxy: a fresh cached catalogue must
        # not be fetched at startup, even when account metadata is refreshed.
        class CountingProxy(http.server.BaseHTTPRequestHandler):
            requests = []
            def do_CONNECT(self):
                self.requests.append(self.path)
                self.send_error(502)
            def log_message(self, *args):
                pass
        proxy = http.server.ThreadingHTTPServer(("127.0.0.1", 0), CountingProxy)
        threading.Thread(target=proxy.serve_forever, daemon=True).start()
        proxy_url = f"http://127.0.0.1:{proxy.server_port}"
        for variable in ("HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy"):
            env[variable] = proxy_url
        client_dir = os.path.join(home, "client")
        os.makedirs(client_dir, exist_ok=True)
        fixture_account = {"gamertag": "Fixture Player", "xuid": "fixture-player"}
        for filename in (os.path.join(state, "account.json"), os.path.join(home, "client-account.json")):
            with open(filename, "w") as f:
                json.dump(fixture_account, f)
        client = os.path.join(client_dir, "xodus-cli")
        with open(client, "w") as f:
            f.write("""#!/usr/bin/env python3
import json, os, sys, time
from pathlib import Path
home = Path(os.environ['HOME'])
with (home / 'client-calls').open('a') as log:
    log.write(sys.argv[1] + '\\n')
if sys.argv[1] == 'account':
    # The real client's two failures: a token store with nothing in it, and a
    # service it could not reach (it panics, exit 101).
    if (home / 'client-signed-out').exists():
        sys.stderr.write('no usable device token; run `xodus-cli login` first\\n')
        sys.exit(1)
    if (home / 'client-unreachable').exists():
        sys.stderr.write("thread 'main' panicked: Failed to authenticate Xbox user\\n")
        sys.exit(101)
    print((home / 'client-account.json').read_text())
elif sys.argv[1] == 'library' and (home / 'client-signed-out').exists():
    sys.stderr.write('no usable device token; run `xodus-cli login` first\\n')
    sys.exit(1)
elif sys.argv[1] == 'library':
    (home / 'refresh-started').touch()
    (home / 'refresh-child-pid').write_text(str(os.getpid()))
    while (home / 'hold-refresh').exists():
        time.sleep(.05)
    print((home / 'client-library.json').read_text())
elif sys.argv[1] == 'update':
    print(json.dumps({'version': '9.9.9.9'}))
""")
        os.chmod(client, 0o755)
        # Six-hour-old lists and update checks must survive app restarts.
        for filename in ("library.json", "gamepass.json"):
            os.utime(os.path.join(state, filename), (time.time() - 21600, time.time() - 21600))
        update_cache = os.path.join(state, "updates", "9NBLGGH2JHXJ.json")
        os.makedirs(os.path.dirname(update_cache), exist_ok=True)
        with open(update_cache, "w") as f:
            json.dump({"schema": 1, "record": json.load(open(os.path.join(installed_records, "9NBLGGH2JHXJ.json"))),
                       "available": "9.9.9.9"}, f)
        os.utime(update_cache, (time.time() - 21600, time.time() - 21600))
        # Fill recipe metadata too, so a fresh startup has no legitimate misses.
        for filename in glob.glob(os.path.join(recipes_dir, "*.toml")):
            with open(filename, "rb") as f:
                title = tomllib.load(f).get("title", {})
            pid = title.get("product-id")
            if pid:
                path = os.path.join(catalog, f"{pid.upper()}.json")
                if not os.path.exists(path):
                    with open(path, "w") as f:
                        json.dump({"schema": schema, "market": "US", "language": "en-us",
                                   "product": {"product_id": pid, "name": title["name"]}}, f)
        usage_paths = glob.glob(os.path.join(home, "cache", "ferestre", "disk-usage", "*.json"))
        check(bool(usage_paths), "disk usage measurements are persisted for future app loads")
        usage_snapshots = {path: (os.stat(path).st_mtime_ns, open(path, "rb").read()) for path in usage_paths}
        cached_library = open(os.path.join(state, "library.json"), "rb").read()
        with open(os.path.join(home, "client-library.json"), "wb") as f:
            f.write(cached_library)
        gui = windows.start([binary_copy], env, "cached restart")
        app = find_app(gui.pid, time.monotonic() + TIMEOUT)
        frame = wait_for(app, lambda root: next(iter(find_all(root, role="frame")), None),
                         "cached restart window", time.monotonic() + TIMEOUT)
        wait_for(frame, lambda root: "Fixture Player" in texts(root), "cached account identity", time.monotonic() + TIMEOUT)
        time.sleep(1)
        calls = open(os.path.join(home, "client-calls")).read().splitlines()
        check("account" in calls and "library" not in calls, "six-hour-old ownership is reused across app loads")
        check("update" not in calls, "six-hour-old game-update checks are reused at startup")
        for section in ("Runtime", "Installed", "Library"):
            select_in_list(frame, section)
        time.sleep(.3)
        check("update" not in open(os.path.join(home, "client-calls")).read().splitlines(),
              "switching views does not repeat cached update checks")
        check(not any("catalog.gamepass.com" in request for request in CountingProxy.requests),
              "fresh Game Pass listing is not fetched again on startup")
        check(open(os.path.join(state, "library.json"), "rb").read() == cached_library,
              "unchanged startup preserves the cached game list")
        check(not any("displaycatalog.mp.microsoft.com" in request for request in CountingProxy.requests),
              "fresh product metadata is not fetched again on startup")
        # A failed forced refresh still attempts the network and keeps rows.
        cached_product = os.path.join(catalog, "9ZZSMOKEGDK1.json")
        previous_product = open(cached_product, "rb").read()
        click_named(frame, "Refresh library, subscriptions and catalogue")
        wait_for(frame, lambda root: any("displaycatalog.mp.microsoft.com" in request for request in CountingProxy.requests),
                 "explicit product metadata revalidation", time.monotonic() + TIMEOUT)
        check(open(cached_product, "rb").read() == previous_product,
              "failed metadata revalidation preserves the last good product")
        check(any("Smoke Test Racer" in t for t in texts(frame)),
              "cached rows remain visible during failed revalidation", frame)
        click_named(frame, "Close")
        check(gui.wait(timeout=5) == 0, "catalogue revalidation never blocks closing")
        calls = open(os.path.join(home, "client-calls")).read().splitlines()
        check("library" in calls and "update" in calls,
              "top-right Refresh bypasses both daily library and game-update caches")
        update_calls = calls.count("update")
        os.utime(update_cache, (time.time() - 172800, time.time() - 172800))
        # Expired metadata revalidates automatically while cached names draw.
        for path in glob.glob(os.path.join(catalog, "*.json")):
            os.utime(path, (time.time() - 172800, time.time() - 172800))
        CountingProxy.requests.clear()
        gui = windows.start([binary_copy], env, "stale catalogue")
        app = find_app(gui.pid, time.monotonic() + TIMEOUT)
        frame = wait_for(app, lambda root: next(iter(find_all(root, role="frame")), None),
                         "stale catalogue window", time.monotonic() + TIMEOUT)
        wait_for(frame, lambda root: any("displaycatalog.mp.microsoft.com" in request for request in CountingProxy.requests),
                 "automatic stale metadata revalidation", time.monotonic() + TIMEOUT)
        wait_for(frame, lambda root: any("Smoke Test Racer" in t for t in texts(root)),
                 "the stale product name through the revalidation redraw", time.monotonic() + TIMEOUT)
        check(True, "stale product names remain visible while revalidation fails")
        check(open(cached_product, "rb").read() == previous_product,
              "automatic failed revalidation keeps the previous snapshot")
        wait_for(frame, lambda root: open(os.path.join(home, "client-calls")).read().splitlines().count("update") > update_calls,
                 "expired game-update checks to run", time.monotonic() + TIMEOUT)
        wait_for(frame, lambda root: time.time() - os.stat(update_cache).st_mtime < 60,
                 "the daily game-update result to persist", time.monotonic() + TIMEOUT)
        check(True, "expired game updates refresh after 24 hours and persist for the next load")
        # Restore ownership after the forced refresh's synthetic client answer.
        with open(os.path.join(state, "library.json"), "wb") as f:
            f.write(cached_library)
        refresh_marker = os.path.join(home, "refresh-started")
        if os.path.exists(refresh_marker):
            os.unlink(refresh_marker)
        check(all((os.stat(path).st_mtime_ns, open(path, "rb").read()) == snapshot
                  for path, snapshot in usage_snapshots.items()),
              "restarts and catalogue refreshes reuse fresh disk usage measurements")
        # Request an actual library refresh and hold its child, then close.
        open(os.path.join(home, "hold-refresh"), "w").close()
        click(find_all(frame, role="button", name_contains="Fixture Player")[0])
        wait_for(frame, lambda root: bool(find_all(root, role="button", name="Reload library")),
                 "the account menu", time.monotonic() + TIMEOUT)
        click_named(frame, "Reload library")
        wait_for(frame, lambda root: os.path.exists(os.path.join(home, "refresh-started")),
                 "a list refresh to start", time.monotonic() + TIMEOUT)
        click_named(frame, "Close")
        check(gui.wait(timeout=5) == 0, "closing during list refresh exits immediately without Finish and Close")
        check(open(os.path.join(state, "library.json"), "rb").read() == cached_library,
              "closing an unfinished refresh retains the last complete cache")
        os.unlink(os.path.join(home, "hold-refresh"))
        # An external account change must bypass a still-fresh ownership
        # cache. Its public catalogue remains reusable across accounts.
        with open(os.path.join(home, "client-account.json"), "w") as f:
            json.dump({"gamertag": "Other Fixture Player", "xuid": "other-fixture-player"}, f)
        with open(os.path.join(home, "client-library.json"), "w") as f:
            json.dump({"items": [{"productId": "9ZZSMOKEGAME", "productType": "Game", "status": "Active"}]}, f)
        gui = windows.start([binary_copy], env, "account change")
        app = find_app(gui.pid, time.monotonic() + TIMEOUT)
        frame = wait_for(app, lambda root: next(iter(find_all(root, role="frame")), None),
                         "account change window", time.monotonic() + TIMEOUT)
        wait_for(frame, lambda root: any("Other Fixture Player" in t for t in texts(root)),
                 "changed account metadata", time.monotonic() + TIMEOUT)
        wait_for(frame, lambda root: json.load(open(os.path.join(state, "library.json"))).get("count") == 1,
                 "ownership to refresh for the new account", time.monotonic() + TIMEOUT)
        check(True, "switching accounts invalidates fresh cached ownership")
        click_named(frame, "Close")
        check(gui.wait(timeout=5) == 0, "the account-change window closes normally")
        # A client that cannot reach the service says nothing about who is
        # signed in: the saved account and its library stay.
        open(os.path.join(home, "client-unreachable"), "w").close()
        account_calls = open(os.path.join(home, "client-calls")).read().splitlines().count("account")
        gui = windows.start([binary_copy], env, "unreachable client")
        app = find_app(gui.pid, time.monotonic() + TIMEOUT)
        frame = wait_for(app, lambda root: next(iter(find_all(root, role="frame")), None),
                         "unreachable client window", time.monotonic() + TIMEOUT)
        wait_for(frame, lambda root: open(os.path.join(home, "client-calls")).read().splitlines().count("account") > account_calls,
                 "the account check against an unreachable client", time.monotonic() + TIMEOUT)
        time.sleep(1)
        check(any("Other Fixture Player" in t for t in texts(frame)),
              "an unreachable client keeps the saved account on screen", frame)
        check(os.path.exists(os.path.join(state, "account.json")) and os.path.exists(os.path.join(state, "library.json")),
              "an unreachable client keeps the saved account and library")
        click_named(frame, "Close")
        check(gui.wait(timeout=5) == 0, "the unreachable-client window closes normally")
        os.unlink(os.path.join(home, "client-unreachable"))
        # Signed out outside the window (`xodus-cli logout` in a terminal): the
        # next window drops the saved account and the library listed for it.
        open(os.path.join(home, "client-signed-out"), "w").close()
        gui = windows.start([binary_copy], env, "signed-out client")
        app = find_app(gui.pid, time.monotonic() + TIMEOUT)
        frame = wait_for(app, lambda root: next(iter(find_all(root, role="frame")), None),
                         "signed-out client window", time.monotonic() + TIMEOUT)
        wait_for(frame, lambda root: not os.path.exists(os.path.join(state, "account.json")),
                 "the saved account to be forgotten", time.monotonic() + TIMEOUT)
        wait_for(frame, lambda root: not any("Other Fixture Player" in t for t in texts(root)),
                 "the old account to leave the window", time.monotonic() + TIMEOUT)
        check(not os.path.exists(os.path.join(state, "library.json")),
              "a signed-out client also drops the saved library")
        click_named(frame, "Close")
        check(gui.wait(timeout=5) == 0, "the signed-out window closes normally")
        os.unlink(os.path.join(home, "client-signed-out"))
        proxy.shutdown()

    except Failure as e:
        if "frame" in locals():
            dump(frame, str(e))
        failures.append(str(e))
    finally:
        art_server.shutdown()
        # Release only this fixture's workers, even if an assertion failed.
        for gate in ("release-removal", "release-cleanup"):
            open(os.path.join(home, gate), "w").close()
        try:
            os.unlink(os.path.join(home, "hold-refresh"))
        except FileNotFoundError:
            pass
        gui.terminate()
        try:
            gui.wait(timeout=5)
        except subprocess.TimeoutExpired:
            gui.kill()
        failures.extend(windows.problems())
        if args.keep:
            print(f"\nkept {home}")
        else:
            shutil.rmtree(home, ignore_errors=True)

    if failures:
        print("\nFAILED:", file=sys.stderr)
        for failure in failures:
            print(f"  {failure}", file=sys.stderr)
        return 1
    print("\nall good")
    return 0


if __name__ == "__main__":
    sys.exit(main())
