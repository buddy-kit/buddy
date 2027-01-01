"""Package the platform only. Plugins are installed separately by the manager."""
import argparse, os, pathlib, plistlib, shutil, subprocess, tempfile, tomllib, zipfile
ROOT=pathlib.Path(__file__).resolve().parents[1]

# Explorer must be able to extract a real icon from the packaged Windows EXE;
# an in-app window icon alone is not enough for the Windows shell.
def require_windows_icon(path):
    import ctypes
    extract = ctypes.WinDLL('shell32', use_last_error=True).ExtractIconExW
    extract.argtypes = [ctypes.c_wchar_p, ctypes.c_int, ctypes.c_void_p, ctypes.c_void_p, ctypes.c_uint]
    extract.restype = ctypes.c_uint
    count = extract(str(path), -1, None, None, 0)
    if count in (0, 0xFFFFFFFF):
        raise RuntimeError(f'Windows package has no extractable icon: {path}')

def package(args):
    version=tomllib.loads((ROOT/'app/Cargo.toml').read_text())['package']['version']
    binary=args.binary.resolve(); out=args.out.resolve(); out.mkdir(parents=True,exist_ok=True)
    exe='buddy.exe' if 'windows' in args.target else 'buddy'
    if 'windows' in args.target:
        icon = ROOT/'app/assets/buddy.ico'
        require_windows_icon(binary)
        require_windows_icon(icon)
    with zipfile.ZipFile(out/f'buddy-{version}-{args.target}.zip','w',zipfile.ZIP_DEFLATED) as z:
        z.write(binary,exe);z.write(ROOT/'README.md','README.md')
    if 'apple-darwin' not in args.target:
        shutil.copy2(out/f'buddy-{version}-{args.target}.zip',out/f'buddy-update-{version}-{args.target}.zip')
    if 'windows' in args.target:
        iscc=shutil.which('ISCC') or r'C:\Program Files (x86)\Inno Setup 6\ISCC.exe'
        subprocess.run([iscc,f'/DVersion={version}',f'/DBinary={binary}',f'/DIcon={icon}',f'/DOutputDir={out}',str(ROOT/'packaging/host/Buddy.iss')],check=True)
        require_windows_icon(out/f'buddy-setup-{version}-x86_64.exe')
        with zipfile.ZipFile(out/f'buddy-update-setup-{version}-{args.target}.zip','w',zipfile.ZIP_DEFLATED) as z:
            z.write(binary,'buddy.exe')
            z.write(out/f'buddy-setup-{version}-x86_64.exe','setup.exe')
    if 'apple-darwin' in args.target:
        with tempfile.TemporaryDirectory() as work:
            folder=pathlib.Path(work);app=folder/'Buddy.app/Contents';macos=app/'MacOS';macos.mkdir(parents=True);shutil.copy2(binary,macos/'buddy');(macos/'buddy').chmod(0o755)
            (app/'Info.plist').write_bytes(plistlib.dumps({'CFBundleExecutable':'buddy','CFBundleIdentifier':'io.dk2b.Buddy','CFBundleName':'Buddy','CFBundleIconFile':'AppIcon.icns','CFBundlePackageType':'APPL','CFBundleShortVersionString':version,'CFBundleVersion':version,'NSHighResolutionCapable':True}))
            (app/'Resources').mkdir()
            shutil.copy2(ROOT/'app/assets/AppIcon.icns', app/'Resources/AppIcon.icns')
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
            # Preserve the signed complete app tree and Unix mode bits. No DMG
            # mount, symlink or installer privileges are needed for self-update.
            with zipfile.ZipFile(out/f'buddy-update-{version}-{args.target}.zip','w',zipfile.ZIP_DEFLATED) as z:
                for item in sorted(app.parent.rglob('*')):
                    if item.is_symlink():
                        raise RuntimeError(f'Unsupported updater bundle symlink: {item}')
                    if item.is_file():
                        z.write(item,item.relative_to(folder).as_posix())
            (folder/'Applications').symlink_to('/Applications');subprocess.run(['hdiutil','create','-volname','Buddy','-srcfolder',str(folder),'-ov','-format','UDZO',str(out/f'buddy-{version}-{args.target}.dmg')],check=True)
    if 'linux' in args.target:
        with tempfile.TemporaryDirectory() as work:
            folder=pathlib.Path(work);shutil.copy2(binary,folder/'buddy');shutil.copy2(ROOT/'packaging/host/buddy.desktop',folder/'buddy.desktop');shutil.copy2(ROOT/'app/assets/buddy.png',folder/'buddy.png')
            pkgver=version.replace('-', '').replace('+','.')
            (folder/'PKGBUILD').write_text((ROOT/'packaging/host/PKGBUILD').read_text().replace('pkgver=0.1.0',f'pkgver={pkgver}'))
            subprocess.run(['docker','run','--rm','-v',f'{folder}:/input:ro','-v',f'{out}:/out','archlinux:base-devel','bash','-ec','useradd -m builder; cp -r /input/. /home/builder/; chown -R builder:builder /home/builder; su builder -c "cd && makepkg --nodeps --noconfirm"; cp /home/builder/*.pkg.tar.zst /out/'],check=True)

if __name__=='__main__':
    p=argparse.ArgumentParser();p.add_argument('--target',required=True);p.add_argument('--binary',type=pathlib.Path,required=True);p.add_argument('--out',type=pathlib.Path,required=True);package(p.parse_args())
