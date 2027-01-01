# Pinned source forks

Ferestre builds the components it modifies directly from forks. Fixes live as commits in those repositories; there is no patch-application step.

| Component | Fork | Purpose |
|---|---|---|
| Xodus | [icex/xodus](https://github.com/icex/xodus/tree/ferestre) | Microsoft sign-in, licences, package downloads and the local service |
| Proton | [icex/Proton-UWP](https://github.com/icex/Proton-UWP/tree/ferestre) | Runtime wrapper and pinned runtime dependencies |
| Wine | [icex/wine](https://github.com/icex/wine/tree/ferestre) | GDK title loading, Windows APIs and game input |
| xgameruntime | [icex/xgameruntime](https://github.com/icex/xgameruntime/tree/ferestre) | Xbox GDK runtime implementation |
| vkd3d-proton | [icex/vkd3d-proton](https://github.com/icex/vkd3d-proton/tree/ferestre) | Direct3D 12 fixes, and small aligned heaps that no longer reserve a 4 MiB slot each (from MW4-Proton) |
| DXVK | [icex/dxvk](https://github.com/icex/dxvk/tree/ferestre) | GE-Proton11-11's DXGI fixes (fullscreen on focus loss, HDR detection and output state, D3D12 fullscreen resizes, swap chain backpressure, the layered overlay), one ported to this DXVK, and MW4-Proton's DXGI memory-budget cap |

[`sources.lock.json`](../sources.lock.json) records full commit hashes, upstream bases and the source files changed relative to those bases. The launcher submodules pin Xodus and Proton. Proton in turn pins Wine, vkd3d-proton and DXVK; Wine pins xgameruntime. Other, unmodified runtime dependencies retain their existing upstream submodule pins.

`sources.lock.json` also pins, under `packages`, the upstream commit of [DLSSNR-AMD](https://github.com/TheAutomatic/DLSSNR-AMD) that `scripts/build-dlssnr.sh` builds into the neural rendering package (see [Neural rendering](NEURAL-RENDERING.md)), and the OptiScaler and ReShade downloads that go into it, each with the source commit it was built from. None of them is a fork. OptiScaler and ReShade are packed as released; DLSSNR-AMD is built with the patches in [`scripts/dlssnr-patches`](../scripts/dlssnr-patches), which make it fit those two versions. Each patch says why it is there. `.github/workflows/dlssnr.yml` publishes the result on a `dlssnr-<version>` tag.

The pinned commits are not all on the `ferestre` branches, which can be older. Proton's and Wine's are on `fix/fullscreen`, xgameruntime's on `feat/runtime-020`, vkd3d-proton's and DXVK's on `fix/keep-picture-shape` and Xodus's on `feat/native-xbox-messaging`. Keep these branches, or put a pinned commit on another one without changing its hash. Every pinned commit has to stay on a branch or tag of our own forks, because the runtime build takes no other. Builds use the locked commit, also after its branch advances. The existing `Proton-UWP` default branch is preserved.

[CRIU](https://github.com/checkpoint-restore/criu), which keeps suspended games over a restart, is built by [`packaging/criu/build.sh`](../packaging/criu/build.sh) from the commit it names, with `criu.patch` and `wine.c` beside it, in a Debian container of a pinned image with the packages of a fixed day. Two runs give the same bytes. The program is under the GPL-2.0 and goes out with its licence, our changes and `SOURCES.txt`.

## Build from a checkout

```sh
git submodule sync -- third_party/xodus-cli
git submodule update --init third_party/xodus-cli
scripts/check-sources.sh --remote
cargo build --locked --release --manifest-path third_party/xodus-cli/Cargo.toml -p xodus-cli -p xodus-service
packaging/client-source.sh third_party/xodus-cli third_party/xodus-cli/target/release  # only to package it
cargo build --locked --release --workspace
```

For a runtime build, initialise the Proton source graph:

```sh
git submodule sync -- third_party/xodus-proton
git submodule update --init third_party/xodus-proton
git -C third_party/xodus-proton submodule sync --recursive
git -C third_party/xodus-proton submodule update --init --recursive
```

The runtime build is large and separate from the launcher. [RECIPES.md](RECIPES.md) covers configuring it. Existing dirty source checkouts should be kept separately; these commands do not authorise resetting a developer's changes.

## Verification and updates

`scripts/check-sources.sh` checks launcher gitlinks against the lock. `--remote` additionally fetches the exact public fork commits without checking out the complete Wine tree and verifies the nested gitlinks and repository URLs. CI runs this check and the pinned client's offline tests. AUR, AppImage and portable builds use the same Xodus commit.

To update a component, commit its changes in its fork. Update its parent's gitlink when applicable, then update the launcher gitlinks, `sources.lock.json` and the AUR client pin together. Regenerate `.SRCINFO` with `makepkg --printsrcinfo`, run the source checks and regression tests, and review the resulting runtime build before publishing a runtime release.

The initial migration reconstructs the former build inputs and verifies their source trees against the imported commits. Changes to `.gitmodules` and nested gitlinks select those forks; they do not add new Wine/runtime behaviour. The previous runtime binaries remain usable.

The Xodus client goes out with its licence and its exact source: `LICENSE` and `SOURCE` (the repository and the commit it was built from) are beside its programs in `usr/lib/ferestre/client` of the AppImage and the release archive, and in `/usr/share/licenses/ferestre-client` of the AUR package. `packaging/client-source.sh` writes both from the checkout the client was built from, and no package with a client is built without them. The other components' licences remain with their source repositories. The source lock travels with installed launcher resources and names the commits this Ferestre was made for. See [NOTICE](../NOTICE).
