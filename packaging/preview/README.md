# Previews

A preview is Ferestre as a checkout has it, for trying it on one's own machine
before a release: the AppImage with its client, and a TEST runtime.

```sh
packaging/preview/build-preview.sh --out ~/ferestre-preview --run 52020253355
```

`--run` is the run of the *Runtime* workflow that built the runtime, on `main` or
started by hand; the number is in its page's address. It is fetched with `gh`,
which has to be signed in (`gh auth login`), and used only if

- the run is of `icex/ferestre` itself and its `runtime.yml`, not of a fork or a
  pull request, and succeeded;
- each download has the SHA-256 that GitHub recorded for it;
- the archive is what its `SHA256SUMS` says, and the manifest is of this run;
- it was built from the same pins and build script as the commit that the preview
  is made of.

GitHub deletes the builds after a week or two. Then start the workflow again. A
run on `main` that took an earlier run's build has not all of it: name the
earlier one. The downloads stay in the work folder, and are checked again each
time.

The preview's folder then holds the AppImage, the runtime's archive,
`SHA256SUMS`, and `INSTALL.md`, which has the commands that install the two and
that undo it. The script itself installs, signs and publishes nothing. `--help`
lists its options. The client can come from another checkout (`--client`), and
with `--remote HOST:DIR` another machine does the building. This one still
fetches and checks the runtime, and the other checks what was copied to it.

`tests/run-preview-tests.sh FOLDER` then tries it in containers, before anybody
installs it ([docs/TESTING.md](../../docs/TESTING.md)). After `--remote HOST:DIR`
the other machine has all it needs for that:
`DIR/sources/ferestre/tests/run-preview-tests.sh DIR/result`.

It builds what is committed, not what the working tree has, and says so where
the two differ.

| File | |
|---|---|
| `build-preview.sh` | puts everything together |
| `fetch-runtime.py` | fetches the runtime of a run, checks it, and unpacks it |
| `Dockerfile` | Ubuntu 24.04 with what the release workflow installs, so that a preview starts where a release does |
| `test-runtime.sh` | makes the TEST runtime from a copy of the one from GitHub |
| `install-md.py`, `INSTALL.md.in` | make `INSTALL.md` |

## The TEST runtime

It is what the next release of the runtime would be, whole, but for its name and
what it says about itself. One that is not built from the pins, or that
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
