# Ferestre 0.1.29

Pairs with runtime 11.0.20261202.1. **Settings → Choose default runtime** selects it once it is installed.

- Fixes Game Pass and Store games failing to start on Microsoft accounts that sign in with delegation tickets (Refs #56). Ferestre showed `error decoding response body` from licensing, and `xodus-cli library` failed with HTTP 401 `InvalidDeviceToken`. The client now sends the device ticket to the Store in the form it accepts. Other accounts send the same requests as before. The fix has unit tests but has not yet been confirmed on an affected account.
- When licensing refuses a request, the notification now names the HTTP status and Microsoft's error code, for example `licensing refused the request: HTTP 401 (InvalidDeviceToken)`, rather than a decoding error.
- Adds a launch recipe for RuneScape: Dragonwilds, which keeps the game's generated settings and prefix between launches.

## Runtime 11.0.20261202.1

Fixes the device-association registration error reported for the Microsoft Store build of Cyberpunk 2077 (Refs #53). The Store game itself still needs confirmation.
