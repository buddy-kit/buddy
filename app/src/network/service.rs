use anyhow::{Result, ensure};
#[cfg(not(target_os = "macos"))]
use std::process::Command;

#[cfg(not(target_os = "macos"))]
fn invoke(program: &str, args: &[&str]) -> Result<()> {
    #[cfg(windows)]
    let program = std::path::PathBuf::from(
        std::env::var_os("SystemRoot").ok_or_else(|| anyhow::anyhow!("No system directory"))?,
    )
    .join("System32")
    .join(program);
    let mut cmd = Command::new(&program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    let output = cmd.args(args).output()?;
    ensure!(
        output.status.success(),
        "{program:?}: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(())
}

#[cfg(target_os = "linux")]
mod platform {
    use super::*;
    use std::path::PathBuf;
    const UNIT: &str = "buddy-network.service";
    const MARK: &str = "# Managed by Buddy SDK v1";
    fn unit() -> Result<PathBuf> {
        let base = directories::BaseDirs::new()
            .ok_or_else(|| anyhow::anyhow!("No user configuration directory"))?;
        Ok(base.config_dir().join("systemd/user").join(UNIT))
    }
    fn system(args: &[&str]) -> Result<()> {
        let mut flags = vec!["--user", "--no-pager", "--no-ask-password"];
        flags.extend(args);
        invoke("systemctl", &flags)
    }
    pub fn available() -> Result<()> {
        system(&["show", "--property=Version"]).map_err(|_| {
            anyhow::anyhow!("A systemd user session is required for background networking.")
        })
    }
    fn definition(exe: &str) -> Result<String> {
        ensure!(!exe.contains(['\n', '\r']), "Unsupported executable path");
        let escaped = exe
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('%', "%%")
            .replace('$', "$$");
        Ok(format!(
            "{MARK}\n[Unit]\nDescription=Buddy Networking\n[Service]\nExecStart=\"{escaped}\" --network\nKillMode=mixed\nRestart=on-failure\nRestartSec=5\n[Install]\nWantedBy=default.target\n"
        ))
    }
    pub fn set(enabled: bool) -> Result<()> {
        use std::io::Write;
        let path = unit()?;
        if path.exists() {
            ensure!(
                std::fs::read_to_string(&path)?.lines().next() == Some(MARK),
                "An existing custom Buddy unit needs manual setup."
            );
        } else if !enabled {
            return Ok(());
        }
        available()?;
        if enabled {
            let folder = path.parent().unwrap();
            std::fs::create_dir_all(folder)?;
            let exe = std::env::current_exe()?;
            let mut file = tempfile::NamedTempFile::new_in(folder)?;
            file.write_all(
                definition(
                    exe.to_str()
                        .ok_or_else(|| anyhow::anyhow!("Invalid executable path"))?,
                )?
                .as_bytes(),
            )?;
            file.persist(path)?;
            system(&["daemon-reload"])?;
            system(&["enable", UNIT])?;
            system(&["restart", UNIT])
        } else {
            system(&["disable", "--now", UNIT])?;
            std::fs::remove_file(path)?;
            system(&["daemon-reload"])
        }
    }
    pub fn resume(exe:&std::path::Path)->Result<()> {
        let path=unit()?;
        ensure!(std::fs::read_to_string(&path)?==definition(exe.to_str().ok_or_else(||anyhow::anyhow!("Invalid service executable path"))?)?,"Existing custom Buddy service requires manual restart");
        ensure!(exe.is_file(),"Missing updated Buddy executable");
        system(&["start",UNIT])
    }
    #[test]
    fn unit_escapes_paths() {
        let text = definition("/a b/%h/$HOME").unwrap();
        assert!(text.contains("ExecStart=\"/a b/%%h/$$HOME\" --network"));
        assert!(definition("bad\nExecStart=x").is_err());
    }
}

#[cfg(windows)]
mod platform {
    use super::*;
    use std::os::windows::process::CommandExt;
    const KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
    const NAME: &str = "BuddyNetwork";
    pub fn resume(exe:&std::path::Path)->Result<()> {
        Command::new(exe).arg("--network").creation_flags(0x08000000).spawn()?;Ok(())
    }
    pub fn available() -> Result<()> {
        invoke(
            "reg.exe",
            &["query", r"HKCU\Software\Microsoft\Windows\CurrentVersion"],
        )
    }
    pub fn set(enabled: bool) -> Result<()> {
        if !enabled {
            if invoke("reg.exe", &["query", KEY, "/v", NAME]).is_ok() {
                invoke("reg.exe", &["delete", KEY, "/v", NAME, "/f"])?;
            }
            return Ok(());
        }
        let exe = std::env::current_exe()?;
        let path = format!("\"{}\" --network", exe.display());
        ensure!(
            path.encode_utf16().count() < 260,
            "Path too long for Windows sign-in"
        );
        invoke(
            "reg.exe",
            &["add", KEY, "/v", NAME, "/t", "REG_SZ", "/d", &path, "/f"],
        )?;
        Command::new(exe)
            .arg("--network")
            .creation_flags(0x08000000)
            .spawn()?;
        Ok(())
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use super::*;
    use objc2::{
        msg_send,
        runtime::{AnyClass, AnyObject, Bool},
    };
    use objc2_foundation::NSString;
    #[link(name = "ServiceManagement", kind = "framework")]
    unsafe extern "C" {}
    const PLIST: &str = "io.dk2b.Buddy.network.plist";
    fn agent() -> Result<*mut AnyObject> {
        let exe = std::env::current_exe()?;
        ensure!(
            exe.ancestors()
                .nth(2)
                .is_some_and(|p| p.join("Library/LaunchAgents").join(PLIST).is_file())
                && !exe.starts_with("/Volumes")
                && !exe.to_string_lossy().contains("/AppTranslocation/"),
            "Install Buddy.app in Applications before enabling background networking."
        );
        let class = AnyClass::get("SMAppService")
            .ok_or_else(|| anyhow::anyhow!("Background networking requires macOS 13 or later."))?;
        let name = NSString::from_str(PLIST);
        // SAFETY: SMAppService returns an autoreleased object used in the calling event.
        let ptr: *mut AnyObject = unsafe { msg_send![class,agentServiceWithPlistName:&*name] };
        ensure!(!ptr.is_null(), "Cannot load the Buddy login agent.");
        Ok(ptr)
    }
    pub fn available() -> Result<()> {
        agent().map(|_| ())
    }
    pub fn approval() -> bool {
        agent().is_ok_and(|a| {
            let status: isize = unsafe { msg_send![a, status] };
            status == 2
        })
    }
    pub fn open_settings() {
        if let Some(class) = AnyClass::get("SMAppService") {
            unsafe {
                let _: () = msg_send![class, openSystemSettingsLoginItems];
            }
        }
    }
    pub fn set(enabled: bool) -> Result<()> {
        let a = agent()?;
        // SAFETY: synchronous ServiceManagement calls with an optional NSError out parameter.
        unsafe {
            let state: isize = msg_send![a, status];
            let mut err: *mut AnyObject = std::ptr::null_mut();
            if state == 1 || state == 2 {
                if enabled && state == 2 {
                    anyhow::bail!("Allow Buddy in Login Items & Extensions, then retry.");
                }
                let ok: Bool = msg_send![a,unregisterAndReturnError:&mut err];
                ensure!(
                    ok.as_bool(),
                    "Could not unregister Buddy. Check Login Items & Extensions."
                );
            }
            if enabled {
                let ok: Bool = msg_send![a,registerAndReturnError:&mut err];
                ensure!(
                    ok.as_bool() && !approval(),
                    "Allow Buddy in Login Items & Extensions, then retry."
                );
            }
        }
        Ok(())
    }
}
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
mod platform {
    pub fn available() -> anyhow::Result<()> {
        anyhow::bail!("Background networking is unavailable on this system.")
    }
    pub fn set(enabled: bool) -> anyhow::Result<()> {
        if enabled { available() } else { Ok(()) }
    }
}
pub use platform::*;
