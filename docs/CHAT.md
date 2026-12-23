# Chat in the in-game bar

`ferestre-chat` shows Xbox and Discord in the bar's Chat widget. It is a
process of its own with a window of its own, on GTK 3 and WebKitGTK 4.1, the
versions the Xodus client uses. The bar starts it, says where its window goes,
and goes on without it if it ends.

Nothing here has been tried with a real account or against the real sites.

## Programs

| Program | What it does |
|---|---|
| `ferestre-chat` | Links neither GTK nor WebKit. Says `unavailable` if a library is missing, starts the window, and reports a crash and cleans up after it. |
| `ferestre-chat-view` | The window. It has to be beside `ferestre-chat`. |

`ferestre-chat --forget-player ID` deletes everything the chat stored for a
Player: exit code 0 if it is gone or was never there, 3 if a chat of that Player is
open, 1 for an error. Whoever removes a Player has to call it.
`ferestre-chat --forget-player none` does the same for games that run without a
Player. Those share one folder, so whoever plays such a game on this account
gets the same signed-in chat, until this is called.

The crate is a Cargo workspace of its own. GTK 3's and GTK 4's bindings cannot
be in the same one, as both link GLib:

```sh
cargo build --release --locked --manifest-path crates/ferestre-chat/Cargo.toml
```

It needs at run time: WebKitGTK 4.1; on Wayland desktops with layer-shell the
**GTK 3** `libgtk-layer-shell.so.0` (`FERESTRE_GTK3_LAYER_SHELL_LIBRARY` names another
file), which is not the library the bar uses; `pactl`; and `gdbus` to remove a
notification after a crash.

**Calls need a WebKitGTK with WebRTC.** Ubuntu 26.04's 2.52.6 has none, and
there the chat has messages only. Arch's has it, and also needs the GStreamer
plugins base, good and bad and libnice. The chat finds out when it starts.

## The lines between the bar and the chat

One JSON object per line, version 1. Unknown fields are ignored.

| To the chat (`cmd`) | |
|---|---|
| `hello` `version` `player` `display` `output` | First. `player` is the client's profile ID or null, `display` is `layer` or `x11`. `output` is `{"name","x","y"}` in logical pixels; a name alone works too, but GTK 3 does not know names on Wayland. |
| `place` `x` `y` `width` `height` | Logical pixels on that output. May have a new `output`. |
| `show`, `hide` | Hiding does not end a call. It answers an open microphone question with no. |
| `focus` | Takes the keyboard. `"on": false` leaves it to the bar. |
| `nav` `key` | Up and down scroll. A clicks, B goes back, X mutes, Y asks for the bar's keyboard, LB and RB change the site. In a question left and right choose. |
| `pointer` `dx` `dy`, `click` | The controller's pointer. |
| `text` `text` | `\n` is Enter and U+0008 Backspace. |
| `mute` `on`, `hangup`, `lock` | |
| `game-gone` | The last game closed. A call goes on in a small window. |
| `quit` | Also when standard input closes. |

| From the chat (`event`) | |
|---|---|
| `ready` `version` `voice` `voice_reason` | `voice` is false where calls cannot work. |
| `unavailable` `reason` | A sentence for the player. The process ends. |
| `focused` | The player is in the chat. The bar lets go of the keyboard and is not "switched away from". |
| `blurred` | Something other than the bar took the keyboard, or it did not come within 5 seconds. Said once, and the chat does not take it back. The bar has to count this as "switched away from", unless it takes the keyboard itself. |
| `close-request` | Escape or B: the player wants back to the bar. |
| `call` `site` `state` `muted` | `state` is `none` or `active`. `ringing` is never sent: only the page knows. A new call can start with `muted` true. |
| `want-keyboard` `on` | |
| `error` `code` | `bad-command`, `refused-address`, `page-crashed`, `crashed`, `storage`. |

A call means that a page has the microphone. A page that only listens does not
count as one.

### What the desktop needs from the bar

- **KWin** puts the window with the keyboard on top of its layer. The bar's
  window has to be on the `top` layer there, and the chat's is on `overlay`.
  With both on `overlay` the bar covers the chat. The chat's window stays for
  150 ms after it lets go of the keyboard, or KWin may give that to the game.
  Sway needs the bar on
  `overlay`, because `top` is under a fullscreen game.
- **`blurred`**: on Wayland the bar cannot see a Wayland window that took the
  keyboard from the chat, and stays open if it ignores this.
- **X11 and GNOME**: the bar must not raise its window while the chat shows, and
  lets go of its pointer grab over the chat and of the keyboard on `focused`.

## Rules

- Every Player and site has storage of its own, in
  `$XDG_STATE_HOME/ferestre/chat/<player>/<site>`, readable only by the user.
  One chat per Player at a time.
- Only exact HTTPS addresses open, also after a redirect, in frames and in
  windows the site opens. Other web links go to the browser, one per click.
  Everything else (`data:`, `blob:`, `file:`, other schemes and ports) is
  refused.
- Camera, screen, location, notifications, downloads, uploads, printing and a
  page's own fullscreen are refused.
- The microphone is asked for per Player and address, and only for the site's
  own page. A yes is remembered; a no is not. A frame of another address
  never gets it.
- Pages have no way to talk to Ferestre: no message handler is registered, and
  no script result is read. One script runs in frames of other addresses, and
  takes the microphone and screen functions away.
- The user agent is WebKitGTK's own.

### Calls

Muting is done in the sound server (`pactl`), on every recording stream of the
chat's processes, and read back. WebKit's own mute is the second choice: it
closes the stream, and after it speech came seconds late in the tests. What was
said just before the mute can still arrive for a second.

A mute ends with Unmute, with hanging up, or with the page's process. It does
not end when the page lets go of the microphone, goes elsewhere in the site or
asks again: then the next call starts muted.

WebKit does not always tell that a page let go of the microphone, as with the
site's own Disconnect button. So the chat also asks the sound server for its
recording streams, every two seconds during a call. After three seconds
without one the call is over. While WebKit's own mute is in use this cannot be
seen, and the call shows as muted until Unmute or Hang up.

Hanging up takes the microphone away, kills the page's process and opens the
site again. Only then does the mute end, so the microphone never opens on the
way. The sound server remembers the mute for the next stream of that name. The
chat's next call lifts it, but another program that uses WebKitGTK and records
before that starts muted. A notification with Mute and Hang up stays during a call; without a
notification service, or one without buttons, a small ordinary window takes its
place, as it does once the last game has closed. Locking the screen or going to
sleep mutes. Quit, a crash, a display that goes away or the bar's end ends the
call. After a crash `ferestre-chat` kills the pages' processes, which could be
too busy to notice.

## Addresses

**None of these is verified.** They come from public documentation, and signing
in may need others. An address that is missing shows as `refused-address`.

| Site | Address | Use | Source |
|---|---|---|---|
| Xbox | `www.xbox.com` | start (`/play`), microphone | Xbox network guide (`*.xbox.com`) |
| Xbox | `login.live.com` | sign-in | Microsoft Learn, Windows endpoints |
| Xbox | `login.microsoftonline.com`, `account.live.com`, `signup.live.com`, `account.xbox.com`, `sisu.xboxlive.com` | sign-in, new account, consent | assumed from the sign-in's usual path |
| Discord | `discord.com` | start (`/app`), sign-in, microphone | public domain lists |
| Discord | `hcaptcha.com`, `newassets.hcaptcha.com` | captcha, in frames only | a published copy of the site's content policy (2022) |

Pages fetch pictures, data and sound from other servers under their own rules;
the chat does not limit that. A firewall would have to let through
`*.xboxlive.com` for Xbox, and `discordapp.com`, `cdn.discordapp.com`,
`media.discordapp.net`, `discordapp.net`, `*.discord.gg` and `*.discord.media`
for Discord. No official list for party chat in a browser was found, and it is
not known whether `/play` offers it in WebKitGTK.

## Not done

- WebKit's own process sandbox is off. It has not been tried in the packages.
- Changing the Player during a call: the bar has to ask, then `quit` this chat
  and start another.
- A desktop in "do not disturb" may hide the notification. The bar still shows
  the call.

Tests: `tests/run-chat-tests.sh`, see [TESTING.md](TESTING.md).
