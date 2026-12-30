# Discord in the in-game bar

`ferestre-chat` shows Discord in the bar's Discord widget. The bar's **Chat** is
something else: the Xbox chats, which the bar draws itself
([IN-GAME-BAR.md](IN-GAME-BAR.md#friends-and-xbox-chats)). Here "the chat" is
`ferestre-chat`, and the bar starts it only once Discord is opened. It is a
process of its own with a window of its own, on GTK 3 and WebKitGTK 4.1, the
versions the Xodus client uses. The bar starts it, says where its window goes,
and goes on without it if it ends.

Nothing here has been tried with a real account or against the real site.

It can hold more than one site, and keeps them apart. Xbox was the other one until
its page moved to the player's own browser
([IN-GAME-BAR.md](IN-GAME-BAR.md#xboxs-page)): party chat needs what WebKitGTK
does not have. The tests build it with a made-up second site
(`--features second-site`), which is never in a package. What the chat had stored
for Xbox is deleted by `bar/xbox_page.rs` in `ferestre-core`.

## Programs

| Program | What it does |
|---|---|
| `ferestre-chat` | Links neither GTK nor WebKit. Says `unavailable` if a library is missing, starts the window, and reports a crash and cleans up after it. Told to end (SIGTERM), it ends a window that hangs by force after 1.5 seconds. |
| `ferestre-chat-view` | The window. It has to be beside `ferestre-chat`. |

`ferestre-chat --forget-player ID` deletes everything the chat stored for a
Player: exit code 0 if it is gone or was never there, 3 if a chat of that Player is
open, 1 for an error. Ferestre's window calls it when an account signs out, before
the client does, and first has the bar end that Player's chat (`bar/chat.rs` in
`ferestre-core`). A sign-out with the client alone, in a terminal, does not.
`ferestre-chat --forget-player none` does the same for games that run without a
Player. Those share one folder, so whoever plays such a game on this account
gets the same signed-in chat, until this is called. The window does that only
where the client names no account. If there are chats of Players then, it says
that this account's sign-ins may be among them.

The crate is a Cargo workspace of its own. GTK 3's and GTK 4's bindings cannot
be in the same one, as both link GLib:

```sh
cargo build --release --locked --manifest-path crates/ferestre-chat/Cargo.toml
```

It needs at run time: WebKitGTK 4.1; on Wayland desktops with layer-shell the
**GTK 3** `libgtk-layer-shell.so.0` (`FERESTRE_GTK3_LAYER_SHELL_LIBRARY` names another
file, and `ferestre` names the package's copy there on a system without the
library), which is not the library the bar uses; `bwrap` (Bubblewrap) and
`xdg-dbus-proxy` for WebKit's sandbox; `pactl`; a PulseAudio socket for calls,
which PipeWire has with `pipewire-pulse`; and `gdbus` to remove a notification
after a crash.

**No sandbox, no chat.** Every page's process runs in WebKit's sandbox: it sees
no home folder and no storage but, in WebKit 2.54, the site's own folder for the
keys of protected films, and has process numbers of its own. The chat tries that with an
empty page before `ready`. If the sandbox does not start, or WebKit went on
without one, it says `unavailable` with the reason. There is no way around it.
WebKit leaves its network process, which has the storage, outside.

**Calls need a WebKitGTK with WebRTC.** Ubuntu 26.04's 2.52.6 has none, and
there the chat has messages only. Arch's has it, and also needs the GStreamer
plugins base, good and bad and libnice. The chat finds out when it starts.

What the player gets when something is missing:

| Missing | |
|---|---|
| WebRTC in WebKitGTK | The site opens, for messages only. Where the player picks it, it says "Messages only: this system's WebKitGTK is built without calls (WebRTC)." There are no calls, as a page has no `RTCPeerConnection` there. It can still ask for the microphone, for a voice message say: then Mute, the lock and Hang up hold as in a call. |
| Bubblewrap (`bwrap`) | No chat at all, messages neither. `unavailable`: "Bubblewrap is not installed. Discord needs it, to stay in a sandbox." The rest of the bar goes on. |
| The right to use it, as in most containers and where AppArmor or the kernel forbids user namespaces | The same, with "This system does not let Bubblewrap make a sandbox. Discord does not open without one." |
| WebKitGTK 4.1, or `ferestre-chat-view` | No chat. `unavailable` names it. |
| The GTK 3 `gtk-layer-shell`, on a desktop where the bar uses that | No chat. `unavailable` names it. |
| Sway 1.10 or newer, on Sway | No chat. The bar does not start it, and says so: see [below](#what-the-desktop-needs-from-the-bar). |
| The site, or the network | The page says why it did not open, with a button to try again. |

## The lines between the bar and the chat

One JSON object per line, version 1. Unknown fields are ignored.

| To the chat (`cmd`) | |
|---|---|
| `hello` `version` `player` `display` `output` | First. `player` is the client's profile ID or null, `display` is `layer` or `x11`. `output` is `{"name","x","y"}` in logical pixels; a name alone works too, but GTK 3 does not know names on Wayland. |
| `place` `x` `y` `width` `height` | Logical pixels on that output. May have a new `output`. |
| `show`, `hide` | Hiding does not end a call. It answers an open microphone question with no. `show` counts as `lock` with `"on": false`, as the bar does not open over a lock that it knows of. |
| `focus` | Takes the keyboard. `"on": false` leaves it to the bar. |
| `nav` `key` | Up and down scroll. A clicks, B goes back, X mutes, Y asks for the bar's keyboard, LB and RB change the site. In a question left and right choose. |
| `pointer` `dx` `dy`, `click` | The controller's pointer. |
| `text` `text` | `\n` is Enter and U+0008 Backspace. |
| `mute` `on`, `hangup` | `"on": false` gets the `error` `locked` while the screen is locked, and the microphone stays muted. |
| `lock` | The screen is being locked. `"on": false`: it is free again. The bar should say both, as not every desktop does. |
| `game-gone` | The last game closed. A call goes on in a small window. |
| `game-back` | Another game is in front, of any Player. The small window goes and the notification comes back. So does it with `show`. |
| `repeat` | Answered with a `call` that says what goes on now, for a bar that has started again. |
| `quit` | Also when standard input closes. |

| From the chat (`event`) | |
|---|---|
| `ready` `version` `voice` `voice_reason` | `voice` is false where calls cannot work. |
| `unavailable` `reason` | A sentence for the player. The process ends. |
| `focused` | The player is in the chat. The bar lets go of the keyboard and is not "switched away from". |
| `blurred` | The chat's window had the keyboard, or had asked for it, and does not any more: something else took it, it did not come within 5 seconds, or the window was hidden, by `hide`, `lock`, `game-gone` or a lock that only the chat heard of. Said once each time, and the chat does not take it back. Not said after `focus` with `"on": false`, nor when the page opens a list. Such a list has the keyboard for as long as it is open, and closes with the chat's window. The bar has to count `blurred` as "switched away from", unless it takes the keyboard itself. |
| `close-request` | Escape or B: the player wants back to the bar. Not for one that closed a list of the page. |
| `call` `site` `state` `muted` | `state` is `none` or `active`. `ringing` is never sent: only the page knows. A new call can start with `muted` true. With two sites in a call it names the one that is heard, and `mute` and `hangup` are for both. |
| `want-keyboard` `on` | |
| `error` `code` | `bad-command`, `refused-address`, `page-crashed`, `crashed`, `storage`, `locked`. |

A call means that a page has the microphone. A page that only listens does not
count as one.

### What the desktop needs from the bar

- **KWin** puts the window with the keyboard on top of its layer. The bar's
  window has to be on the `top` layer there, and the chat's is on `overlay`.
  With both on `overlay` the bar covers the chat. KWin gives the keyboard of a
  window that goes away to the game. So after `focus` with `"on": false` the
  chat's window stays until the bar has the keyboard, for a second at most, and
  after a `hide` alone for 150 ms.
- **Sway** needs the bar on `overlay`, because `top` is under a fullscreen game.
  Before 1.10 it draws the newest surface of a layer under the others, and gives
  those the clicks. The chat would be there but out of sight, so the bar does not
  start it.
- **Every desktop** needs a moment to give the bar the keyboard back, and a busy
  one more than that. The bar should wait for a second before it takes itself for
  "switched away from".
- **`blurred`**: over a game with an X11 window the bar cannot see a Wayland
  window that took the keyboard from the chat, and stays open if it ignores this.
- **X11 and GNOME**: the bar must not raise its window while the chat shows, and
  lets go of its pointer grab over the chat and of the keyboard on `focused`.
- **A game that minimizes itself without the focus** (exclusive Direct3D 9): the
  chat needs the focus and the game would be gone, so the bar does not show it
  there. Its widget says why, and keeps Mute and Hang up during a call.
- On Wayland the bar starts itself again for such a game, as an X11 window. A
  chat in a call goes on: the bar keeps its process and both pipes, and says
  `repeat`. `display` cannot change, so this chat stays out of sight until the
  call is over, and then a new one is started.
- **GNOME** does not notice if a window takes the keyboard while it shows for the
  first time, and then gives the keys to nobody. The chat finds that out and
  takes it again. So the first half second of typing can be lost if `focus` comes
  right after the first `show`. It also does not always tell a window it does not
  manage that its frame is on screen. GTK would wait for that and not paint the
  window again, so the chat and the bar turn this waiting off.

## Rules

- Every Player and site has storage of its own, in
  `$XDG_STATE_HOME/ferestre/chat/<player>/<site>`, readable only by the user.
  One chat per Player at a time.
- Only exact HTTPS addresses open, also after a redirect, in frames and in
  windows the site opens. Other web links go to the browser, one per click. A
  browser that starts for one gets a scope of its own from the login's systemd,
  as the bar's service ends with the last game. Everything else (`data:`,
  `blob:`, `file:`, other schemes and ports) is refused.
- Camera, screen, location, notifications, downloads, uploads, printing and a
  page's own fullscreen are refused.
- The microphone is asked for per Player and address, and only for the site's
  own page. A yes is remembered; a no is not. After Hang up the site has to ask
  once more, as it may go back into the call by itself. A frame of another
  address never gets it.
- Pages have no way to talk to Ferestre: no message handler is registered, and
  no script result is read. One script runs in frames of other addresses, and
  takes the microphone and screen functions away.
- The user agent is WebKitGTK's own.

### Calls

The microphone's sound reaches a page only while the player is shown that page's
call, has not muted it, and the screen is not locked. In every other case the
page gets silence, from a recording's first sample on. It also needs a sign of
life from the window every 1.5 seconds: Mute, the lock and Hang up are handled
there, and would do nothing while it hangs.

That is done by the chat itself (`gate.rs`). The sandbox leaves a page's process
one way to the sound server: a socket of the chat that is for this site only. It
hands everything on and replaces recorded sound by silence, unless the gate is
open for this site. It does not depend on the page, on WebKit or on what the
sound server answers or remembers. Without that socket no page gets the
microphone, and `voice` is false.

**One site is heard at a time.** If both are in a call, that is the one that
began first, and the bar shows its call. The other gets silence, and the chat's
window says so. When the first call ends, the other one is shown, muted: the
player did not say that it should be heard.

The recording streams are also muted in the sound server (`pactl`), so that the
desktop's own mixer shows the same. The chat knows its streams by a mark in
their client's properties, as a process in a sandbox does not know its real
number. What was said just before the mute can still arrive for a second.

A page that was once given the microphone may take it again without asking. So
Mute, the lock and Hang up are for every tab that was given it, and one that
records without a call on screen gets one.

A mute ends with Unmute, with hanging up, or with the processes of all pages
that were given the microphone. The last two take effect once the sound server
has said what those pages left behind; a call that starts before that is muted.
A mute does not end when the page lets go of the microphone, goes elsewhere in
the site or asks again: then the next call starts muted.

**Locking the screen or going to sleep mutes, and nobody unmutes behind the
lock:** not the bar, not a controller, and not the notification, which then has
only Hang up. A call that starts there is muted. When the lock is over the
microphone stays muted until somebody presses Unmute.

Many lockers that a key or a timer starts tell nobody, neither logind nor the
desktop. So during a call the bar looks twice a second for one on an X11 session,
where it can see that another program has the keyboard and covers the screen. A
Wayland program cannot see that. So the chat also looks for the processes of the
usual lockers, which run only while the screen is locked: `lockers.rs` has the
list. It looks twice a second while a page has the microphone, or for as long as
the locker it found is there, and once before any page gets the microphone and
before an Unmute.
A locker that is not in it, or that is a part of the desktop's panel, has to be
started through logind (`loginctl lock-session`). Otherwise the call goes on
behind it.

The lock is over

- when the desktop says so: `LockedHint` or `Unlock` for this session, from
  logind itself, or the `ActiveChanged` of the desktop's screen saver,
- when the process of the locker is gone that the chat has found,
- when the bar says so (`show`, or `lock` with `"on": false`), unless one of the
  two above began the lock and has not ended it, or
- when somebody clicks in the chat's own window or the small one with a real
  mouse, which nobody can behind a lock. The controller's pointer does not count.
  It is the way out if a desktop never says when its lock ends. A locker whose
  process is there goes on counting: it may only have been starting.

Waking up is not the end of a lock. An `Unmute` on the notification does not
count as a press, as the chat cannot see where that was.

WebKit does not always tell that a page let go of the microphone, as with the
site's own Disconnect button. So the chat also asks the sound server for its
recording streams, every two seconds during a call. After three seconds without
one the call is over. An answer that cannot be read, or that leaves open whose a
stream is, does not count as none: the call stays on screen.

Hanging up shuts the gate, takes the microphone away, kills the page's process
and opens the site again. The sound server remembers a mute for the next stream
of that name. The chat's next call lifts it, but another program that uses
WebKitGTK and records before that can start muted.

A notification with Mute and Hang up stays during a call. Most desktops hold it
back during a fullscreen game, so the bar also puts a small microphone at the top
of the screen while the player can be heard and the bar is closed. Once the last
game has closed, a small ordinary window with the two buttons takes the
notification's place. It never comes over a game, not even without a notification
service, as some desktops would give it the game's focus.

Quit, a crash, a display that goes away or the bar's end ends the call. After a
crash `ferestre-chat` kills the pages' processes, which could be too busy to
notice. If only a page's process ends, the window says that the site stopped and
that the call is over. If the chat has not ended 3 seconds after `quit`, the bar
sends it SIGTERM, and after 3 more SIGKILL.

## Addresses

**None of these is verified.** They come from public documentation, and signing
in may need others. An address that is missing shows as `refused-address`.

| Site | Address | Use | Source |
|---|---|---|---|
| Discord | `discord.com` | start (`/app`), sign-in, microphone | public domain lists |
| Discord | `hcaptcha.com`, `newassets.hcaptcha.com` | captcha, in frames only | a published copy of the site's content policy (2022) |

Pages fetch pictures, data and sound from other servers under their own rules;
the chat does not limit that. A firewall would have to let through
`discordapp.com`, `cdn.discordapp.com`, `media.discordapp.net`,
`discordapp.net`, `*.discord.gg` and `*.discord.media`.

## Not done

- The sandbox has not been tried with a sound card: the chat turns off
  GStreamer's direct use of ALSA, as WebKit's sandbox leaves `/dev/snd` open.
- A sound server that is only named in PulseAudio's configuration files or is
  on another machine is not found, and there are no calls then.
- The chat works only with the keyboard's focus. So it cannot open over games that
  minimize themselves without it.

Tests: `tests/run-chat-tests.sh`, see [TESTING.md](TESTING.md).
