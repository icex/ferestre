# Ferestre 0.1.36

Pairs with runtime 11.0.20261202.1. This is a launcher release, not a new runtime.

- **Minecraft Dungeons II passes ownership verification again.** It stopped at "Verification failed", error 0060. The game now asks for a licence that also covers a product the Microsoft Store catalog does not list, and Ferestre refused the whole request, the game you own included. Ferestre now leaves unlisted products out and asks for the rest. A product that belongs to another game is still refused. Refs [#74](https://github.com/icex/ferestre/issues/74)
- **The Xodus client is up to date with upstream** (xodus-gaming/xodus `4ba6936`), which brings larger sign-in responses, clearer errors for damaged ones, and dependency updates.

Checked with Minecraft Dungeons II 1.2.2.0 in two headless gamescopes, with one Store account and two Player accounts: both passed verification, one joined the other by party code, and both moved around Brave Haven and saw each other move.
