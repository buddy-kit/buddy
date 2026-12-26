//! Observe local game executable names without touching the game or launching it.
use crate::plugins::Installed;
use std::collections::BTreeSet;

pub fn names(plugin: &Installed) -> Vec<String> {
    if !plugin.manifest.game_processes.is_empty() {
        return plugin
            .manifest
            .game_processes
            .iter()
            .map(|n| n.to_ascii_lowercase())
            .collect();
    }
    // Existing API 1 packages pre-date process metadata.
    match plugin.manifest.id.as_str() {
        "dota2" => vec!["dota2".into(), "dota2.exe".into()],
        "ravenswatch" => vec!["ravenswatch.exe".into(), "ravenswatch".into()],
        _ => vec![],
    }
}

pub fn active(
    installed: &[Installed],
    enabled: &BTreeSet<String>,
    processes: &BTreeSet<String>,
) -> BTreeSet<String> {
    installed
        .iter()
        .filter(|p| {
            enabled.contains(&p.manifest.id) && names(p).iter().any(|n| processes.contains(n))
        })
        .map(|p| p.manifest.id.clone())
        .collect()
}

/// Only a new running-game edge triggers navigation; Back remains Back while
/// the game is still running. Multiple simultaneous games select one, not a loop.
pub fn newly_active(previous: &mut BTreeSet<String>, now: BTreeSet<String>) -> Option<String> {
    let result = now.difference(previous).next().cloned();
    *previous = now;
    result
}

fn insert_name(names: &mut BTreeSet<String>, raw: &str) {
    if let Some(name) = raw
        .trim()
        .rsplit(['/', '\\'])
        .next()
        .filter(|s| !s.is_empty())
    {
        names.insert(name.to_ascii_lowercase());
    }
}

#[cfg(windows)]
pub fn scan() -> std::io::Result<BTreeSet<String>> {
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_NO_MORE_FILES, GetLastError, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    let mut names = BTreeSet::new();
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return Err(std::io::Error::last_os_error());
        }
        let mut row: PROCESSENTRY32W = std::mem::zeroed();
        row.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut more = Process32FirstW(snapshot, &mut row);
        while more != 0 {
            let len = row
                .szExeFile
                .iter()
                .position(|v| *v == 0)
                .unwrap_or(row.szExeFile.len());
            insert_name(&mut names, &String::from_utf16_lossy(&row.szExeFile[..len]));
            more = Process32NextW(snapshot, &mut row);
        }
        let error = GetLastError();
        CloseHandle(snapshot);
        if error != ERROR_NO_MORE_FILES {
            return Err(std::io::Error::from_raw_os_error(error as i32));
        }
    }
    Ok(names)
}
#[cfg(target_os = "linux")]
pub fn scan() -> std::io::Result<BTreeSet<String>> {
    let mut names = BTreeSet::new();
    for entry in std::fs::read_dir("/proc")?.flatten() {
        if entry.file_name().to_string_lossy().parse::<u32>().is_err() {
            continue;
        }
        if let Ok(name) = std::fs::read_to_string(entry.path().join("comm")) {
            insert_name(&mut names, &name);
        }
        if let Ok(exe) = std::fs::read_link(entry.path().join("exe")) {
            insert_name(&mut names, &exe.to_string_lossy());
        }
    }
    Ok(names)
}
#[cfg(target_os = "macos")]
pub fn scan() -> std::io::Result<BTreeSet<String>> {
    let result = std::process::Command::new("/bin/ps")
        .args(["-axo", "comm="])
        .output()?;
    if !result.status.success() {
        return Err(std::io::Error::other("process listing failed"));
    }
    let mut names = BTreeSet::new();
    for name in String::from_utf8_lossy(&result.stdout).lines() {
        insert_name(&mut names, name);
    }
    Ok(names)
}
#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
pub fn scan() -> std::io::Result<BTreeSet<String>> {
    Err(std::io::Error::other(
        "game detection unavailable on this platform",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn one_autostart_per_launch() {
        let mut previous = BTreeSet::new();
        let now = BTreeSet::from(["dota2".to_owned()]);
        assert_eq!(
            newly_active(&mut previous, now.clone()).as_deref(),
            Some("dota2")
        );
        assert_eq!(newly_active(&mut previous, now.clone()), None);
        assert_eq!(newly_active(&mut previous, BTreeSet::new()), None);
        assert_eq!(newly_active(&mut previous, now).as_deref(), Some("dota2"));
    }
    #[test]
    fn executable_basename_and_case() {
        let mut names = BTreeSet::new();
        insert_name(&mut names, r"C:\Games\Ravenswatch.exe");
        insert_name(&mut names, "/home/steam/dota2");
        assert_eq!(
            names,
            BTreeSet::from(["ravenswatch.exe".to_owned(), "dota2".to_owned()])
        );
    }
    #[test]
    fn local_process_scan() {
        assert!(!scan().unwrap().is_empty());
    }
}
