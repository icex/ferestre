# Previews

A preview is Ferestre as a checkout has it, for trying it on one's own machine
before a release: the AppImage with its client, and a TEST runtime.

```sh
packaging/preview/build-preview.sh --out ~/ferestre-preview \
    --runtime ~/runtime/ferestre-runtime-0.0.… --manifest ~/runtime/manifest.json
```

The runtime is one that the *Runtime* workflow built from the pins, on `main` or
in a run started by hand. From its run, with the names that its page shows:

```sh
cd ~/runtime
gh run download RUN -R icex/ferestre -n ferestre-runtime-0.0.…   # the archive: check and unpack it
gh run download RUN -R icex/ferestre -n runtime-dist-…           # manifest.json
sha256sum -c SHA256SUMS && tar -xf ferestre-runtime-0.0.….tar.xz
```

The preview's folder then holds the AppImage, the runtime's archive,
`SHA256SUMS`, and `INSTALL.md`, which has the commands that install the two and
that undo it. The script itself installs, signs and publishes nothing. `--help`
lists its options. The client can come from another checkout (`--client`), and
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
| `test-runtime.sh` | makes the TEST runtime from a copy of the one from GitHub |
| `INSTALL.md.in` | becomes `INSTALL.md` |

## The TEST runtime

It is what the next release of the runtime would be, whole, but for its name and
what it says about itself. One that is not built from the pinned Proton, or that
lacks `input.bar-suppress`, is refused.

It cannot be taken for a release:

- its folder, its archive and its entry in Ferestre's lists are called
  `TEST-bar-input`, without a number, so that Ferestre never thinks it the
  newest. It is used only where it is chosen;
- `ferestre install-runtime` takes only what the project has released, by its
  name and signature, and this has neither. `INSTALL.md` unpacks it by hand,
  beside the others;
- `TEST-bar-input.txt` in it says what it is made of.

`tests/test_preview_runtime.py` keeps this true. The name stays the same from
preview to preview, so that games set to it go on with the next one.
