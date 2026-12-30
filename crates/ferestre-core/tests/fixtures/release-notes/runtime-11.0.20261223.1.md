
The patched Proton runtime: Wine, the from-scratch Xbox GDK runtime
(`xgameruntime.dll`), and Proton around them.

Install it with `ferestre install-runtime`, or extract the tarball
into `~/.steam/steam/compatibilitytools.d/`. The
`ferestre-runtime-bin` AUR package fetches this file. Each file
has a minisign signature beside it (`.minisig`).

Built from pinned commits, not branches:

| Component | Commit |
|---|---|
| icex/Proton-UWP | `3dd7424f64493f9ca50aeefde6e6772d8f2c19d0` |
| icex/wine | `e8481e1e8ea90d35a43d8f845b2c54924bcbb407` |
| icex/xgameruntime | `448829d9d2acd727f2dec99bd374f0cd2533014c` |

with the fork commits in `sources.lock.json` at this tag. `capabilities.json`
inside the tarball says what this build actually provides, measured
against the built tree rather than taken from source history.

Compiled by run 51293146441 of this workflow (inputs digest `83ade8b47a590255ccbbe281bd5122fd141e64ee8523528a4a7f50381395617d`).

