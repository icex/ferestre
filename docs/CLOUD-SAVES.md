# Xbox cloud saves

Ferestre can download your saves from Xbox's cloud before a game starts, and
upload them after it ends, so that you go on where you stopped on a console or
on Windows.

> **Experimental, off, and never tried with Xbox itself.** Everything here was
> built and tested against a stand-in for Xbox's service. Nobody has used it
> with a real account yet. It may turn out that Xbox does not let Ferestre in;
> then there is no way around that, and none will be looked for.

## Turn it on

**Settings → Saves → Sync saves with Xbox (experimental).** The choice belongs
to the Player account. A game's **More actions → Stop syncing saves** leaves that
game out. Turning it off deletes nothing, here or in the cloud.

While it is off, nothing is asked of Xbox, and no save is read, copied or changed.
Once anybody here has used the switch, Ferestre writes down which Player started a
game in which prefix, also while it is off: turned on again, it must not take one
Player's saves for another's.

## What happens

- **Before a game starts**, Ferestre compares the saves on this PC with those in
  the cloud. If only the cloud's changed, they are downloaded. If only this PC's
  changed, they are uploaded: that happens when an earlier upload did not work.
- **After the game and its Wine have ended**, new saves are uploaded. Until then
  they are on this PC only. Nothing is uploaded while a game runs or is
  suspended.
- **Without a connection** the game starts with the save on this PC. It is
  uploaded the next time.
- **When you sign out or shut down**, nothing waits for an upload. It is stopped, and
  done at the game's next start.

A game starts whatever is wrong with the cloud, unless a question has to be
answered first. The game's page says when its saves were synced, or why they were
not, and has a button to upload them or to choose.

## Questions

| Question | When | If you cancel |
|---|---|---|
| Which save do you want to use? | both sides have changed since they were last the same, or both have a save and were never compared | nothing starts, nothing changes |
| the same | an older copy of the game's prefix was put back, or all saves are gone from the cloud | the same |
| Use the saves on this PC for *you*? | this PC has saves from before syncing, and the cloud has none | the same |
| *Game* is open on another device | another device has not finished syncing | the same |
| Your save could not be downloaded | this PC has no save, and the cloud could not be read | the same |
| The save on this PC is damaged | and the cloud has a good one | the same |

Ferestre never decides between two different saves by their time. It does not
merge them either: you choose for the whole game, and the other one is kept as a
backup.

**From a Steam shortcut or a terminal** nobody can be asked. The game starts with
the save on this PC, nothing is uploaded or replaced, and a notification says that
there is something to choose.

## Backups

Before anything is replaced, here or in the cloud, there is a copy of it in
`~/.local/state/ferestre/save-backups/`. The newest ten of a game and Player stay,
what you did not choose stays for at least 30 days, and above 1 GB the oldest go
first.

```sh
ferestre saves backups <title>
ferestre saves restore <title> <number>
```

`restore` copies the present saves first. With syncing on, what was brought back
is then uploaded like any other change.

## Commands

| Command | Does |
|---|---|
| `ferestre saves look <title>` | lists the saves in the cloud. Only reads, also with syncing off |
| `ferestre saves copy <title> --into <new folder>` | downloads them into a folder of yours. Only reads, also with syncing off |
| `ferestre saves status <title>` | whether they are synced, and when they last were |
| `ferestre saves sync <title>` | syncs now, without starting the game |
| `ferestre saves mode [off\|download\|sync] [--for <title>]` | the switch. `download` never uploads |
| `ferestre saves backups <title>`, `restore <title> <number>` | see above |

`sync` that needs an answer prints the commands for each choice and ends with
status 6. `ferestre run` does that only for the window.

## What is not synced

- Games that sync by themselves with PlayFab. Ferestre leaves their saves alone,
  so that nothing is synced twice.
- Games that keep their saves as files rather than in Xbox's own form.
- Local games, and those that Steam or Epic starts.
- A game whose saves on this PC are those of another Xbox account.

An old copy of a prefix is known by the last 500 states of the saves that Ferestre
has seen there. A save that Ferestre never saw, because it was made without it or
the PC went off before the next start, looks like a new one when it comes back in
such a copy, and is uploaded. What it replaces in the cloud is in a backup.

## Several people on one PC

Each Player has a prefix, a record of what was synced and backups of their own.
Where two Players share a prefix all the same, Ferestre remembers whose turn it
was, and does not upload one Player's saves for the other. If it is not known who
plays, it takes that for somebody else, and asks the next time.

## Limits

- **Two devices at once.** Ferestre holds Xbox's lock while it syncs, not while
  you play. If you play on two devices at the same time, it finds that at the end
  and asks.
- **An upload that stops half way** leaves a mixture of new and old saves in the
  cloud: Xbox takes them one by one. A device that is used next takes the mixture
  for a whole state, and cannot know better. The game's page says so on this PC.
  Upload the rest from here before you play elsewhere.
- If the answer to an upload is lost, and another device deletes that very save
  before the next sync here, it is uploaded once more.
- A save that was made while a game was suspended and later lost is uploaded at the
  next start or sync.
- A folder that Windows left in the middle of a sync, with two versions of one
  file, is not touched.

## Where things are

| | |
|---|---|
| `~/.config/ferestre/cloud-saves.json` | the switch, for each Player |
| `~/.local/state/ferestre/cloud-saves/` | what both sides last agreed on, and downloads under way |
| `~/.local/state/ferestre/save-backups/` | the backups |

None of it is in the game's prefix.

## For developers

The launcher's half is `crates/ferestre-core/src/cloud_saves/`, with the hooks in
`crates/ferestre-cli/src/cloud_saves.rs` and the window's part in
`crates/ferestre-gui/src/cloud_saves_ui.rs`. The client's half is
`xodus-cli saves`, described in its `docs/saves.md`; only it knows the service.

The decision is one function without files or network (`decide.rs`). In short,
with "base" for what both sides last agreed on:

| Base | This PC | Cloud | Then |
|---|---|---|---|
| yes | same | same | nothing |
| yes | changed | same | upload |
| yes | same | changed | back up, download |
| yes | changed | changed | ask, unless both are now the same |
| yes | changed, to an older state | same | ask |
| yes | same or changed | now empty | ask |
| no | none | saves | download |
| no | saves | none | ask once whose they are, unless the game has just made them |
| no | saves | other saves | ask |
| any | any | not known | play with what is here |

Other rules that the tests hold it to: `containers.index` is replaced last and in
one step; an upload starts only if the state it replaces is in a backup; an answer
counts only for the two sides it was asked about; after an upload the cloud is read
again before "synced" is said; a crash at any step is found and finished at the
next sync.

How sure all this is:

- **Tested here**, see [Testing](TESTING.md#xbox-cloud-saves): the decision, an end
  at every step, the real client against the stand-in service, and the shipped
  runtime reading and writing what Ferestre writes, also in a prefix that Proton
  has not seen yet.
- **Known from others' work, not checked:** the service's addresses, headers and
  answers. The stand-in was made from the same descriptions, so it repeats their
  mistakes.
- **Only a real account can tell:** whether Xbox lets Ferestre read and write,
  whether its lock keeps a console out and for how long, and whether Windows and
  consoles load what was uploaded.

The save format was written down from what the runtime and Windows leave on disk and
from public descriptions. No code of the client (GPL) or the runtime (LGPL) is in it.

### The first try with a real account

In this order, and stop at the first surprise. A spare account and a game whose
progress does not matter are best. Copy the game's save folder aside first.

1. `ferestre saves look <title>`. It only reads. Are the names, times and sizes
   those of the other device? If Xbox refuses, that is the answer.
2. `ferestre saves copy <title> --into <new folder>`, and
   `python3 tools/wgs_dump.py` on the folder with `containers.index` in it, if it
   has one. Look for parts that begin with the bytes `1f 8b`: unless the game
   compresses its saves itself, they came compressed, and it ends here.
3. `ferestre saves mode download`, then start the game. Does it load the cloud's
   save?
4. `ferestre saves mode sync`, save once in a new slot, quit. Does `look` show it,
   and the other slots as before?
5. Open the game on Windows or a console. **Only if the save loads there is
   uploading fit for anybody else.**
6. Play there, then here; then on both without a connection, for the question.
