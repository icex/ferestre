# The in-game bar

A panel that opens over a running game, from the controller or the keyboard:
the game's volume, its frame rate, your achievements, your friends and chats on
Xbox, and Discord.
It is experimental, and it is on. To do without it, turn it off in **Settings,
In-game bar (experimental)**. The setting counts for games started after that:
a game that is running keeps the bar until it ends, but Discord in it ends at
once, and a call with it.

## Opening it

| With | |
|---|---|
| Controller | the Xbox or PS button, on any connected controller |
| Keyboard | on X11 Super+Shift+G, on Wayland the keys you set up in Settings |
| A command | `ferestre bar toggle` |

While a game with the bar runs, the Xbox button opens the bar and nothing else.
At any other time it brings Ferestre's window to the front.

**Another button.** Steam may take the Xbox button for itself, and some
controllers have none. Choose **View + Menu**, pressed together, or **Both
sticks**, pressed in. The Xbox button then brings Ferestre forward, also during
a game. Pressed together they do nothing else in Ferestre's own window.

**The keyboard shortcut** on Wayland is your desktop's to give. Press
**Set up…** in Settings: the desktop decides the keys and may ask you.
**Change…** opens the place where you can change them. On X11 you type the keys
in Settings, and a change counts at once, also during a game. Each Wayland
desktop you use has to be set up once.

- KDE and GNOME give shortcuts only to programs in their application menu. Run
  the AppImage once with `--install` to add Ferestre; Settings says so too.
- If you say no, you are not asked again until you press **Set up…** in
  Settings. KDE itself asks only once: after that the button opens its shortcut
  settings, where you type the keys.

**No shortcut service?** Some desktops, Sway among them, do not have one for
programs. Settings says so. Bind the command it shows to a key yourself. In
Sway's configuration, for example:

```
bindsym Mod4+Shift+g exec /home/me/Ferestre.AppImage bar toggle
```

## Using it

The buttons at the top open and close the widgets, and lead to the menu and the
bar's own settings. The line at the bottom names the keys for what you are doing.

| | Controller | Keyboard | Mouse |
|---|---|---|---|
| Go around, choose | D-pad or left stick, A | arrows, Enter | click |
| Next widget | LB, RB | Ctrl+Tab | |
| Scroll a list | LT, RT | Page Up, Page Down | wheel |
| Pin a widget | X | the pin in its title | the pin in its title |
| Move a widget | Menu, then the D-pad, then A | Ctrl+M, then the arrows, then Enter | drag its title |
| Close a widget | Y | the cross in its title | the cross in its title |
| Menu | View | the button at the top | the button at the top |
| Back, close the bar | B | Esc | click beside it |

- The names are those of an Xbox controller. The bar shows those of yours.
- **A pinned widget** stays on screen after the bar closes. Clicks go through it
  to the game, and it hides while another window is in front. In the next game it
  is back once you have opened the bar there. Games and Discord cannot be pinned.
- **The bar remembers** what is pinned and, for each screen size, what is open
  and where. **Put widgets back in place** in the menu undoes the moving. On a
  small screen there is one widget at a time, and it does not move.
- The game goes on while the bar is open, unless it pauses by itself when it
  loses the keyboard.

## What is in it

- **Session**: the game, the Player, the time played, and Stop, which asks the
  game to close and never ends it by force. With [Suspend games](SUSPEND-GAMES.md)
  turned on there is also Suspend. The bar closes, and is back when the game goes
  on. After either, Ferestre's window [comes to the
  front](DESKTOP-INTEGRATION.md#after-a-game) if it is open.
- **Games**: what you played last, as in the sidebar of Ferestre's window. A game
  that runs comes to the front. For any other one the bar first asks whether to
  close this game: save first, as what is not saved may be lost. If you say yes,
  it asks the game to close, as Stop does, and gives it half a minute. Then
  Ferestre's window opens and plays the other one, and asks there if it has a
  question, such as about an update. If the game stays open, nothing is started,
  and the widget says so, or a notification if you closed the bar meanwhile. A
  game that Ferestre is downloading an update for, or that your account cannot
  play, cannot be chosen. With [Suspend games](SUSPEND-GAMES.md) turned on there is
  no question: the bar closes, this game is suspended at once, and the other one
  starts, or comes to the front if it runs. If this game cannot be suspended the
  bar asks as above, and says why. A suspended game on the list goes on where it
  was.
- **Audio**: the volume of the game alone.
- **Performance**: the frame rate. Pin it for a counter while you play.
- **Achievements** (Xbox games): the game's list. While you play, a notice says
  what you just unlocked.
- **Friends**: the friends, requests and chats of the Player that the game was
  started with. A game you added yourself has none: there it is the Player that is
  chosen in Ferestre. See [below](#friends-and-xbox-chats).
- **Chat**: the Xbox chats of the same Player. They are a page of the Friends
  widget, so **Friends** and **Chat** open the same one, and the light under them
  says which it shows. Pressing the one with the light closes it.
- **Discord**: its web page, see [below](#discord-and-calls). It starts only when
  you open it.

The achievements, the friends and their pictures are fetched when an Xbox game
starts, and are read again while you look at them. For the notices your unlocks
are also checked until the game ends. If a list cannot be read, offline for
example, the widget shows the last one and how old it is, or says why there is
none. Both need an Xodus client that knows them. With an older one the bar
leaves them out, and Chat with them, and its Settings says so; after an update
of the client they are there from the next game on.

Friends' pictures and achievement icons come from Xbox's picture servers,
without your account, and are kept in `~/.cache/ferestre/bar-pictures`, 128 MB
at most. The last lists are in `~/.cache/ferestre/bar-lists`, in a folder for
each Player that only you can read. Names and picture addresses of
people in your chats and parties who are not friends are there as well: they show
at once, and are looked up again meanwhile. Whoever was not looked up for 30 days
is no longer shown. Messages are not kept. Signing out of an account in Ferestre
deletes its lists and all of the pictures. If you signed out with the client in
a terminal, they go when Ferestre's window next looks at your accounts. During a
sign-out the bar asks nothing for that account. If the sign-out fails, its lists
are back a moment later. Discord is there again in the next game you start.

While the screen is locked nothing of the bar is shown, and it does not open.

## Friends and Xbox chats

The list has who is online and what they play, then the others. Above them are
party invites, your own party and the friend requests that wait. **Chats** is
beside it, and **Chat** in the bar leads straight there.

| | Controller | Keyboard and mouse |
|---|---|---|
| Open the chat with somebody | A | Enter, click |
| What else can be done with them | Menu | Shift+F10, right click |
| Search | Y | Ctrl+F |
| One page back | B | Esc |

- In this widget Menu and Y are for that, and not for moving and closing it. Its
  button at the top of the bar closes it, and Ctrl+M or the mouse moves it.
- A friend's menu has their profile, favorites, and invites to a party. Removing
  and blocking are on the profile, and ask first.
- Somebody who is no friend has **Add friend** in their menu and on their profile.
  It sends one friend request. Until they answer, both say **Friend request sent**.
- The search here looks through your friends and chats. The **Friends** page of
  Ferestre's window can also search Xbox for other players: type at least two
  letters, then press Enter or **Search Xbox for "..."** below what was found
  here. Nothing is sent while you type. The text and who was found are not
  written to disk; only their pictures are kept, with the others.
- In a one-to-one chat, type up to 256 characters in **Message** and press
  **Enter** or **Send**. The bar uses the Player's Xbox sign-in. With a
  controller, press **A** on the field to open the on-screen keyboard.
- Ferestre is not an official Xbox app and sends messages with a sign-in that is
  not registered to Ferestre, so Xbox could restrict an account for it. If you do
  not want that, write on Xbox's page instead: **Open profile on Xbox.com**, on
  somebody's profile.
- A message is in the chat at once, dimmed and marked **Sending…** until Xbox has
  it. You can write the next one meanwhile. They go out in their order.
- One that failed stays there and says why. **Send again** sends it once more,
  **Take back** puts its text back into the field. The ones behind it wait for
  you as well, also those that you write after that: **Send again** on the first
  one sends them too, in their order. If delivery is uncertain, check the
  conversation before sending again. Ferestre never sends a message a second time
  by itself.
- A message that is marked **Sending…** still goes out when the game or Ferestre
  ends. One that failed is not saved.
- A chat counts as read once its newest message was on the screen.
- A pinned Friends widget shows the friends alone, never a chat.
- **New messages and invites are not announced while you play.** To know of them
  Ferestre would have to ask Xbox all the time. They are there when you open the
  bar.

## Discord and calls

**Discord**, the # in the bar, opens the web page of Discord. It is new: it was
tested against a stand-in for the site, and not yet with a real account.

- **Sign in** on the page. It has a sign-in of its own, apart from your browser
  and from the account Ferestre plays with.
- **Each Player has their own.** In a game of another Player Discord is that
  Player's. Games without a Player, such as those you added yourself, share one:
  whoever plays them sees the same signed-in Discord.
- **Signing out** of an account in Ferestre also ends its Discord and deletes
  its sign-in here. For the one that games without a Player share, sign out on the
  page.
- **With a controller** the left stick moves a pointer and A clicks. Y shows a
  keyboard on the screen, and B leaves Discord.
- Links to other sites open in your browser. Files, camera and screen sharing do
  not work there.

**Calls** need a WebKitGTK that has them. Arch's does; Ubuntu's does not, and
there Discord has messages only and says so.

- A site has to ask for the **microphone** first. Ferestre remembers a yes for
  this Player and site. After Hang up it has to ask again.
- During a call the bar has **Mute** and **Hang up**. Muted means that the site
  gets silence, whatever its page shows.
- While you can be heard and the bar is closed, a small **microphone** at the
  top of the screen says so. Open the bar to mute. A notification has the two
  buttons as well, but most desktops hold those back during a fullscreen game.
- **Locking the screen** or going to sleep mutes the call. It stays muted until
  you unmute it. swaylock, hyprlock, i3lock and other common lockers are noticed
  however they were started. On Wayland any other one has to be started through
  the system, with `loginctl lock-session` and swayidle for example, or nothing
  says that the screen is locked.
- When the game ends, a call goes on in a small window with the same two
  buttons, and in the next game as before. Hang up ends it, and so does signing
  out, turning the bar off or a crash of Discord.
- Some older games, those in exclusive fullscreen with Direct3D 9, minimize
  themselves as soon as another window has the keyboard. Discord cannot open
  over them. A call that you are in goes on, and the bar has its two buttons.

How it works, and what the site may do, is in [CHAT.md](CHAT.md).

## Xbox's page

Party actions and external profiles open `play.xbox.com` in your browser.
The bar closes when the page opens. One-to-one messages stay in Ferestre.

- **It has a sign-in of its own**, once for each Player, apart from Ferestre's and
  from your browser's. Sign in there as the Player you play with. Ferestre says so
  before it opens the page for the first time. It gives the page nothing but the
  address and never reads what the page stores.
- It needs Chrome, Chromium, Brave, Edge, Vivaldi or Thorium from your system's
  packages: the desktop's default browser if it is one of them, else another one
  that is installed. Those from **Flatpak and Snap are left out**, as their
  sandboxes do not reach the folder that keeps each Player's sign-in apart.
- That folder is `~/.local/state/ferestre/xbox-page/`, one for each Player, which
  only you can read. The browser keeps the sign-in there without the desktop's
  keyring, so that it never asks for the keyring's password over a game.
- **Signing out** of an account in Ferestre closes that Player's window of the page
  and deletes the folder.
- From the bar, the page comes up in front of the game on KDE Plasma, GNOME and X11.
  Go back to the game as to any other window. Sway shows only one window while one
  is fullscreen, so there the game leaves fullscreen and is beside the page: make
  it fullscreen again when you are done.

## For developers: friends and chats

`bar/social/people.rs` in `ferestre-core` has everything about friends, requests,
chats, cards, parties and invites, for the bar and for the main window. It draws
nothing. Its documentation (`cargo doc -p ferestre-core`) is the reference; in
short:

- `People::start(Config, updates)` starts a worker for one Player. `updates` is
  called on the worker's thread; pass the `Update` on to the thread that draws and
  give it to `People::take` there, which drops what is about an earlier Player.
- `News::View` is everything to draw, as a whole, and `View` has the texts and the
  order: `sections(search)`, `Person::{name, suffix, line, badge}`, `chat_name`,
  `party_name`, `Conversation::preview`, `nothing(part)`. `News::Notice` is a
  sentence to show for a moment.
- `View::{menu, card_menu, request_buttons, invite_button,
  page_button}` give `Item`s. Draw their `label`s in their order. If an item has a
  `question`, ask it first. Then `People::press(&item)`.
- `View::send_text` binds a draft to the current Player and open chat. The client
  advertises `send-message-v1` and reads the recipient and text from stdin.
- `View::query(text)` is a text that Xbox can be searched for, or nothing when it
  is too short or the client has no `social-search-v1`. `Command::Search(query)`
  asks once and `View::search` has what came of it; `Command::CloseSearch` when the
  text changes. Only the main window has it. **Add friend** needs `add-friend-v1`,
  and `View::asked` is what a menu says in its place once a request was sent.
- `View::outbox` has the messages that the chat does not have yet. Draw them after
  its messages, with their `note()`. One that `is_stuck()` gets two buttons, for
  `Command::SendAgain` and `Command::TakeBack` with its `key()`.
- With `chat-session-v1` one process of the client (`social chat-session`) serves
  the open chat. It has its sign-in and connections ready before the first
  message, in its memory only. It ends when its stdin closes: with the chat, two
  minutes after that was last on the screen, at a change of Player, and also when
  the launcher dies. It gets all messages that wait, and those still go out then. A
  sign-out ends it at once. Xbox is still asked before each message whether the
  two may write to each other. With an older client, or while that process is
  missing, each call is a command of its own as before, and only the message that
  is on its way outlives the launcher.
- `Command::Show` names what is on the screen. Only that is read again.
- `People::set_player` for another Player, `People::signed_out` when one signs out.
- The main window draws it in `friends_ui.rs` and `friends_ui/` of `ferestre-gui`.
- With `Support::TooOld` the client has no `social-v2`. The bar leaves its widget
  out then, and the main window says why there is nothing.

The bar's widget is `people.rs` in `ferestre-overlay`. It makes the page that is
open into a list of entries, each with a key that says whom it is about, and
changes only the entries that differ. So the focus stays with the person when the
list moves. There is one worker for the login's bar. `service.rs` starts it with
the first game, and gives it another Player when the bar opens over a game of
theirs. For a game that was started without a Player it reads who is chosen in
Ferestre once a second (`account-roles.json`, or else the client's own account),
for the friends alone.

IDs of people, chats and messages never appear in a `Debug` text. Use a `PersonId`
as the key of a row, never as a text. To try it without an account see
[TESTING.md](TESTING.md#the-bars-volume-friends-and-achievements).

## Where it works

- Settings says why when it cannot be used: a Gamescope session, a desktop with
  neither layer-shell nor XWayland, a missing gtk4-layer-shell library, or a
  package of Ferestre that comes without the bar. Games then start as with the
  bar off.
- What it needs from your system, and what happens without it, is in
  [DEPENDENCIES.md](DEPENDENCIES.md#the-in-game-bar-optional).
- Games that Steam or the Epic Games Launcher starts do not get the bar, also
  when you start them from Ferestre's Library. Nor do games started with Steam's
  overlay kept.
- Some games have a window that belongs to Wayland itself and not to X11: those on
  Wine's Wayland driver (Forza Horizon 6 on KDE Plasma and GNOME, or any game with
  **Native Wayland** in its launch settings) and those that Ferestre shows through
  Gamescope in a Wayland session (Fallout, or Cyberpunk 2077 with HDR). Over these
  the bar works on **KDE Plasma 6.8 and newer**, with the gtk4-layer-shell library.
  - Anywhere else, on GNOME, Sway or an older Plasma, they do not get the bar. A
    notification says so when the game starts, and so does the launch log. The
    Xbox button stays the Library's. The same happens on any desktop when the
    bar's program does not start.
  - The same goes for a Gamescope with file capabilities (`getcap` names them;
    some distributions set `cap_sys_nice`). Linux then hides whose it is.
  - If such a game minimizes itself without the keyboard, the bar closes and
    brings it back. The way around that, further up, is for X11 windows only.
  - A program that the game starts outside Wine, such as a browser for a sign-in,
    is not the game: the bar does not open over its window.
  - If the game closes its window and shows no other within two seconds, an open
    bar closes. Pinned widgets come back with the next window.
  - A Windows game inside a Gamescope of your own, from a wrapper, does not get
    the bar. Ferestre does not know of that one, so there is no notification
    either.
  - With two games at once, one of which minimizes itself without the keyboard,
    the bar is set up for that one until it ends. It does not open over the other
    if that has a Wayland window.
- A game of your own that is a **Linux program**, which a wrapper in its launch
  settings runs in place of Wine, gets the bar as well, also from a sandbox that
  the wrapper makes with bubblewrap.
  - With an X11 window it works as over other games. With a Wayland one it needs
    KDE Plasma 6.8 or newer, as above. On other desktops nothing tells you: the
    launch does not know what window such a game will have.
  - Stop asks the game to close its window, as the cross in its title does.
  - From a sandbox that empties the environment there is no frame rate, and
    Performance says so.
  - If several programs of the launch have windows, the one with the largest is
    the game, and of two that are as large the one that started the other. So the
    bar does not open over a small launcher beside its game. Browsers, crash
    reporters and message boxes never count, but a browser that the wrapper
    itself runs does, for a game that is played in one.
  - As soon as Wine runs in the launch as well, the game is a Windows program,
    and all is as with other games.
- On Sway before 1.10, which Ubuntu 24.04 has, there is no Discord. That Sway would
  show it under the bar.
- Controllers work in the bar with every Proton. Ferestre's runtime newer than
  11.0.20261223.1 keeps them, and on an X11 session the mouse, from the game by
  itself. With an older one or another Proton, such as GE-Proton, the bar takes
  the controllers from the game while it is open and gives them back once it has
  closed and their buttons are up. It cannot take a controller that the game reads
  as raw HID, as some Protons do with PlayStation controllers and with some that
  are connected over Bluetooth. Such a controller still opens the bar, which then
  says that you cannot use it in there.
- When Wine from an earlier launch still runs in the game's prefix, Ferestre
  waits a few seconds for it and never ends it. If it stays, that launch counts
  as one with an older runtime.
- With an older runtime or another Proton, a game on an X11 session also notices
  the mouse while you use it in the bar: in a game with mouse look the view turns.
- On KDE Plasma the taskbar comes up over a fullscreen game while the bar is
  open.
- The frame rate comes from a small Vulkan layer. It is not loaded into games
  with anti-cheat, and your own Vulkan layers stay as they are. A 32-bit game
  shows none where the package has only the 64-bit layer.

## If something is wrong

The bar cannot stop a game from starting. If it crashes, it is started again up
to twice while the game goes on. On an X11 session no other program gets the
keyboard and mouse while it is open, so it ends itself if it hangs for ten
seconds, which counts as a crash. Its messages are in
`~/.local/state/ferestre/overlay.log`.

The bar stays for about ten seconds after the last game. It runs as a user
service (`app-io.github.icex.ferestre@….service`), apart from the game, so
Steam sees the game end when it does. On a system without systemd it belongs
to the game that started it and closes with that game, as does whatever is
open in it. If another game has the bar, a new one starts for it.
