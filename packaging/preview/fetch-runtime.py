#!/usr/bin/env python3
"""The runtime of a preview: fetched from a run on GitHub, checked, unpacked.

    fetch-runtime.py fetch --run ID --sources DIR --downloads DIR --into DIR
    fetch-runtime.py unpack ARCHIVE DIR

`fetch` needs gh, signed in to GitHub. The run has to be one of icex/ferestre's
own Runtime workflow that succeeded, and to have built the runtime from the
inputs that DIR of --sources has: its sources.lock.json and build script. Each
download is compared with the SHA-256 that GitHub recorded for it, also one that
is there from the last time. --into, a new folder, then gets the runtime's
archive, the run's manifest.json, and SHA256SUMS of the two.

`unpack` writes the archive into a new folder, and nothing outside it. Neither
runs anything from the runtime.
"""
import argparse
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import posixpath
import re
import shutil
import subprocess
import sys
import tarfile
import zipfile

sys.dont_write_bytecode = True
REPO = Path(__file__).resolve().parents[2]
spec = importlib.util.spec_from_file_location('runtime_inputs', REPO / 'scripts/runtime-inputs.py')
ri = importlib.util.module_from_spec(spec)
spec.loader.exec_module(ri)

PROJECT = 'icex/ferestre'
# Neither a release, whose version is its tag's, nor anything else.
PACKAGE = re.compile(r'ferestre-runtime-0\.0\.[0-9]{8}\+([0-9a-f]{7})')


class Refused(Exception):
    pass


def need(ok, why):
    if not ok:
        raise Refused(why)


# --- what GitHub says ----------------------------------------------------------

def gh(path, out=subprocess.PIPE):
    # GH_HOST may name another server.
    command = ['gh', 'api', '--hostname', 'github.com', f'repos/{PROJECT}/actions/{path}']
    try:
        done = subprocess.run(command, stdout=out, stderr=subprocess.PIPE)
    except FileNotFoundError:
        raise Refused('gh, the GitHub CLI, is needed to fetch the runtime') from None
    need(done.returncode != 4, 'gh is not signed in to GitHub, and it gives builds only to those who are: run `gh auth login`')
    need(done.returncode == 0, f"GitHub did not answer for {path}: {done.stderr.decode(errors='replace').strip()}")
    return done.stdout


def check_run(run, run_id):
    full_name = lambda key: (run.get(key) or {}).get('full_name')
    need(run.get('id') == run_id, f"GitHub answered with run {run.get('id')}")
    for key in ('repository', 'head_repository'):
        need(full_name(key) == PROJECT, f'its {key} is {full_name(key)}, not {PROJECT}')
    need(run['head_repository'].get('fork') is False, 'its head repository is a fork')
    need(run.get('path') == ri.WORKFLOW, f"it is of {run.get('path')}, not {ri.WORKFLOW}")
    need(run.get('event') in ('push', 'workflow_dispatch'), f"it is a {run.get('event')} run")
    need((run.get('status'), run.get('conclusion')) == ('completed', 'success'),
         f"it did not succeed: {run.get('status')}, {run.get('conclusion')}")
    need(ri.SHA.fullmatch(run.get('head_sha') or ''), 'it has no head commit')


def pick(run, artifacts, wanted, what):
    """The run's one artefact with such a name."""
    named = [a for a in artifacts if wanted(a.get('name') or '')]
    need(len(named) == 1, f'it has {len(named)} artefacts that are {what}')
    art = named[0]
    need(art.get('expired') is False, f"GitHub has deleted {art['name']}: it has expired")
    need(re.fullmatch(r'sha256:[0-9a-f]{64}', art.get('digest') or ''), f"GitHub recorded no SHA-256 for {art['name']}")
    of = art.get('workflow_run') or {}
    need((of.get('id'), of.get('head_sha')) == (run['id'], run['head_sha']), f"{art['name']} is of another run")
    return art


def download(art, folder):
    """The artefact's zip, as GitHub recorded it."""
    path = folder / f"{int(art['id'])}.zip"
    if not path.exists():
        print(f":: downloading {art['name']}, {int(art['size_in_bytes']) >> 20} MB", flush=True)
        part = path.with_suffix('.part')
        with open(part, 'wb') as f:
            gh(f"artifacts/{int(art['id'])}/zip", f)
        part.replace(path)
    got = 'sha256:' + ri.file_sha256(path)
    need(got == art['digest'], f"{path} is not {art['name']}: it has {got}, GitHub recorded {art['digest']}. "
         'Remove it to fetch it again')
    return zipfile.ZipFile(path)


def members(archive, *names):
    need(sorted(archive.namelist()) == sorted(names),
         f"{archive.filename} has {', '.join(archive.namelist())}, not {' and '.join(names)}")


def copy_out(archive, name, path):
    with archive.open(name) as source, open(path, 'xb') as target:
        shutil.copyfileobj(source, target, 1 << 20)
    return ri.file_sha256(path)


def fetch(run_id, sources, downloads, into):
    digest = ri.digest_at(None, sources)
    need(digest, f'{sources} has no {ri.LOCK} or {ri.BUILD_SCRIPT}')
    pinned = json.loads((sources / ri.LOCK).read_text())['components']['proton']['commit']

    run = json.loads(gh(f'runs/{run_id}'))
    check_run(run, run_id)
    artifacts = json.loads(gh(f'runs/{run_id}/artifacts?per_page=100'))['artifacts']
    package = pick(run, artifacts, PACKAGE.fullmatch, 'an unsigned runtime')
    # A push to main names it after the inputs, for a release to find.
    dists = (f'runtime-dist-run-{run_id}', ri.artifact_name(digest))
    dist = pick(run, artifacts, lambda name: name in dists,
                'a dist built from these pins (a run that took an earlier one has none: name the run that built it)')

    downloads.mkdir(parents=True, exist_ok=True)
    into.mkdir()
    with download(dist, downloads) as archive:
        members(archive, 'dist.tar.zst', 'manifest.json')
        copy_out(archive, 'manifest.json', into / 'manifest.json')
        with archive.open('dist.tar.zst') as f:
            dist_sha256 = hashlib.file_digest(f, 'sha256').hexdigest()
    manifest = json.loads((into / 'manifest.json').read_text())
    problems = ri.check_manifest(manifest, digest=digest, run_id=run_id, head_sha=run['head_sha'],
                                 ref=f"refs/heads/{run['head_branch']}", repo=PROJECT,
                                 dist_sha256=dist_sha256, expect_proton=pinned)
    need(not problems, 'its manifest is not right for these sources: ' + '; '.join(problems))
    short = PACKAGE.fullmatch(package['name'])[1]
    need(pinned.startswith(short), f"{package['name']} is not of Proton {pinned}")

    name = package['name'] + '.tar.xz'
    with download(package, downloads) as archive:
        members(archive, name, 'SHA256SUMS')
        got = copy_out(archive, name, into / name)
        need(archive.read('SHA256SUMS').decode().split() == [got, f'./{name}'], f'{name} is not what its SHA256SUMS says')
    (into / 'SHA256SUMS').write_text(f"{got}  {name}\n{ri.file_sha256(into / 'manifest.json')}  manifest.json\n")
    print(f"run {run_id} built {package['name']} at {run['head_sha']} from these sources, inputs {digest[:12]}")


# --- unpacking -----------------------------------------------------------------

def links_of(tar, top):
    """The names of its links, if it is one folder of files, folders and links."""
    folders, seen, links = {''}, set(), []
    for member in tar:
        name = member.name
        need(name == posixpath.normpath(name) and name.split('/')[0] == top and name not in seen
             # Its folder came before it and is a real one: nothing is written through a link.
             and posixpath.dirname(name) in folders
             and (member.isreg() or member.isdir() or member.issym())
             and member.mode & ~0o777 == 0, f'the archive has an entry that no runtime has: {name!r}')
        seen.add(name)
        if member.isdir():
            folders.add(name)
        if member.issym():
            need(not posixpath.isabs(member.linkname), f'{name!r} links to {member.linkname!r}')
            links.append(name)
    need(top in folders, f'the archive has no folder {top}')
    return links


def unpack(archive, into):
    top = archive.name.removesuffix('.tar.xz')
    into.mkdir()
    with tarfile.open(archive, 'r:xz') as tar:
        links = links_of(tar, top)
        # Checked above. The `data` filter would change the runtime's modes and links.
        tar.extractall(into, filter='fully_trusted')
    root = os.path.realpath(into / top)
    for name in links:
        target = os.path.realpath(into / name)
        need(target == root or target.startswith(root + os.sep), f'{name!r} links out of the runtime')


def main():
    parser = argparse.ArgumentParser(description=__doc__.split('\n\n')[0])
    commands = parser.add_subparsers(dest='command', required=True)
    f = commands.add_parser('fetch')
    f.add_argument('--run', type=int, required=True)
    for name in ('--sources', '--downloads', '--into'):
        f.add_argument(name, type=Path, required=True)
    u = commands.add_parser('unpack')
    u.add_argument('archive', type=Path)
    u.add_argument('into', type=Path)
    args = parser.parse_args()
    try:
        if args.command == 'fetch':
            fetch(args.run, args.sources, args.downloads, args.into)
        else:
            unpack(args.archive, args.into)
    except Refused as why:
        sys.exit(f'!! run {args.run}: {why}' if args.command == 'fetch' else f'!! {why}')


if __name__ == '__main__':
    main()
