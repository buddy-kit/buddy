//! Embed the default Buddy icon in Windows MSVC executables/shortcuts.
use std::{env, fs, path::PathBuf, process::Command};
fn main() {
    println!("cargo:rerun-if-changed=assets/buddy.ico");
    println!("cargo:rerun-if-changed=assets/buddy.rc");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows")
        || env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc")
        || !cfg!(windows)
    {
        return;
    }
    let dir = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("assets");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("buddy.res");
    let mut candidates = vec![PathBuf::from("rc.exe")];
    if let Some(bin) = env::var_os("WindowsSdkVerBinPath") {
        candidates.push(PathBuf::from(bin).join("x64/rc.exe"));
    }
    if let Some(program_files) = env::var_os("ProgramFiles(x86)") {
        let kit = PathBuf::from(program_files).join("Windows Kits/10/bin");
        if let Ok(entries) = fs::read_dir(kit) {
            let mut versions: Vec<_> = entries.flatten().map(|e| e.path()).collect();
            versions.sort();
            versions.reverse();
            candidates.extend(
                versions
                    .into_iter()
                    .map(|p| p.join("x64/rc.exe"))
                    .filter(|p| p.is_file()),
            );
        }
    }
    for rc in candidates {
        let _ = fs::remove_file(&out);
        if Command::new(rc)
            .current_dir(&dir)
            .arg("/nologo")
            .arg("/fo")
            .arg(&out)
            .arg("buddy.rc")
            .status()
            .is_ok_and(|s| s.success())
            && out.is_file()
        {
            println!("cargo:rustc-link-arg-bin=buddy={}", out.display());
            return;
        }
    }
    panic!("Could not embed the Windows Buddy icon; install the Windows SDK resource compiler");
}
