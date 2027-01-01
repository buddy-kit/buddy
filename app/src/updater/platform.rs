//! OS-specific primitives: Windows Inno/ReplaceFileW, Unix atomic rename,
//! macOS complete directory exchange, and parent process synchronization.
#[cfg(unix)]
use anyhow::Context;
use anyhow::{Result, ensure};
#[cfg(unix)]
use std::fs;
use std::path::Path;
#[cfg(windows)]
pub(super) fn registered_install(exe: &std::path::Path) -> bool {
    use std::{ffi::OsString, os::windows::ffi::OsStringExt, path::PathBuf, ptr};
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW};
    let key=r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{B1E161A0-15D2-4FBC-84DB-7C6A19EF08BB}_is1".encode_utf16().chain([0]).collect::<Vec<_>>();
    let value = "InstallLocation"
        .encode_utf16()
        .chain([0])
        .collect::<Vec<_>>();
    let mut buf = vec![0u16; 2048];
    let mut len = (buf.len() * 2) as u32;
    if unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_SZ,
            ptr::null_mut(),
            buf.as_mut_ptr().cast(),
            &mut len,
        )
    } != 0
    {
        return false;
    }
    let used = (len as usize / 2).min(buf.len());
    let end = buf[..used].iter().position(|v| *v == 0).unwrap_or(used);
    let Ok(dir) = PathBuf::from(OsString::from_wide(&buf[..end])).canonicalize() else {
        return false;
    };
    // The registered per-user directory must also carry the actual Inno uninstaller.
    exe.parent() == Some(dir.as_path())
        && dir.join("unins000.exe").is_file()
        && !dir.join("unins000.exe").is_symlink()
}
#[cfg(windows)]
pub(super) fn run_setup(
    setup: &std::path::Path,
    installed: &std::path::Path,
) -> anyhow::Result<()> {
    use anyhow::{Context, ensure};
    use std::os::windows::process::CommandExt;
    let dir = installed.parent().context("Missing setup directory")?;
    ensure!(
        registered_install(installed),
        "Buddy per-user installer is no longer registered here"
    );
    let mut arg = std::ffi::OsString::from("/DIR=");
    let display = dir.to_string_lossy();
    arg.push(display.strip_prefix(r"\\?\").unwrap_or(&display));
    let status = std::process::Command::new(setup)
        .args([
            "/VERYSILENT",
            "/SUPPRESSMSGBOXES",
            "/NORESTART",
            "/NOCLOSEAPPLICATIONS",
            "/NORESTARTAPPLICATIONS",
        ])
        .arg(arg)
        .creation_flags(0x08000000)
        .status()?;
    ensure!(status.success(), "Official Buddy Setup failed: {status}");
    Ok(())
}

#[cfg(windows)]
pub(super) fn replace_file(
    source: &std::path::Path,
    dest: &std::path::Path,
    backup: &std::path::Path,
) -> anyhow::Result<()> {
    use anyhow::{Context, ensure};
    use std::{os::windows::ffi::OsStrExt, ptr};
    use windows_sys::Win32::Storage::FileSystem::ReplaceFileW;
    let wide = |p: &std::path::Path| p.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>();
    ensure!(!backup.exists(), "Existing backup blocks update");
    let (src, dst, bak) = (wide(source), wide(dest), wide(backup));
    let ok = unsafe {
        ReplaceFileW(
            dst.as_ptr(),
            src.as_ptr(),
            bak.as_ptr(),
            0,
            ptr::null(),
            ptr::null(),
        )
    };
    if ok == 0 {
        let error = std::io::Error::last_os_error();
        if !dest.exists() && backup.is_file() {
            std::fs::rename(backup, dest)
                .context("Could not restore prior executable after failed native replacement")?;
        }
        return Err(error.into());
    }
    Ok(())
}

pub(super) fn wait_parent(pid: u32) -> Result<()> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::{
            Foundation::CloseHandle,
            System::Threading::{OpenProcess, WaitForSingleObject},
        };
        unsafe {
            let handle = OpenProcess(0x00100000, 0, pid);
            if !handle.is_null() {
                let result = WaitForSingleObject(handle, 30000);
                CloseHandle(handle);
                ensure!(result == 0, "Buddy did not exit in time");
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = pid;
    }
    Ok(())
}
pub(super) fn swap_binary(source: &Path, dest: &Path, backup: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        // Same-volume rename atomically replaces the live pathname. A hardlink
        // preserves the prior inode for rollback without copying it.
        fs::hard_link(dest, backup).context("Cannot preserve old Buddy; no changes made")?;
        fs::rename(source, dest).context("Cannot atomically replace Buddy")?;
    }
    #[cfg(windows)]
    {
        // ReplaceFileW is one native transaction with an original-file backup.
        replace_file(source, dest, backup)?;
    }
    Ok(())
}
#[cfg(target_os = "macos")]
pub(super) fn swap_bundle(a: &Path, b: &Path) -> Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    unsafe extern "C" {
        fn renamex_np(a: *const std::ffi::c_char, b: *const std::ffi::c_char, flags: u32) -> i32;
    }
    let a = CString::new(a.as_os_str().as_bytes())?;
    let b = CString::new(b.as_os_str().as_bytes())?;
    // RENAME_SWAP, same-volume atomic exchange preserves the complete signature.
    ensure!(
        unsafe { renamex_np(a.as_ptr(), b.as_ptr(), 2) } == 0,
        "Bundle swap failed: {}",
        std::io::Error::last_os_error()
    );
    Ok(())
}
