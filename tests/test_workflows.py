#!/usr/bin/env python3
"""What the CI and release workflows must keep true.

The release workflows hold a token that can rewrite releases and, on a tag, the
key that signs them. Most of what keeps those safe is a line of YAML that is
easy to drop in an unrelated edit, so it is checked here rather than trusted to
review. Static: nothing is run and nothing is fetched.
"""
from pathlib import Path
import re
import subprocess
import unittest

import yaml

REPO = Path(__file__).resolve().parents[1]
WORKFLOWS = sorted((REPO / '.github/workflows').glob('*.yml'))
PINNED = re.compile(r'^[\w.-]+/[\w.-]+(/[\w./-]+)?@[0-9a-f]{40}$')
# A workflow_dispatch run started on a tag ref has ref_type 'tag' as well, so
# signing and publishing ask for the push event too.
TAG_PUSH = "github.event_name == 'push' && github.ref_type == 'tag'"
NOT_TAG_PUSH = "github.event_name != 'push' || github.ref_type != 'tag'"
# The runtime's publish job: when main's build is promoted, `build` is skipped,
# and a job downstream of a skipped one is skipped too unless its condition
# carries a status function -- so it checks the results itself.
RUNTIME_PUBLISH = ("always() && needs.plan.result == 'success' && needs.package.result == 'success' && "
                   + TAG_PUSH)


def load(path):
    return yaml.safe_load(path.read_text())


def jobs():
    for path in WORKFLOWS:
        for name, job in (load(path).get('jobs') or {}).items():
            yield path.name, name, job


def runs(job):
    """Each step's shell text, with backslash continuations joined."""
    for step in job.get('steps', []):
        if 'run' in step:
            yield re.sub(r'\\\n\s*', ' ', step['run'])


def can_write(job, workflow):
    perms = job.get('permissions', workflow.get('permissions', {}))
    if isinstance(perms, str):
        return perms == 'write-all'
    return any(v == 'write' for v in (perms or {}).values())


class WorkflowTests(unittest.TestCase):
    def test_every_workflow_defaults_to_a_read_only_token(self):
        for path in WORKFLOWS:
            self.assertEqual(load(path).get('permissions'), {'contents': 'read'}, path.name)

    def test_actions_are_pinned_to_commits(self):
        for wf, name, job in jobs():
            for step in job.get('steps', []):
                uses = step.get('uses')
                if uses and not uses.startswith('./'):
                    self.assertRegex(uses, PINNED, f'{wf}/{name}: {uses} can be moved')

    def test_checkouts_do_not_keep_the_token(self):
        for wf, name, job in jobs():
            for step in job.get('steps', []):
                if str(step.get('uses', '')).startswith('actions/checkout@'):
                    self.assertIs(step.get('with', {}).get('persist-credentials'), False,
                                  f'{wf}/{name} leaves the token in .git/config')

    def test_jobs_that_can_write_build_nothing(self):
        building = re.compile(r'\b(cargo|make|configure\.sh|build-appimage\.sh|rustup)\b')
        for path in WORKFLOWS:
            workflow = load(path)
            for name, job in workflow.get('jobs', {}).items():
                if not can_write(job, workflow):
                    continue
                for text in runs(job):
                    self.assertNotRegex(text, building, f'{path.name}/{name}')
                for step in job.get('steps', []):
                    uses = str(step.get('uses', ''))
                    self.assertTrue(uses == '' or uses.startswith(
                        ('actions/checkout@', 'actions/download-artifact@')),
                        f'{path.name}/{name} runs {uses} with a write token')

    def test_only_a_tag_push_signs_or_publishes(self):
        for path in (REPO / '.github/workflows/release.yml',
                     REPO / '.github/workflows/runtime.yml',
                     REPO / '.github/workflows/dlssnr.yml'):
            text = path.read_text()
            conditions = [c for c in re.findall(r'^\s*if: (.*)$', text, re.M)
                          if 'ref_type' in c]
            self.assertIn(TAG_PUSH, conditions, path.name)
            allowed = (TAG_PUSH, NOT_TAG_PUSH)
            if path.name == 'runtime.yml':
                allowed += (RUNTIME_PUBLISH,)
            for cond in conditions:
                self.assertIn(cond, allowed, path.name)

    def test_a_tagged_runtime_builds_the_pinned_proton(self):
        job = load(REPO / '.github/workflows/runtime.yml')['jobs']['plan']
        step = next(s for s in job['steps'] if s.get('id') == 'ref')
        self.assertIn('PINNED_REF=$(python3 scripts/source-pins.py get proton commit)', step['run'])
        run = step['run']
        self.assertIn('ref=$PINNED_REF', run)
        self.assertIn('[ "$GITHUB_EVENT_NAME" = workflow_dispatch ]', run)
        self.assertIn('[ "$GITHUB_REF_TYPE" != tag ]', run)
        self.assertNotIn('${{', run)

    def test_the_signing_key_reaches_only_the_publishing_jobs(self):
        for path in WORKFLOWS:
            workflow = load(path)
            for name, job in workflow.get('jobs', {}).items():
                if 'secrets.MINISIGN' in yaml.safe_dump(job):
                    self.assertTrue(can_write(job, workflow), f'{path.name}/{name}')
                    # After the job that made the artefacts: build, or for the
                    # runtime, package (which checks a promoted main build).
                    self.assertIn(job.get('needs'), ('build', ['plan', 'package']),
                                  f'{path.name}/{name}')
                    # Environment secrets, so the environment's tag rule and
                    # required reviewer gate every job that can read them.
                    self.assertEqual(job.get('environment'), 'release', f'{path.name}/{name}')
                    self.assertEqual(job.get('if'),
                                     RUNTIME_PUBLISH if path.name == 'runtime.yml' else TAG_PUSH,
                                     f'{path.name}/{name}')
                    for step in job.get('steps', []):
                        if 'secrets.MINISIGN' in yaml.safe_dump(step):
                            self.assertEqual(step.get('if'), TAG_PUSH,
                                             f'{path.name}/{name}/{step.get("name")}')

    def test_releases_are_signed_before_they_are_published(self):
        for wf in ('release.yml', 'runtime.yml', 'dlssnr.yml'):
            workflow = load(REPO / '.github/workflows' / wf)
            publishing = [(n, j) for n, j in workflow['jobs'].items()
                          if any('gh release create' in t for t in runs(j))]
            self.assertEqual([n for n, _ in publishing], ['publish'], wf)
            job = publishing[0][1]
            self.assertEqual(job.get('if'), RUNTIME_PUBLISH if wf == 'runtime.yml' else TAG_PUSH, wf)
            texts = list(runs(job))
            sign = next(i for i, t in enumerate(texts) if 'packaging/sign-release.sh out' in t)
            publish = next(i for i, t in enumerate(texts) if 'gh release create' in t)
            self.assertLess(sign, publish, wf)
            self.assertIn('out/*', texts[publish], wf)
            self.assertFalse(can_write(workflow['jobs']['build'], workflow), wf)

    def test_signatures_carry_the_tags_version_and_manual_runs_say_they_are_unsigned(self):
        for wf, prefix in (('release.yml', 'v'), ('runtime.yml', 'runtime-'),
                           ('dlssnr.yml', 'dlssnr-')):
            workflow = load(REPO / '.github/workflows' / wf)
            sign = next(t for t in runs(workflow['jobs']['publish'])
                        if 'packaging/sign-release.sh out' in t)
            self.assertIn(f'tag_version=${{GITHUB_REF_NAME#{prefix}}}', sign, wf)
            self.assertIn('packaging/sign-release.sh out "$tag_version"', sign, wf)
            # The runtime's tarball is made in `package`, from this run's
            # build or a promoted main build.
            maker = 'package' if wf == 'runtime.yml' else 'build'
            unsigned = [s for s in workflow['jobs'][maker]['steps']
                        if s.get('name') == 'Unsigned build']
            self.assertEqual(len(unsigned), 1, wf)
            self.assertEqual(unsigned[0].get('if'), NOT_TAG_PUSH, wf)
            self.assertIn('UNSIGNED', unsigned[0]['run'], wf)
            self.assertIn('GITHUB_STEP_SUMMARY', unsigned[0]['run'], wf)

    def test_the_dlssnr_package_is_built_from_the_lock_and_never_becomes_latest(self):
        workflow = load(REPO / '.github/workflows/dlssnr.yml')
        text = '\n'.join(runs(workflow['jobs']['build']))
        self.assertIn('scripts/build-dlssnr.sh out', text)
        self.assertIn('version=$(python3 scripts/source-pins.py package dlssnr-amd package_version)', text)
        self.assertIn('The tag must be on main',
                      [s.get('name') for s in workflow['jobs']['build']['steps']])
        self.assertNotIn('${{', text)
        publish = next(t for t in runs(workflow['jobs']['publish']) if 'gh release create' in t)
        # The README's "latest release" link must keep pointing at the AppImage.
        self.assertIn('--latest=false', publish)
        # The notes name what is inside from the build's own list.
        self.assertIn('out/SOURCES.txt)', publish)

    def test_a_runtime_has_the_bars_drivers_and_never_becomes_latest(self):
        jobs = load(REPO / '.github/workflows/runtime.yml')['jobs']
        manifest = next(t for t in runs(jobs['package']) if 'write-capabilities.sh' in t)
        self.assertIn('for name in graphics.native-wayland input.bar-suppress; do', manifest)
        publish = next(t for t in runs(jobs['publish']) if 'gh release create' in t)
        self.assertRegex(publish, r'gh release create \S+ out/\* +--latest=false ')

    def test_the_dlssnr_build_sums_every_file_it_writes(self):
        text = (REPO / 'scripts/build-dlssnr.sh').read_text()
        sums = [i for i, l in enumerate(text.splitlines()) if 'SHA256SUMS' in l and 'sha256sum' in l]
        self.assertEqual(len(sums), 1)
        line = text.splitlines()[sums[0]]
        self.assertIn('sha256sum -- *', line)  # every file in the output dir, SOURCES.txt included
        # Nothing is written into the output dir after the sums.
        self.assertNotRegex('\n'.join(text.splitlines()[sums[0] + 1:]), r'>\s*"?\$out')

    def test_the_msrv_job_builds_with_the_declared_rust_version(self):
        declared = re.search(r'^rust-version = "([0-9.]+)"$',
                             (REPO / 'Cargo.toml').read_text(), re.M).group(1)
        job = load(REPO / '.github/workflows/rust.yml')['jobs']['msrv']
        toolchains = [s['with']['toolchain'] for s in job['steps']
                      if str(s.get('uses', '')).startswith('dtolnay/rust-toolchain@')]
        self.assertEqual(toolchains, [declared])
        self.assertTrue(any(f'cargo +{declared} test --locked --workspace' in t
                            for t in runs(job)))
        # A pull request type-checks every target, tests included.
        self.assertTrue(any(f'cargo +{declared} check --locked --workspace --all-targets' in t
                            for t in runs(job)))

    def test_the_chat_is_checked_with_the_rust_version_it_declares(self):
        # Its own workspace, so none of the --workspace calls see it.
        declared = re.search(r'^rust-version = "([0-9.]+)"$',
                             (REPO / 'crates/ferestre-chat/Cargo.toml').read_text(), re.M).group(1)
        self.assertIn(f'rust-version = "{declared}"', (REPO / 'Cargo.toml').read_text())
        workflow = load(REPO / '.github/workflows/rust.yml')
        job = workflow['jobs']['bar']
        toolchains = [s['with']['toolchain'] for s in job['steps']
                      if str(s.get('uses', '')).startswith('dtolnay/rust-toolchain@')]
        self.assertEqual(toolchains, [declared, 'stable'])
        text = '\n'.join(runs(job))
        for call in ('cargo clippy --locked --all-targets -- -D warnings', 'cargo test --locked',
                     f'cargo +{declared} check --locked --all-targets'):
            self.assertIn(call, text)
        self.assertIn('cargo fmt --manifest-path crates/ferestre-chat/Cargo.toml --check',
                      '\n'.join(runs(workflow['jobs']['preflight'])))

    def test_a_release_carries_all_of_the_in_game_bar(self):
        jobs = load(REPO / '.github/workflows/release.yml')['jobs']
        parts = ['target/release/ferestre-overlay',
                 'crates/ferestre-chat/target/release/ferestre-chat',
                 'crates/ferestre-chat/target/release/ferestre-chat-view',
                 'build/bar-layer', 'build/layer-shell']
        uploaded = []
        for name in ('launcher', 'bar'):
            upload = next(s for s in jobs[name]['steps']
                          if str(s.get('uses', '')).startswith('actions/upload-artifact@'))
            self.assertEqual(upload['with']['if-no-files-found'], 'error', name)
            uploaded += upload['with']['path'].split()
        for part in parts:
            self.assertIn(part, uploaded)
        bar = '\n'.join(runs(jobs['bar']))
        self.assertIn('cargo test --locked --manifest-path crates/ferestre-chat/Cargo.toml', bar)
        self.assertIn('native/bar-layer/build.sh build/bar-layer', bar)
        self.assertIn('packaging/layer-shell/build.sh build/layer-shell', bar)
        # 32-bit games too, and never the chat with what only its tests have.
        layer = next(s for s in jobs['bar']['steps'] if 'bar-layer' in s.get('run', ''))
        self.assertEqual(layer['env']['BAR_LAYER_32'], '1')
        for path in [*WORKFLOWS, REPO / 'packaging/preview/build-preview.sh',
                     REPO / 'packaging/aur/ferestre-git/PKGBUILD']:
            self.assertNotRegex(path.read_text(), r'--all-features|--features[ =]\S*(pretend|second-site)',
                                path.name)

        stage = next(s['run'] for s in jobs['build']['steps']
                     if s.get('name') == 'Stage the tree')
        for text in ('"$root/usr/bin/ferestre-overlay"', 'for program in ferestre-chat ferestre-chat-view',
                     '"$root/usr/bin/ferestre-room"',
                     'cp -r build/bar-layer build/layer-shell build/criu "$root/usr/lib/ferestre/"'):
            self.assertIn(text, stage)
        # Named, so that a missing part fails the release and is not left out.
        image = next(s for s in jobs['build']['steps'] if s.get('name') == 'AppImage')
        self.assertEqual({k: v for k, v in image['env'].items() if k.startswith('FERESTRE_')}, {
            'FERESTRE_OVERLAY_BIN': parts[0], 'FERESTRE_CHAT_BIN': parts[1],
            'FERESTRE_BAR_LAYER_DIR': parts[3], 'FERESTRE_LAYER_SHELL_DIR': parts[4],
            'FERESTRE_ROOM_BIN': 'target/release/ferestre-room', 'FERESTRE_CRIU_DIR': 'build/criu'})

    def test_a_release_carries_the_licence_and_the_source_of_the_client(self):
        jobs = load(REPO / '.github/workflows/release.yml')['jobs']
        folder = 'third_party/xodus-cli/target/release'
        client = '\n'.join(runs(jobs['client']))
        order = [client.index(text) for text in (
            'source-pins.py verify xodus', 'cargo build --locked',
            f'packaging/client-source.sh third_party/xodus-cli {folder}')]
        self.assertEqual(order, sorted(order))
        upload = next(s for s in jobs['client']['steps']
                      if str(s.get('uses', '')).startswith('actions/upload-artifact@'))
        self.assertEqual(upload['with']['path'].split(),
                         [f'{folder}/{name}' for name in ('xodus-cli', 'xodus-service', 'LICENSE', 'SOURCE')])
        preview = (REPO / 'packaging/preview/build-preview.sh').read_text()
        self.assertIn('packaging/client-source.sh ../client "$WORK/build/client/release" "$1"\' - "$(commit_of client)"\n', preview)

        # In the archive, or no archive: the step stops without them.
        stage = next(s['run'] for s in jobs['build']['steps'] if s.get('name') == 'Stage the tree')
        self.assertRegex(stage, re.escape(f'install -m644 {folder}/{{LICENSE,SOURCE}} "$root/usr/lib/ferestre/client/"')
                         + r' \|\| \{\n.*packaging/client-source\.sh.*\n *exit 1\n')

    def test_releases_never_build_in_the_persistent_ci_directory(self):
        # Self-hosted CI jobs build in a directory that outlives the job and
        # that pull requests write to. A signed release must keep building in
        # a clean checkout from main's sources.
        for wf in ('release.yml', 'runtime.yml'):
            text = (REPO / '.github/workflows' / wf).read_text()
            for marker in ('ci-target-dir', 'ferestre-ci', 'CARGO_TARGET_DIR'):
                self.assertNotIn(marker, text, wf)
            # A runner shares its work directory between workflows, so the
            # `target` symlink a CI job left there is still in the checkout
            # when a release runs on that runner. checkout's clean step (the
            # default) removes it; a release must never turn that off.
            for _, job in load(REPO / '.github/workflows' / wf)['jobs'].items():
                for step in job.get('steps', []):
                    if str(step.get('uses', '')).startswith('actions/checkout@'):
                        self.assertNotIn('clean', step.get('with', {}), wf)

    def test_ci_uses_the_persistent_directory_or_the_cache_never_both(self):
        workflow = load(REPO / '.github/workflows/rust.yml')
        for name, job in workflow['jobs'].items():
            steps = job['steps']
            persistent = [s for s in steps if 'ci-target-dir.sh' in s.get('run', '')]
            cached = [s for s in steps if str(s.get('uses', '')).startswith('Swatinem/rust-cache@')]
            for step in cached:
                self.assertEqual(step['with'].get('save-if'),
                                 "${{ github.ref == 'refs/heads/main' }}", name)
            if name == 'test':
                # The one job that may run self-hosted (FERESTRE_RUNNER_LABELS).
                self.assertEqual(len(persistent), 1, name)
                self.assertEqual(len(cached), 1, name)
                self.assertEqual(persistent[0].get('if'), "runner.environment == 'self-hosted'", name)
                self.assertEqual(cached[0].get('if'), "runner.environment != 'self-hosted'", name)
            else:
                self.assertEqual(job['runs-on'], 'ubuntu-24.04', name)
                self.assertEqual(persistent, [], name)

    def test_only_the_test_job_takes_a_self_hosted_slot(self):
        for path in WORKFLOWS:
            for name, job in load(path)['jobs'].items():
                if path.name == 'rust.yml' and name == 'test':
                    self.assertIn('vars.FERESTRE_RUNNER_LABELS', job['runs-on'])
                    continue
                self.assertEqual(job['runs-on'], 'ubuntu-24.04', f'{path.name}/{name}')

    def test_no_ci_job_can_cancel_or_write(self):
        # A pull request run gets nothing but a read-only token.
        workflow = load(REPO / '.github/workflows/rust.yml')
        for name, job in workflow['jobs'].items():
            self.assertFalse(can_write(job, workflow), name)

    def test_the_gui_shards_cover_every_gui_test(self):
        workflow = load(REPO / '.github/workflows/rust.yml')
        gui = workflow['jobs']['gui']
        self.assertEqual(gui['strategy']['matrix']['shard'], [1, 2, 3, 4])
        self.assertIs(gui['strategy']['fail-fast'], False)
        self.assertEqual(gui['needs'], 'gui-build')
        self.assertTrue(any('tests/run_gui_ci.py --shard "$SHARD/4"' in t for t in runs(gui)))
        import json
        manifest = json.loads((REPO / 'tests/gui_ci.json').read_text())['tests']
        listed = {t['script'] for t in manifest}
        on_disk = {f'tests/{p.name}' for p in (REPO / 'tests').glob('gui_*.py')}
        self.assertEqual(listed, on_disk)
        # Nothing in the gui jobs still starts a test by hand.
        for name in ('gui-build', 'gui'):
            for text in runs(workflow['jobs'][name]):
                self.assertNotIn('xvfb-run', text, name)

    def test_the_gui_job_installs_what_its_tests_start(self):
        text = ' '.join(runs(load(REPO / '.github/workflows/rust.yml')['jobs']['gui']))
        started = '\n'.join(p.read_text() for p in (REPO / 'tests').glob('gui_*.py'))
        for program in ('xdotool', 'openbox'):
            self.assertRegex(started, f"['\"]{program}['\"]")
            self.assertRegex(text, rf'apt-get install[^\n]*\s{program}\s')

    def test_release_trains_are_never_cancelled(self):
        for wf in ('runtime.yml', 'release.yml', 'dlssnr.yml'):
            concurrency = load(REPO / '.github/workflows' / wf)['concurrency']
            self.assertIs(concurrency['cancel-in-progress'], False, wf)
            # GitHub keeps only the newest waiting run of a group, so a manual
            # run must never share one with a push: it would replace a waiting
            # main build or tag release.
            self.assertIn('${{ github.event_name }}-${{ github.ref }}', concurrency['group'], wf)

    def test_a_runtime_tag_that_promotes_mains_build_still_publishes(self):
        workflow = load(REPO / '.github/workflows/runtime.yml')
        publish = workflow['jobs']['publish']
        self.assertEqual(publish['needs'], ['plan', 'package'])
        self.assertEqual(publish['if'], RUNTIME_PUBLISH)
        package = workflow['jobs']['package']
        self.assertIn('always()', package['if'])
        self.assertIn("needs.build.result == 'skipped'", package['if'])
        # The tag's own lock is fully checked even when nothing is compiled.
        plan = workflow['jobs']['plan']
        verify = next(s for s in plan['steps'] if s.get('name') == "Verify the tag's source lock")
        self.assertEqual(verify['if'], TAG_PUSH)
        self.assertEqual(verify['run'], 'scripts/check-sources.sh --remote')

    def test_package_rebuilds_the_sdk_image_it_checks_in(self):
        # The SDK tag in the manifest names an image only the build runner
        # had; package makes it again from the built Proton commit before the
        # display-mode check runs in it.
        steps = load(REPO / '.github/workflows/runtime.yml')['jobs']['package']['steps']
        names = [s.get('name') for s in steps]
        rebuild = names.index('Rebuild the SDK image the dist was built in')
        self.assertLess(rebuild, names.index("Verify practical resolutions through Wine's display API"))
        run = steps[rebuild]['run']
        self.assertIn('[ "$tag" != "$SDK" ]', run)
        self.assertIn('docker build', run)
        self.assertEqual(steps[rebuild]['env']['PROTON'], '${{ steps.dist.outputs.proton }}')

    def test_the_runtime_cache_is_kept_alive(self):
        workflow = load(REPO / '.github/workflows/runtime-cache-keepalive.yml')
        self.assertIn('schedule', workflow[True])
        steps = workflow['jobs']['touch']['steps']
        self.assertFalse(any('run' in s and 'cargo' in s['run'] for s in steps))
        restore = [s for s in steps if str(s.get('uses', '')).startswith('actions/cache/restore@')]
        self.assertEqual(len(restore), 1)
        self.assertEqual(restore[0]['with']['path'], '/home/runner/.ccache')
        self.assertEqual(restore[0]['with']['restore-keys'].split(), ['runtime-ccache-v3-'])
        self.assertFalse(any(str(s.get('uses', '')).startswith(('actions/cache@', 'actions/cache/save@'))
                             for s in steps))

    def test_a_release_fails_fast_on_a_missing_gate(self):
        workflow = load(REPO / '.github/workflows/release.yml')
        jobs = workflow['jobs']
        names = [s.get('name') for s in jobs['gate']['steps']]
        self.assertIn('The tag must be on main', names)
        self.assertIn('Release notes', names)
        for name in ('test', 'launcher', 'bar', 'client'):
            self.assertEqual(jobs[name]['needs'], 'gate', name)
            self.assertIn(name, jobs['build']['needs'])
        self.assertIn('gate', jobs['build']['needs'])
        self.assertEqual(jobs['build']['outputs']['version'], '${{ needs.gate.outputs.version }}')

    def test_only_main_fills_the_runtime_cache_and_makes_promotable_dists(self):
        job = load(REPO / '.github/workflows/runtime.yml')['jobs']['build']
        main_push = "github.event_name == 'push' && github.ref == 'refs/heads/main'"
        # A fixed path: the cache version includes it, and ccache only hits a
        # build at the same path.
        self.assertEqual(job['env']['CCACHE_DIR'], '/home/runner/.ccache')
        saves = [s for s in job['steps'] if str(s.get('uses', '')).startswith('actions/cache/save@')]
        self.assertEqual(len(saves), 1)
        # Every main build saves, a retry after a failure included: its key
        # carries the run, so it never finds its own partial cache and skips
        # saving the fuller one.
        self.assertEqual(saves[0]['if'], f"always() && {main_push}")
        self.assertEqual(saves[0]['with']['key'], '${{ steps.ccache.outputs.cache-primary-key }}')
        restore = next(s for s in job['steps'] if str(s.get('uses', '')).startswith('actions/cache/restore@'))
        self.assertEqual(restore['with']['key'],
                         'runtime-ccache-v3-${{ needs.plan.outputs.digest }}-${{ github.run_id }}-${{ github.run_attempt }}')
        self.assertEqual(restore['with']['restore-keys'].split(),
                         ['runtime-ccache-v3-${{', 'needs.plan.outputs.digest', '}}-', 'runtime-ccache-v3-'])
        for step in job['steps']:
            self.assertFalse(str(step.get('uses', '')).startswith('actions/cache@'),
                             'a combined restore-and-save cache step would save from any ref')
        upload = next(s for s in job['steps'] if s.get('id') == 'upload')
        self.assertEqual(upload['with']['name'],
                         f"${{{{ ({main_push}) && format('runtime-dist-{{0}}', needs.plan.outputs.digest)"
                         " || format('runtime-dist-run-{0}', github.run_id) }}")
        self.assertIn('scripts/build-runtime.sh', '\n'.join(runs(job)))

    def test_a_tag_promotes_only_a_checked_main_build(self):
        workflow = load(REPO / '.github/workflows/runtime.yml')
        plan = workflow['jobs']['plan']
        find = next(s for s in plan['steps'] if s.get('id') == 'find')
        # Another Proton ref always builds.
        self.assertEqual(find['if'], "steps.ref.outputs.pinned == 'true'")
        self.assertIn('runtime-inputs.py find', find['run'])
        self.assertEqual(plan['permissions'], {'contents': 'read', 'actions': 'read'})
        self.assertIn('The tag must be on main', [s.get('name') for s in plan['steps']])
        self.assertEqual(workflow['jobs']['build']['if'], "needs.plan.outputs.build == 'true'")
        package = workflow['jobs']['package']
        self.assertFalse(can_write(package, workflow))
        text = '\n'.join(runs(package))
        # GitHub's recorded digest, the zip and the manifest are all checked
        # before anything is unpacked from the dist.
        self.assertIn('recorded=$(gh api "repos/$REPO/actions/artifacts/$artifact" --jq .digest)', text)
        self.assertIn('runtime-inputs.py check --zip dl/dist.zip --api-digest "$recorded"', text)
        self.assertIn('ref=refs/heads/main', text)
        self.assertLess(text.index('runtime-inputs.py check'), text.index('tar -x -C tree'))
        self.assertEqual(workflow['jobs']['publish']['needs'], ['plan', 'package'])

    def test_only_pull_request_runs_cancel_one_another(self):
        for wf in ('rust.yml', 'compatibility-matrix.yml'):
            concurrency = load(REPO / '.github/workflows' / wf)['concurrency']
            self.assertEqual(concurrency['cancel-in-progress'],
                             "${{ github.event_name == 'pull_request' }}", wf)
            # Anything but a pull request is a group of one.
            self.assertIn("github.event_name == 'pull_request' &&", concurrency['group'], wf)
            self.assertTrue(concurrency['group'].endswith('|| github.run_id }}'), wf)

    def test_guards_cancel_only_superseded_branch_and_pull_request_runs(self):
        concurrency = load(REPO / '.github/workflows/guards.yml')['concurrency']
        cancellable = ("github.event_name == 'pull_request' || (github.event_name == 'push' && "
                       "github.ref_type == 'branch' && github.ref != 'refs/heads/main')")
        self.assertEqual(concurrency['cancel-in-progress'], f'${{{{ {cancellable} }}}}')
        self.assertIn(f'({cancellable}) &&', concurrency['group'])
        self.assertTrue(concurrency['group'].endswith('|| github.run_id }}'))

    def test_one_required_check_sees_every_ci_job(self):
        workflow = load(REPO / '.github/workflows/rust.yml')
        ok = workflow['jobs']['ci-ok']
        others = set(workflow['jobs']) - {'ci-ok'}
        self.assertEqual(set(ok['needs']), others)
        self.assertEqual(ok['if'], 'always()')
        text = '\n'.join(runs(ok))
        self.assertIn("name in ('preflight', 'test')", text)
        self.assertEqual(ok['steps'][0]['env']['NEEDS'], '${{ toJSON(needs) }}')

    def test_every_listed_script_test_runs_in_ci(self):
        # A test named in the path filter but run by no step can break without
        # anything turning red.
        import fnmatch
        workflow = load(REPO / '.github/workflows/rust.yml')
        texts = [t for job in workflow['jobs'].values() for t in runs(job)]
        whole = '\n'.join(texts)
        discovered = [m.group(1) for m in re.finditer(r"discover -s tests -p '([^']+)'", whole)]
        for event in ('push', 'pull_request'):
            for path in workflow[True][event]['paths']:
                if not re.fullmatch(r'tests/test_[\w-]+\.py', path):
                    continue
                name = path.split('/', 1)[1]
                self.assertTrue(path in whole or any(fnmatch.fnmatch(name, p) for p in discovered),
                                f'{path} is in the path filter but no step runs it')

    def test_pull_requests_never_share_a_build_directory_with_pushes(self):
        test = load(REPO / '.github/workflows/rust.yml')['jobs']['test']
        step = next(s for s in test['steps'] if 'ci-target-dir.sh' in s.get('run', ''))
        self.assertEqual(step['env']['TRUST'],
                         "${{ github.event_name == 'pull_request' && 'pr' || 'push' }}")
        self.assertIn('"ferestre-$TRUST"', step['run'])

    def test_the_test_job_always_runs_and_formatting_is_checked(self):
        workflow = load(REPO / '.github/workflows/rust.yml')
        self.assertNotIn('if', workflow['jobs']['test'])
        self.assertTrue(any('cargo fmt --all --check' in t
                            for t in runs(workflow['jobs']['preflight'])))

    def test_the_published_launcher_must_trust_the_signing_key(self):
        job = load(REPO / '.github/workflows/release.yml')['jobs']['publish']
        self.assertTrue(any('FERESTRE_EXPECT_PUBKEY_IN=' in t and 'usr/bin/ferestre' in t
                            for t in runs(job)))

    def test_every_cargo_call_uses_the_lockfile(self):
        call = re.compile(r'\bcargo\s+(?:\+\S+\s+)?(build|test|clippy|run|fetch|check|install|doc)\b[^\n;&|]*')
        for wf, name, job in jobs():
            for text in runs(job):
                for m in call.finditer(text):
                    self.assertRegex(m.group(0), r'--(locked|frozen)\b', f'{wf}/{name}: {m.group(0)}')

    def test_runtime_and_source_validation_read_the_same_locked_fork(self):
        build = (REPO / 'scripts/build-runtime.sh').read_text()
        self.assertIn('pins get proton commit', build)
        self.assertIn('pins get proton repository', build)
        self.assertIn('pins verify proton --directory "$work/proton"', build)
        for name in ('wine', 'xgameruntime', 'vkd3d-proton'):
            self.assertIn(f'pins verify {name} --directory', build)
        self.assertIn('../configure.sh --enable-ccache --build-name=ferestre', build)
        self.assertNotIn('patch -p1', build)
        self.assertNotIn('patch -p1', (REPO / '.github/workflows/runtime.yml').read_text())
        self.assertIn('source-pins.py', (REPO / 'scripts/check-sources.sh').read_text())

    def test_ci_runs_for_every_script_and_packaging_change(self):
        triggers = load(REPO / '.github/workflows/rust.yml')[True]
        for event in ('push', 'pull_request'):
            for pattern in ('scripts/**', 'packaging/**', 'native/**', 'Cargo.lock',
                            '.github/workflows/**', 'tests/run-frames-layer-tests.py',
                            'tests/*.sh', 'tests/license_token_fixture.py',
                            'tests/test_build_dlssnr.py'):
                self.assertIn(pattern, triggers[event]['paths'], event)

    def test_the_guards_run_on_every_change(self):
        # rust.yml is path-filtered, and a docs- or README-only change is the
        # likeliest place for an old version, so the guard has an unfiltered
        # home.
        workflow = load(REPO / '.github/workflows/guards.yml')
        triggers = workflow[True]
        for event in ('push', 'pull_request'):
            self.assertIn(event, triggers)
            self.assertFalse(triggers[event], f'{event} must not be filtered by path or branch')
        job = workflow['jobs']['pinned-versions']
        self.assertNotIn('if', job)
        self.assertIn('python3 tests/test_source_pins.py', list(runs(job)))
        for step in job['steps']:
            self.assertNotIn('if', step, step.get('name'))

    def test_namespace_tests_cannot_skip_in_ci(self):
        # stop.rs and the image-view tests skip where unprivileged user
        # namespaces are blocked, which a stock Ubuntu runner does until the
        # sysctl is lifted. Every job that runs them lifts it first and makes
        # a skip a failure.
        workflow = load(REPO / '.github/workflows/rust.yml')
        for name in ('test', 'msrv'):
            steps = workflow['jobs'][name]['steps']
            lift = next(i for i, s in enumerate(steps)
                        if s.get('name') == 'Allow unprivileged user namespaces')
            for i, step in enumerate(steps):
                if re.search(r'\bcargo\s+(\+\S+\s+)?test\b', step.get('run', '')):
                    self.assertLess(lift, i, f'{name}/{step.get("name")}')
                    self.assertEqual(step.get('env', {}).get('FERESTRE_REQUIRE_USERNS'), '1',
                                     f'{name}/{step.get("name")}')

    def test_the_pinned_client_fork_tests_run_in_ci(self):
        job = load(REPO / '.github/workflows/rust.yml')['jobs']['sources']
        text = '\n'.join(runs(job))
        for crate in ('-p xodus-service', '-p msixvc', '-p xodus-cli',
                      '--features key-chain-file --test key_chain_file'):
            self.assertIn(crate, text)
        # Without the program the tests would take the stand-in, and pass.
        self.assertRegex(text, r'test -x "\$program"\n *FERESTRE_TEST_XODUS=\$program cargo test --locked '
                               r'-p ferestre-core --lib social::people')


class PackagingTests(unittest.TestCase):
    def test_cargo_lock_is_committed(self):
        ignored = [l.strip() for l in (REPO / '.gitignore').read_text().splitlines()]
        self.assertNotIn('Cargo.lock', ignored)
        if (REPO / '.git').exists():
            tracked = subprocess.run(['git', '-C', str(REPO), 'ls-files', '--error-unmatch',
                                      'Cargo.lock'], capture_output=True)
            self.assertEqual(tracked.returncode, 0, 'Cargo.lock is not tracked')

    def test_the_aur_package_ships_the_window_it_has_a_desktop_entry_for(self):
        pkg = REPO / 'packaging/aur/ferestre-git'
        pkgbuild = (pkg / 'PKGBUILD').read_text()
        self.assertRegex(pkgbuild, r'install -Dm755 target/release/ferestre-gui +"\$pkgdir/usr/bin/ferestre-gui"')
        srcinfo = (pkg / '.SRCINFO').read_text()
        for dep in ('gtk4', 'libadwaita'):
            self.assertIn(f"'{dep}'", pkgbuild)
            self.assertIn(f'\tdepends = {dep}\n', srcinfo)
        desktop = (REPO / 'packaging/appimage/io.github.icex.ferestre.desktop').read_text()
        self.assertIn('TryExec=ferestre-gui', desktop)
        self.assertIn('cargo fetch --locked', pkgbuild)

    def test_the_aur_package_has_every_part_of_the_in_game_bar(self):
        pkg = REPO / 'packaging/aur/ferestre-git'
        pkgbuild = (pkg / 'PKGBUILD').read_text()
        srcinfo = (pkg / '.SRCINFO').read_text()
        for program in ('ferestre-overlay', 'ferestre-chat', 'ferestre-chat-view'):
            self.assertRegex(pkgbuild, rf'install -Dm755 target/release/{program} +'
                                       rf'"\$pkgdir/usr/bin/{program}"')
        self.assertIn('BAR_LAYER_32=1 native/bar-layer/build.sh build/bar-layer', pkgbuild)
        self.assertIn('cp -r build/bar-layer "$pkgdir/usr/lib/ferestre/bar-layer"', pkgbuild)
        for kind, names in (('depends', ('webkit2gtk-4.1', 'gtk3')),
                            ('makedepends', ('vulkan-headers', 'lib32-glibc', 'lib32-gcc-libs'))):
            for name in names:
                self.assertIn(f"'{name}'", pkgbuild)
                self.assertIn(f'\t{kind} = {name}\n', srcinfo)
        # Arch has both layer-shell libraries: packages, not copies.
        self.assertNotIn('layer-shell/build.sh', pkgbuild)
        for name in ('gtk4-layer-shell', 'gtk-layer-shell'):
            described = re.search(rf"^  '({name}: .*)'$", pkgbuild, re.M).group(1)
            self.assertIn(f'\toptdepends = {described}\n', srcinfo)


if __name__ == '__main__':
    unittest.main()
