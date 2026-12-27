"""Package the platform only. Plugins are installed separately by the manager."""
import argparse, os, pathlib, plistlib, shutil, subprocess, tempfile, tomllib, zipfile
ROOT=pathlib.Path(__file__).resolve().parents[1]

def package(args):
    version=tomllib.loads((ROOT/'app/Cargo.toml').read_text())['package']['version']
    binary=args.binary.resolve(); out=args.out.resolve(); out.mkdir(parents=True,exist_ok=True)
    exe='buddy.exe' if 'windows' in args.target else 'buddy'
    with zipfile.ZipFile(out/f'buddy-{version}-{args.target}.zip','w',zipfile.ZIP_DEFLATED) as z:
        z.write(binary,exe);z.write(ROOT/'README.md','README.md')
    if 'windows' in args.target:
        iscc=shutil.which('ISCC') or r'C:\Program Files (x86)\Inno Setup 6\ISCC.exe'
        subprocess.run([iscc,f'/DVersion={version}',f'/DBinary={binary}',f'/DOutputDir={out}',str(ROOT/'packaging/host/Buddy.iss')],check=True)
    if 'apple-darwin' in args.target:
        with tempfile.TemporaryDirectory() as work:
            folder=pathlib.Path(work);app=folder/'Buddy.app/Contents';macos=app/'MacOS';macos.mkdir(parents=True);shutil.copy2(binary,macos/'buddy');(macos/'buddy').chmod(0o755)
            (app/'Info.plist').write_bytes(plistlib.dumps({'CFBundleExecutable':'buddy','CFBundleIdentifier':'io.dk2b.Buddy','CFBundleName':'Buddy','CFBundlePackageType':'APPL','CFBundleShortVersionString':version,'CFBundleVersion':version,'NSHighResolutionCapable':True}))
            agents=app/'Library'/'LaunchAgents'
            agents.mkdir(parents=True)
            label='io.dk2b.Buddy.network'
            (agents/(label+'.plist')).write_bytes(plistlib.dumps({
                'Label':label,'BundleProgram':'Contents/MacOS/buddy',
                'ProgramArguments':['buddy','--network'],'RunAtLoad':True,
                'KeepAlive':{'SuccessfulExit':False},'ProcessType':'Background',
            }))
            subprocess.run(['codesign','--force','--sign',os.environ.get('BUDDY_SIGN_IDENTITY','-'),str(app.parent)],check=True)
            subprocess.run(['codesign','--verify','--strict',str(app.parent)],check=True)
            (folder/'Applications').symlink_to('/Applications');subprocess.run(['hdiutil','create','-volname','Buddy','-srcfolder',str(folder),'-ov','-format','UDZO',str(out/f'buddy-{version}-{args.target}.dmg')],check=True)
    if 'linux' in args.target:
        with tempfile.TemporaryDirectory() as work:
            folder=pathlib.Path(work);shutil.copy2(binary,folder/'buddy');shutil.copy2(ROOT/'packaging/host/buddy.desktop',folder/'buddy.desktop');shutil.copy2(ROOT/'site/favicon.svg',folder/'buddy.svg')
            pkgver=version.replace('-', '').replace('+','.')
            (folder/'PKGBUILD').write_text((ROOT/'packaging/host/PKGBUILD').read_text().replace('pkgver=0.1.0',f'pkgver={pkgver}'))
            subprocess.run(['docker','run','--rm','-v',f'{folder}:/input:ro','-v',f'{out}:/out','archlinux:base-devel','bash','-ec','useradd -m builder; cp -r /input/. /home/builder/; chown -R builder:builder /home/builder; su builder -c "cd && makepkg --nodeps --noconfirm"; cp /home/builder/*.pkg.tar.zst /out/'],check=True)

if __name__=='__main__':
    p=argparse.ArgumentParser();p.add_argument('--target',required=True);p.add_argument('--binary',type=pathlib.Path,required=True);p.add_argument('--out',type=pathlib.Path,required=True);package(p.parse_args())
