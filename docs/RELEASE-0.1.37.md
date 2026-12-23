# Ferestre 0.1.37

Pairs with runtime 11.0.20261223.1. **Settings → Choose default runtime** selects it once it is installed. A game with its own runtime choice keeps it: set it back to the default in **Edit launch settings → Proton** to get this runtime's fixes.

## Store add-ons and Unity games

- **Owned DLC shows as owned.** Trailmakers showed every DLC as locked. It lists its DLC through the Store catalog, and catalog results never said which add-ons the account owns. The runtime now asks the client about each add-on in the catalog and marks it owned when the Store account's entitlement is active. The client can now answer for a licence-only add-on, a key that unlocks content already in the game and so has no package to license, from the account's Store collection, and for a product inside a bundle the account owns. Both answers come from Microsoft: the add-on's catalog entry must name the game, and the collection must list it as active. Anything that fails leaves it locked. Refs [#79](https://github.com/icex/ferestre/issues/79)
- **Quitting a Unity game no longer reports a crash.** Unity calls `UiaDisconnectAllProviders` on shutdown, which Wine did not have. The runtime now carries upstream Wine's stub for it. Refs [#79](https://github.com/icex/ferestre/issues/79)
- **New recipes:** Crossout Remastered (Playable, through its BattlEye launcher) and Trailmakers (Playable, with issues: blueprints made on Windows or Xbox do not appear, since Xbox cloud saves are not synced). Both were checked by the player who sent them.

Thanks to HeavyLvy for the fixes, the test and both recipes.

## Saves

- **A save made just before quitting is no longer lost.** Many games save in the background. If the game closed while that save was still being written, it was dropped, along with any save waiting behind it; the previous save stayed intact. The runtime now finishes both before the game closes. This applies to a normal exit, not to a game that crashes or is killed.

## Launcher

- **OptiScaler and GE-Proton's FSR, DLSS and XeSS upgrades work for local games** on GE-Proton 11-12 and newer. Those builds set the upscalers up only for `waitforexitandrun`, the verb Steam uses, and Ferestre used `run`. Local games now use Steam's verb, and fall back to `run` after 10 seconds when another program holds the prefix. Store titles start as before.
- **The screen stays on for Epic and Steam games with Ferestre closed.** An installed Ferestre starts a small background watcher at login. Turning off its autostart entry is respected, and `--uninstall` removes it.
- **The performance profile is held for every game Ferestre launches, Steam's included,** whatever the display settings. It uses CachyOS's `game-performance`, then `powerprofilesctl`, then GameMode.
- **Remove from library** sits with the main buttons on a non-Xbox game's details page.

## Tested

- The runtime test suite on a build of these pins: the DLC ownership check fails on runtime 11.0.20261202.1 and passes on this one.
- Quitting at ten different moments during a 4 MB save: every save was lost before the fix, and all of them were kept in three runs with it.
- Stardew Valley to its main menu and a normal quit, on both runtimes, and Minecraft Dungeons II for two minutes on the new one.
- Not tested by us: Trailmakers and Crossout Remastered in the game itself. Those results are HeavyLvy's.
