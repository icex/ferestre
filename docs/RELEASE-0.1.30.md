# Ferestre 0.1.30

Pairs with runtime 11.0.20261202.1, the same runtime as 0.1.29.

- Fixes .NET games such as Stardew Valley closing with no window on systems without ntsync (Refs #58). On those systems Proton falls back to fsync, and the runtime's fsync path stops the game's .NET runtime a few seconds after it starts. The affected systems are kernels without the ntsync driver, or where only root can open `/dev/ntsync`, as reported on Linux Mint 22.3 with kernel 6.14. At launch Ferestre now checks whether Wine will be able to use ntsync. If it cannot, it turns fsync off for the launch (`PROTON_NO_FSYNC=1`, so Proton uses esync) and says so in the launch log. A `PROTON_NO_FSYNC` set in the recipe, the launch settings or the environment is kept; `PROTON_NO_FSYNC=0` keeps fsync.
- Tested by running Stardew Valley with `/dev/ntsync` made unreadable: with fsync it closed within 30 seconds, as in the report; with this release it stayed on the title screen. It has not yet been confirmed on the reporter's machine.
