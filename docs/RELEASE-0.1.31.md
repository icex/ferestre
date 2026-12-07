# Ferestre 0.1.31

Pairs with runtime 11.0.20261202.1.

- **Fallout (PC)** now starts directly from Play using the installed French, German, or Spanish executable when selected by the locale, with English as the fallback. Ferestre sets borderless mode and alternate mouse input for the high-resolution patch. With Gamescope available, larger outputs scale a 1280×720 canvas to fullscreen while preserving its aspect ratio. Smaller outputs and systems without Gamescope use the game's regular borderless mode. [PR #63](https://github.com/icex/ferestre/pull/63)
- **Steam-managed games** use Steam's launch settings. Ferestre disables its launch editor for these entries and opens the game through Steam. [PR #60](https://github.com/icex/ferestre/pull/60)

Fallout was tested through character selection and into Vault 13 in a private 1280×720 KWin/XWayland session. Fullscreen scaling and mouse interaction were also checked on a physical 7680×2160 display. Automated checks cover display selection for smaller, widescreen, ultrawide, and 4K outputs, including the fallback when Gamescope is unavailable. The original Linux Mint and Intel HD Graphics 5300 report still needs confirmation. [Issue #62](https://github.com/icex/ferestre/issues/62)
