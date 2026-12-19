# Store licence tokens through the service

`XStoreQueryLicenseTokenAsync` now asks `xodus-service` for a real licence token.
The DLL runs IPC on the runtime's async provider machinery. It copies the input
strings before returning, retains successful results until retrieval, and cleans
up failed providers after their worker and callback finish. A failed request
never reports success with an empty token.

The service owns JSON serialization, signed authorization, HTTPS and response
validation. The request preserves the signed-XSTS approach proposed in PR #1:
`POST https://licensing.mp.microsoft.com/v8.0/licenseToken`, with the running
package's StoreId, `enforceSellableBy: true`, `relatedProductIds` as a **string
containing a JSON array**, and the caller's `customDeveloperString`. It serializes
once, asks the existing title/account-aware XSTS path to sign those exact bytes,
and sends the same buffer. The existing MSA-based licensing helper has a different
request shape and is not substituted for this flow.

The HTTP client does not follow redirects. Its total request/body timeout is
20 seconds, within a 45-second deadline for authentication plus the request. It
limits the response to 64 KiB, requires a nonempty top-level string token, and
never logs response contents or signed credentials. The production endpoint is
fixed; there is no environment override. The game's service remains responsible
for checking Microsoft's JWT signature and the account's entitlements.

## Title-bound services

A service started for one title (account sharing) signs only that title's
requests. The parent product must be the bound product. Each product ID must be
the bound product or one whose own market-neutral DisplayCatalog entry names
the bound product as `addOnParent`, `Parent` or `Extends`. That covers add-ons,
consumables, DLC and editions. Bundles and storefronts that the game's entry
lists are not admitted, since either can grant other titles, and neither is a
product naming the game only under `SellableBy`. Dungeons
II's real licence request asks for its Soul and Hero packs, each naming the
game as `addOnParent`. Answers are kept
for the life of the service. A product the catalog does not list at all is left out
of the request, with a log line naming it, and the rest is signed (Dungeons II
1.2.2.0 asks for 9NGBVH72D0TQ, which no market lists). One the catalog ties to
something else, or a catalog that cannot be reached, refuses the whole request;
the licensing endpoint needs the network too, so nothing that would have worked
offline is lost. The request is signed under the identity the launcher read from
the install's `MicrosoftGame.config` (`XODUS_TITLE_ID`, `XODUS_TITLE_CLIENT_ID`),
not the `TitleId` and `TitleClientId` it carried. Unbound services are unchanged.

A licence request is the only way to the licensing audience in a bound service
whose Player is also its Store account. A title's own XSTS request that resolves
to the relying party the licence path uses (`http://licensing.xboxlive.com` in
the default endpoint list, shared with `collections.mp.microsoft.com` and
`inventory.xboxlive.com`) is refused: the request signature covers the method,
path and body but not the host, so such a token could carry a licence request
of the title's choosing. A Player who is another account gets their own
licensing authorization, which is no one else's to protect. For the same
reason a bound service answers no MSA token requests at all.

## IPC and compatibility

Licence IPC requires matching **client patch 0017 and runtime patches 0018–0019**.
The qualified Dungeons II build additionally includes runtime patches 0020–0021
and Wine patch 0014.
Rebuild/restart the service when deploying the runtime. The installed DLL and
Unix library must also come from the same build.

The existing `XSDX` framing uses request/response types 7/8. Requests contain an
XML `LicenseTokenRequest` with `ParentProductId`, a `ProductIds` container of
`ProductId` elements, `CustomBase64`, `TitleId`, and `TitleClientId`. Base64 keeps
XML from normalizing or rejecting control characters in the developer string;
the service decodes UTF-8 and JSON-escapes it. Replies carry the raw validated
ASCII token. An empty reply denotes failure. Unknown message types, wrong
response types, truncated frames and oversized replies all fail closed.

The DLL bounds developer strings to 16 KiB, product lists to 256 IDs (64 bytes
each), and tokens to 60,000 bytes so requests/results fit the 16-bit IPC frame.
Its entire socket exchange has a 50-second deadline, including reads. An older
service's unknown-message reply is rejected. There is no fallback to the old
successful-empty-token stub.

## Verification

```sh
# Pure service tests; requires the client patch series to be applied.
cd /path/to/xodus
cargo test --locked -p xodus-service

# Built DLL -> Unix IPC -> test-only Rust service -> local HTTP -> DLL result.
cd /path/to/ferestre
CLIENT_REPO=/path/to/xodus tests/run-tests.sh
# Also exercise certificate verification and redirects over local HTTPS:
LICENSE_FIXTURE_TLS=1 CLIENT_REPO=/path/to/xodus tests/run-tests.sh
```

The TLS fixture requires Python/OpenSSL, rejects its self-signed certificate
before trusting it only in the test client, and leaves host trust stores unchanged.

The Rust service tests check JSON escaping, malformed/duplicate/nested fields,
exact transmitted bytes, redirects, HTTP failures, response limits and timeouts.
The Wine suite uses the actual DLL and Unix library with synthetic credentials.
It verifies input lifetime, nonblocking starts, result sizes, short buffers,
refused/malformed/oversized responses, redirects, old-service replies, partial
IPC and the real stalled-service deadline. Provider tests cover cleanup after a
callback frees its async block, including failures that never call GetResult.

The fixture's synthetic signature is the base64 encoding of the signed body,
which the local HTTP endpoint verifies against the actual bytes received.
Existing service signer tests separately verify method/path/body/authorization
binding and account/title/issuer isolation. The test-only fixture cannot mint
real credentials; the shipped service cannot enable its fixture mode.

## Live qualification (2026-10-10)

Forza Horizon 5 received a real 1,894-byte licence token through the service in
2.61 seconds, retrieved it through the DLL, and continued into the garage and
free-roam driving. Acceleration, braking and the game's Exit to Desktop were
exercised; the launcher returned zero and the test processes stopped. This is
functional evidence, not a performance benchmark or independent JWT validation.

Minecraft Dungeons II 1.1.2.0 was installed with a Game Pass Ultimate entitlement.
Both the original PR #1 runtime and the initial PR #2 runtime stopped at login
error 0063 before calling the licence API. Two additional runtime findings:

- The UTF-16 user-token result API reinterpreted UTF-8 bytes as WCHAR strings.
  Runtime patch 0020 converts the strings into the caller's buffer. The added
  tests fail five assertions against the old DLL and pass against the fix
  (188 checks total). This correction alone did not remove error 0063.
- Microsoft's XCurl abandoned initialization when Wine rejected
  `WINHTTP_OPTION_IPV6_FAST_FALLBACK` (140). Wine patch 0014 backports upstream
  commit `cefdd9ebe60188f3f021d9eb85b0fe7df01ad13a`, with context adjusted for
  the pinned tree. With the original XCurl and this backport, login proceeded,
  the game requested a licence token for its three product IDs, received 1,894
  bytes in 1.48 seconds, and reached first-run setup. No XCurl substitution is
  needed for this observed path. The replacement experiment still gave 0063
  and was reverted.

Live gameplay reached Squid Coast with movement, combat and objective progression;
the maintainer took control for gameplay. Initial shutdown hung in
`xbox::services::GlobalState::CleanupAsync`. Runtime patch 0021 releases successful
zero-payload providers automatically, preserving ownership through the worker and
completion callback. This follows the zero-payload lifetime in Microsoft's
[AsyncLib implementation](https://github.com/microsoft/libHttpClient/blob/main/Source/Task/AsyncLib.cpp).
The previous DLL fails the two new background-cleanup assertions; the fix passes
the full 194-check HTTPS suite, including callback-frees-block and inline/no-callback
coverage. The subsequent live run exited with rc=0 and no remaining game process.
A second launch restored the saved hero. Choosing Quit and confirming Exit to
Desktop returned rc=0 again, with no remaining game process and no forced shutdown.
This verifies local profile persistence; cloud-save synchronization remains untested.
The new release must include the matching service, runtime and WinHTTP backport.
Private traces contain authentication material and must not be uploaded raw.
