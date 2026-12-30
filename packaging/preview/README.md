# Previews

A preview is Ferestre as a checkout has it, for trying it on one's own machine
before a release: the AppImage with its client, and a TEST runtime.

```sh
packaging/preview/build-preview.sh --out ~/ferestre-preview
```

The folder then holds the AppImage, the runtime's archive, `SHA256SUMS`, and
`INSTALL.md`, which has the commands that install the two and that undo it. The
script itself installs, signs and publishes nothing. `--help` lists its options.
The client and Wine can come from other checkouts (`--client`, `--wine`), and
with `--remote HOST:DIR` another machine does the building.

`tests/run-preview-tests.sh FOLDER` then tries it in containers, before anybody
installs it ([docs/TESTING.md](../../docs/TESTING.md)). After `--remote HOST:DIR`
the other machine has all it needs for that:
`DIR/sources/ferestre/tests/run-preview-tests.sh DIR/result`.

It builds what is committed, not what the working tree has, and says so where
the two differ.

| File | |
|---|---|
| `build-preview.sh` | puts everything together |
| `Dockerfile` | Ubuntu 24.04 with what the release workflow installs, so that a preview starts where a release does |
| `wine-drivers.sh` | builds Wine's drivers for controllers and for X11 for both architectures, as Proton's build does |
| `test-runtime.sh` | exchanges them in a copy of the published runtime |
| `INSTALL.md.in` | becomes `INSTALL.md` |

## The TEST runtime

It is the published runtime with six files exchanged: `winebus.so`,
`winebus.sys` and `winex11.so`, for 64 and for 32 bits. Building only those is
quick, and what one sees with it comes from them and nothing else. Built from
the Wine commit of the release, `wine-drivers.sh` gives the released files
again: the same code, with only the time stamp, checksum and build ID different.

It cannot be taken for a release:

- its folder, its archive and its entry in Ferestre's lists are called
  `TEST-bar-input`, without a number, so that Ferestre never thinks it the
  newest. It is used only where it is chosen;
- `ferestre install-runtime` takes only what the project has released, by its
  name and signature, and this has neither. `INSTALL.md` unpacks it by hand,
  beside the others;
- `TEST-bar-input.txt` in it says what it is made of.

`tests/test_preview_runtime.py` keeps this true. When a release has the drivers,
`input.bar-suppress` in `titles/capabilities.toml` and the pins move to it, and
this part can go.
