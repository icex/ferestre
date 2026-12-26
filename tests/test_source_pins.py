#!/usr/bin/env python3
"""Source provenance and refusal checks; all fixtures are local Git repositories."""
import copy
import hashlib
import importlib.util
import json
from pathlib import Path
import re
import subprocess
import tempfile
import unittest
ROOT=Path(__file__).resolve().parents[1]
spec=importlib.util.spec_from_file_location('source_pins', ROOT/'scripts/source-pins.py')
pins_module=importlib.util.module_from_spec(spec);spec.loader.exec_module(pins_module)

class SourcePinsTests(unittest.TestCase):
    def test_lock_requires_complete_commit_hashes_icex_forks_and_safe_paths(self):
        original=json.loads((ROOT/'sources.lock.json').read_text())
        for change in ('branch','url','path','missing'):
            with self.subTest(change=change),tempfile.TemporaryDirectory() as tmp:
                data=copy.deepcopy(original)
                if change=='branch':data['components']['wine']['commit']='main'
                if change=='url':data['components']['wine']['repository']='https://evil.invalid/wine.git'
                if change=='path':data['components']['wine']['modified_paths']=['../outside']
                if change=='missing':del data['components']['wine']
                path=Path(tmp)/'lock.json';path.write_text(json.dumps(data))
                with self.assertRaises(ValueError):pins_module.load(path)
    def test_packages_pin_an_exact_commit_and_version(self):
        pkgs=pins_module.load_packages()
        self.assertEqual(pkgs['dlssnr-amd']['commit'],'9503f6b180df45305b38fbd21cd9f705164f2ab1')
        self.assertEqual(pkgs['dlssnr-amd']['version'],'0.0.9')
        original=json.loads((ROOT/'sources.lock.json').read_text())
        for change in ('branch','version','url','extra','missing'):
            with self.subTest(change=change),tempfile.TemporaryDirectory() as tmp:
                data=copy.deepcopy(original)
                if change=='branch':data['packages']['dlssnr-amd']['commit']='main'
                if change=='version':data['packages']['dlssnr-amd']['version']='latest'
                if change=='url':data['packages']['dlssnr-amd']['repository']='http://x/y.git'
                if change=='extra':data['packages']['other']=dict(data['packages']['dlssnr-amd'])
                if change=='missing':del data['packages']
                path=Path(tmp)/'lock.json';path.write_text(json.dumps(data))
                with self.assertRaises(ValueError):pins_module.load_packages(path)
    def test_a_package_has_a_number_of_its_own_and_pinned_hosts(self):
        original=json.loads((ROOT/'sources.lock.json').read_text())
        def package(data):return data['packages']['dlssnr-amd']
        def optiscaler(data):return package(data)['hosts']['optiscaler']
        def reshade(data):return package(data)['hosts']['reshade']
        def load(change):
            data=copy.deepcopy(original);change(data)
            with tempfile.TemporaryDirectory() as tmp:
                path=Path(tmp)/'lock.json';path.write_text(json.dumps(data))
                return pins_module.load_packages(path)['dlssnr-amd']
        # Upstream's own number, or that and one more.
        self.assertEqual(load(lambda d:package(d).update(package_version='0.0.9'))['package_version'],'0.0.9')
        for name,change in {
            'number of another upstream version':lambda d:package(d).update(package_version='0.0.8.1'),
            'number with two more parts':lambda d:package(d).update(package_version='0.0.9.1.2'),
            'no number':lambda d:package(d).pop('package_version'),
            'no hosts':lambda d:package(d).pop('hosts'),
            'a host missing':lambda d:package(d)['hosts'].pop('reshade'),
            'a host too many':lambda d:package(d)['hosts'].update(other=dict(reshade(d))),
            'no checksum of its own licence':lambda d:package(d).pop('license_sha256'),
            'half a checksum of its own licence':lambda d:package(d).update(license_sha256='ab12'),
            'half a checksum':lambda d:reshade(d).update(sha256='ab12'),
            'no checksum of the licence':lambda d:reshade(d).pop('license_sha256'),
            'a branch':lambda d:reshade(d).update(commit='main'),
            'the source somewhere else':lambda d:reshade(d).update(repository='https://example.invalid/reshade.git'),
            'a licence outside the repository':lambda d:reshade(d).update(license='../LICENSE.md'),
            'no encryption':lambda d:reshade(d).update(url=reshade(d)['url'].replace('https','http')),
            'the download of another version':lambda d:reshade(d).update(version='6.9.0'),
            'whichever is the latest':lambda d:reshade(d).update(version='latest',url='https://reshade.me/latest'),
            'a nightly from another commit':lambda d:optiscaler(d).update(commit='a'*40),
        }.items():
            with self.subTest(change=name),self.assertRaises(ValueError):load(change)
    def test_no_text_names_another_version_than_the_lock(self):
        pin=pins_module.load_packages()['dlssnr-amd'];optiscaler=pin['hosts']['optiscaler'];reshade=pin['hosts']['reshade']
        # What an old release or plan was about stays as it was written.
        tracked=subprocess.check_output(['git','-C',str(ROOT),'ls-files','NOTICE','*.md','*.yml','*.sh'],text=True).splitlines()
        texts={name:' '.join((ROOT/name).read_text().split()) for name in tracked
               if not name.startswith(('docs/RELEASE-','docs/superpowers/'))}
        neural=texts.pop('docs/NEURAL-RENDERING.md')
        for name,text in {**texts,'docs/NEURAL-RENDERING.md':neural}.items():
            with self.subTest(text=name):
                self.assertLessEqual(set(re.findall(r'nightly-\d{8}',text)),{optiscaler['version']})
                self.assertLessEqual(set(re.findall(r'ReShade (\d+(?:\.\d+)+)',text)),{reshade['version']})
        for name,text in texts.items():
            with self.subTest(tag_in=name):
                self.assertLessEqual(set(re.findall(r'dlssnr-(\d+(?:\.\d+)+)',text)),{pin['package_version']})
        for said in (optiscaler['version'],optiscaler['commit'],reshade['version'],reshade['commit']):
            self.assertIn(said,texts['NOTICE'])
        for patch in (ROOT/'scripts/dlssnr-patches').iterdir():self.assertIn(patch.name,texts['NOTICE'])
        self.assertIn('Package '+pin['package_version']+' holds DLSSNR-AMD '+pin['version']+' ',neural)
        for said in ('OptiScaler '+optiscaler['version'],'ReShade '+reshade['version']):self.assertIn(said,neural)
        # The release a Ferestre built from this tree downloads, which can be an older one.
        launcher=(ROOT/'crates/ferestre-core/src/neural/package.rs').read_text()
        downloads=re.search(r'PINNED_VERSION: &str = "([^"]+)"',launcher)[1]
        self.assertEqual(set(re.findall(r'dlssnr-(\d+(?:\.\d+)+)',neural)),{downloads})
    def test_components_still_require_exactly_the_six_forks(self):
        self.assertEqual(set(pins_module.load()),pins_module.NAMES)
    def test_the_package_command_prints_one_field(self):
        def ask(*args):return subprocess.run(['python3','scripts/source-pins.py',*args],cwd=ROOT,capture_output=True,text=True)
        self.assertEqual(ask('package','dlssnr-amd','commit').stdout.strip(),'9503f6b180df45305b38fbd21cd9f705164f2ab1')
        pin=pins_module.load_packages()['dlssnr-amd'];reshade=pin['hosts']['reshade']
        self.assertEqual(ask('package','dlssnr-amd','package_version').stdout.strip(),pin['package_version'])
        self.assertEqual(ask('package','dlssnr-amd','reshade.url').stdout.strip(),reshade['url'])
        # The licence of the very source that was built.
        self.assertEqual(ask('package','dlssnr-amd','reshade.license_url').stdout.strip(),
                         'https://raw.githubusercontent.com/crosire/reshade/'+reshade['commit']+'/LICENSE.md')
        for args in (('package','dlssnr-amd','hosts'),('package','dlssnr-amd'),('package','wine','commit'),('get','wine','version')):
            with self.subTest(args=args):self.assertEqual(ask(*args).returncode,2)
    def test_a_wrong_checkout_or_nested_gitlink_is_refused(self):
        with tempfile.TemporaryDirectory() as tmp:
            repo=Path(tmp)
            def git(*args):return subprocess.check_output(['git','-C',str(repo),*args],text=True).strip()
            git('init','--quiet');git('config','user.name','Test');git('config','user.email','test@example.invalid')
            (repo/'.gitmodules').write_text('[submodule "wine"]\npath = wine\nurl = https://github.com/icex/wine.git\n[submodule "vkd3d-proton"]\npath = vkd3d-proton\nurl = https://github.com/icex/vkd3d-proton.git\n[submodule "dxvk"]\npath = dxvk\nurl = https://github.com/icex/dxvk.git\n')
            git('add','.gitmodules')
            git('update-index','--add','--cacheinfo','160000,'+'a'*40+',wine')
            git('update-index','--add','--cacheinfo','160000,'+'b'*40+',vkd3d-proton')
            git('update-index','--add','--cacheinfo','160000,'+'e'*40+',dxvk')
            git('commit','--quiet','-m','fixture')
            pins=pins_module.load();pins=copy.deepcopy(pins)
            pins['proton']['commit']=git('rev-parse','HEAD');pins['wine']['commit']='a'*40;pins['vkd3d-proton']['commit']='b'*40;pins['dxvk']['commit']='e'*40
            pins_module.verify_graph(pins,{'proton':repo})
            pins['dxvk']['repository']='https://github.com/icex/other.git'
            with self.assertRaisesRegex(ValueError,'dxvk repository'):pins_module.verify_graph(pins,{'proton':repo})
            pins['dxvk']['repository']='https://github.com/icex/dxvk.git'
            pins['wine']['commit']='c'*40
            with self.assertRaisesRegex(ValueError,'gitlink'):pins_module.verify_graph(pins,{'proton':repo})
            pins['proton']['commit']='d'*40
            with self.assertRaisesRegex(ValueError,'checkout'):pins_module.verify_graph(pins,{'proton':repo})
    def test_modified_tracked_sources_are_refused(self):
        with tempfile.TemporaryDirectory() as tmp:
            repo=Path(tmp)
            def git(*args):return subprocess.check_output(['git','-C',str(repo),*args],text=True).strip()
            git('init','--quiet');git('config','user.name','Test');git('config','user.email','test@example.invalid')
            source=repo/'source.c';source.write_text('original')
            git('add','source.c');git('commit','--quiet','-m','fixture')
            pins=copy.deepcopy(pins_module.load());pins['xodus']['commit']=git('rev-parse','HEAD')
            pins_module.verify_graph(pins,{'xodus':repo},require_clean=True)
            source.write_text('modified')
            with self.assertRaisesRegex(ValueError,'uncommitted'):
                pins_module.verify_graph(pins,{'xodus':repo},require_clean=True)
            git('add','source.c')
            with self.assertRaisesRegex(ValueError,'uncommitted'):
                pins_module.verify_graph(pins,{'xodus':repo},require_clean=True)
    def test_launcher_repository_must_match_the_lock(self):
        with tempfile.TemporaryDirectory() as tmp:
            repo=Path(tmp)
            def git(*args):return subprocess.check_output(['git','-C',str(repo),*args],text=True).strip()
            git('init','--quiet');pins=pins_module.load()
            for name,path in [('xodus','third_party/xodus-cli'),('proton','third_party/xodus-proton')]:
                git('update-index','--add','--cacheinfo','160000,'+pins[name]['commit']+','+path)
                git('config','-f','.gitmodules','submodule.'+path+'.url',pins[name]['repository'])
            pins_module.verify_launcher(pins,repo)
            git('config','-f','.gitmodules','submodule.third_party/xodus-cli.url','https://example.invalid/other.git')
            with self.assertRaisesRegex(ValueError,'repository'):
                pins_module.verify_launcher(pins,repo)
    def test_aur_and_source_lock_pin_the_same_client(self):
        pins=pins_module.load()
        recipe=(ROOT/'packaging/aur/ferestre-client/PKGBUILD').read_text()
        commit=re.search(r'^_commit=([0-9a-f]{40})$',recipe,re.M)[1]
        self.assertEqual(commit,pins['xodus']['commit'])
        info=(ROOT/'packaging/aur/ferestre-client/.SRCINFO').read_text()
        self.assertIn('https://github.com/icex/xodus.git#commit='+commit,info)
        self.assertNotIn('.patch',info)
        # Named as beside the client in the AppImage and the archive.
        for name in ('LICENSE','SOURCE'):self.assertIn('"$pkgdir/usr/share/licenses/$pkgname/'+name+'"',recipe)
    def test_the_clients_source_is_the_commit_it_was_built_from(self):
        with tempfile.TemporaryDirectory() as tmp:
            outer=Path(tmp);checkout=outer/'client';programs=outer/'programs'
            checkout.mkdir();programs.mkdir()
            for name in ('xodus-cli','xodus-service'):(programs/name).write_text(name)
            (checkout/'LICENSE').write_text('the licence')
            def git(repo,*args):return subprocess.check_output(['git','-C',str(repo),'-c','user.name=Test','-c','user.email=test@example.invalid','-c','commit.gpgsign=false',*args],text=True).strip()
            def write(*commit):return subprocess.run([str(ROOT/'packaging/client-source.sh'),str(checkout),str(programs),*commit],capture_output=True,text=True)
            def source():return (programs/'SOURCE').read_text().splitlines()[:2]
            repository='Repository: https://github.com/icex/xodus'
            # A submodule that is not checked out: git would answer for the repository around it.
            git(outer,'init','--quiet');git(outer,'add','.');git(outer,'commit','--quiet','-m','outer')
            self.assertNotEqual(write().returncode,0);self.assertFalse((programs/'SOURCE').exists())
            self.assertEqual(write('a'*40).returncode,0);self.assertEqual(source(),[repository,'Commit: '+'a'*40])
            git(checkout,'init','--quiet');git(checkout,'add','.');git(checkout,'commit','--quiet','-m','client')
            commit=git(checkout,'rev-parse','HEAD')
            # SOURCE names the commit, also when it has a tag.
            git(checkout,'tag','-a','-m','a release','v1')
            for text,expected in (('the licence',commit),('changed',commit+'-dirty')):
                with self.subTest(expected=expected):
                    (checkout/'LICENSE').write_text(text);result=write();self.assertEqual(result.returncode,0)
                    self.assertEqual('uncommitted changes' in result.stderr,expected.endswith('-dirty'),result.stderr)
                    self.assertEqual((programs/'LICENSE').read_text(),text)
                    self.assertEqual(source(),[repository,'Commit: '+expected])
    def test_the_patches_carry_the_licence_of_what_they_change(self):
        licence=(ROOT/'scripts/dlssnr-patches/DLSSNR-AMD-LICENSE.txt').read_bytes()
        self.assertEqual(hashlib.sha256(licence).hexdigest(),pins_module.load_packages()['dlssnr-amd']['license_sha256'])
    def test_build_paths_use_fork_sources_without_patch_application(self):
        for name in ('.github/workflows/runtime.yml','.github/workflows/release.yml','.github/workflows/rust.yml','scripts/install-xodus-proton.sh','packaging/aur/ferestre-client/PKGBUILD'):
            text='\n'.join(line for line in (ROOT/name).read_text().splitlines() if not line.lstrip().startswith('#'))
            self.assertNotRegex(text,r'\bgit\s+(?:-C\s+\S+\s+)?apply\b|\bpatch\s+-p\d')
        self.assertFalse((ROOT/'patches').exists(),'component fixes belong in the forks')
        for name in ('packaging/appimage/build-appimage.sh','.github/workflows/release.yml','packaging/aur/ferestre-git/PKGBUILD'):
            self.assertIn('sources.lock.json',(ROOT/name).read_text())

if __name__=='__main__':unittest.main()
