# Ferestre 0.1.32

Pairs with runtime 11.0.20261202.1. This is a launcher release, not a new runtime.

- **Automatic WineD3D fallback.** Games Ferestre launches through Proton now default to OpenGL-based WineD3D when the 64-bit host cannot load Vulkan or find any Vulkan devices. For known bundled DXVK versions, Ferestre also falls back on software-only Vulkan and adapters missing basic DXVK requirements. The WineD3D setting offers Automatic, On and Off. Explicit renderer and adapter choices still take precedence, and Steam-managed games still use Steam's settings. [PR #68](https://github.com/icex/ferestre/pull/68)
- **Balatro** is now listed as Playable. The Store recipe launches `love.exe`. The rating is based on 10 minutes of smooth gameplay without workarounds reported on Linux Mint 22.3 with Intel HD Graphics 5300. [PR #67](https://github.com/icex/ferestre/pull/67) · [Community report](https://github.com/icex/ferestre/issues/65)

The renderer fallback was tested off-screen using the paired Proton runtime and a 32-bit Direct3D 9 probe. Working hardware Vulkan kept DXVK, while missing and software-only Vulkan selected WineD3D. This does not establish full Vulkan or 32-bit driver compatibility, and WineD3D does not make Direct3D 12 or Vulkan-only games work without Vulkan. Fallout still needs a retail gameplay retest on the reporter's HD 5300. [Issue #64](https://github.com/icex/ferestre/issues/64)
