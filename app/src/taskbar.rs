#![cfg(windows)]

//! Explorer taskbar identity is distinct from the window's WM_SETICON.
use crate::{identity, plugins};
use anyhow::{Context, Result, ensure};
use eframe::egui;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use sha2::{Digest, Sha256};
use std::{
    ffi::c_void,
    io::Write,
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
};
use windows_sys::{
    Win32::{
        Foundation::{HWND, PROPERTYKEY},
        System::{
            Com::{
                COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize,
                StructuredStorage::PROPVARIANT,
            },
            Variant::VT_LPWSTR,
        },
        UI::Shell::PropertiesSystem::SHGetPropertyStoreForWindow,
    },
    core::GUID,
};

const PROPERTY_SET: GUID = GUID::from_u128(0x9f4c2855_9f79_4b39_a8d0_e1d42de1d5f3);
const STORE_IID: GUID = GUID::from_u128(0x886d8eeb_8cf2_4446_8d02_cdba1dbdcf99);

#[repr(C)]
struct Vtable {
    query_interface: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    get_count: unsafe extern "system" fn(*mut c_void, *mut u32) -> i32,
    get_at: unsafe extern "system" fn(*mut c_void, u32, *mut PROPERTYKEY) -> i32,
    get_value: unsafe extern "system" fn(*mut c_void, *const PROPERTYKEY, *mut PROPVARIANT) -> i32,
    set_value:
        unsafe extern "system" fn(*mut c_void, *const PROPERTYKEY, *const PROPVARIANT) -> i32,
    commit: unsafe extern "system" fn(*mut c_void) -> i32,
}
struct Store(*mut c_void);
impl Store {
    fn vtable(&self) -> &Vtable {
        // SAFETY: SHGetPropertyStoreForWindow returned IPropertyStore for STORE_IID.
        unsafe { &**self.0.cast::<*const Vtable>() }
    }
    fn set(&self, pid: u32, text: &std::ffi::OsStr) -> Result<()> {
        let mut wide: Vec<u16> = text.encode_wide().chain(Some(0)).collect();
        ensure!(
            !wide[..wide.len() - 1].contains(&0),
            "invalid taskbar property"
        );
        let key = PROPERTYKEY {
            fmtid: PROPERTY_SET,
            pid,
        };
        let mut value = PROPVARIANT::default();
        // SetValue borrows and copies the PROPVARIANT; buffer survives call.
        let hr = unsafe {
            value.Anonymous.Anonymous.vt = VT_LPWSTR;
            value.Anonymous.Anonymous.Anonymous.pwszVal = wide.as_mut_ptr();
            (self.vtable().set_value)(self.0, &key, &value)
        };
        ensure!(hr >= 0, "taskbar property {pid}: HRESULT {hr:#x}");
        Ok(())
    }
}
impl Drop for Store {
    fn drop(&mut self) {
        unsafe {
            (self.vtable().release)(self.0);
        }
    }
}
struct Apartment(bool);
impl Apartment {
    fn enter() -> Result<Self> {
        let hr = unsafe { CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32) };
        ensure!(
            hr >= 0 || hr as u32 == 0x80010106,
            "CoInitializeEx: {hr:#x}"
        );
        Ok(Self(hr >= 0))
    }
}
impl Drop for Apartment {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

fn icon_file(root: &Path, icon: egui::IconData) -> Result<PathBuf> {
    // Convert bounded decoded PNG pixels to standard multi-resolution ICO.
    let image = image::RgbaImage::from_raw(icon.width, icon.height, icon.rgba)
        .context("invalid decoded icon")?;
    let mut images = Vec::new();
    for size in [32, 48, 64, 256] {
        let pixels =
            image::imageops::resize(&image, size, size, image::imageops::FilterType::Lanczos3);
        let mut data = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(pixels).write_to(&mut data, image::ImageFormat::Png)?;
        images.push((size, data.into_inner()));
    }
    let mut ico = vec![0, 0, 1, 0, images.len() as u8, 0];
    let mut offset = 6 + 16 * images.len() as u32;
    for (size, bytes) in &images {
        ico.extend_from_slice(&[*size as u8, *size as u8, 0, 0, 1, 0, 32, 0]);
        ico.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
        ico.extend_from_slice(&offset.to_le_bytes());
        offset += bytes.len() as u32;
    }
    for (_, bytes) in images {
        ico.extend(bytes);
    }
    let dir = std::path::absolute(root)?.join("taskbar-icons");
    std::fs::create_dir_all(&dir)?;
    // Hash generated ICO to avoid overwriting stale Explorer icon cache entries.
    let path = dir.join(format!("{:x}.ico", Sha256::digest(&ico)));
    if !path.exists() {
        let mut temp = tempfile::NamedTempFile::new_in(&dir)?;
        temp.write_all(&ico)?;
        temp.persist_noclobber(&path).or_else(|e| {
            if path.exists() {
                Ok(e.file.into_file())
            } else {
                Err(e.error)
            }
        })?;
    }
    Ok(path)
}

#[derive(Default)]
pub struct TaskbarIdentity {
    applied: Option<String>,
}
impl TaskbarIdentity {
    pub fn sync(
        &mut self,
        window: &impl HasWindowHandle,
        root: &Path,
        plugin: Option<&plugins::Installed>,
    ) {
        let key = plugin.map_or_else(
            || "buddy".to_owned(),
            |p| format!("{}:{}", p.manifest.id, p.manifest.version),
        );
        if self.applied.as_ref() == Some(&key) {
            return;
        }
        self.applied = Some(key);
        if let Err(err) = apply(window, root, plugin) {
            eprintln!("Could not update taskbar icon: {err:#}");
        }
    }
}

fn apply(
    window: &impl HasWindowHandle,
    root: &Path,
    plugin: Option<&plugins::Installed>,
) -> Result<()> {
    let RawWindowHandle::Win32(handle) = window.window_handle()?.as_raw() else {
        return Ok(());
    };
    let hwnd = handle.hwnd.get() as HWND;
    let _apartment = Apartment::enter()?;
    let mut ptr = std::ptr::null_mut();
    let hr = unsafe { SHGetPropertyStoreForWindow(hwnd, &STORE_IID, &mut ptr) };
    ensure!(
        hr >= 0 && !ptr.is_null(),
        "SHGetPropertyStoreForWindow: {hr:#x}"
    );
    let store = Store(ptr);
    let id = plugin.map(|p| p.manifest.id.as_str());
    let icon = icon_file(root, identity::windows_window_icon(id, plugin))?;
    let mut resource = icon.into_os_string();
    resource.push(",0");
    let mut command = std::ffi::OsString::from("\"");
    command.push(std::env::current_exe()?);
    command.push("\" --manager");
    let name = plugin.map_or_else(
        || "Buddy".into(),
        |p| format!("Buddy - {}", p.manifest.name),
    );
    // Distinct, stable game AppID to invalidate the taskbar group icon;
    // HWND and process themselves never change. No shortcuts are modified.
    let appid = id.map_or_else(
        || "BuddyKit.Buddy".to_owned(),
        |id| format!("BuddyKit.Buddy.Game.{:x}", Sha256::digest(id.as_bytes())),
    );
    // Relaunch properties precede AppID. Command only starts Buddy itself.
    store.set(2, command.as_os_str())?;
    store.set(3, resource.as_os_str())?;
    store.set(4, name.as_ref())?;
    store.set(5, appid.as_ref())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_is_content_addressed_and_has_distinct_standard_ico_resources() {
        let temp = tempfile::tempdir().unwrap();
        let dota = icon_file(temp.path(), identity::windows_window_icon(Some("dota2"), None)).unwrap();
        let raven = icon_file(
            temp.path(),
            identity::windows_window_icon(Some("ravenswatch"), None),
        )
        .unwrap();
        assert_ne!(dota, raven);
        assert_eq!(
            dota,
            icon_file(temp.path(), identity::windows_window_icon(Some("dota2"), None)).unwrap()
        );
        for path in [dota, raven] {
            let bytes = std::fs::read(path).unwrap();
            assert_eq!(&bytes[..6], &[0, 0, 1, 0, 4, 0]);
            for (i, size) in [32, 48, 64, 256].into_iter().enumerate() {
                let dir = &bytes[6 + i * 16..6 + (i + 1) * 16];
                assert_eq!(dir[0], size as u8);
                let len = u32::from_le_bytes(dir[8..12].try_into().unwrap()) as usize;
                let offset = u32::from_le_bytes(dir[12..16].try_into().unwrap()) as usize;
                let png = image::load_from_memory_with_format(
                    &bytes[offset..offset + len],
                    image::ImageFormat::Png,
                )
                .unwrap();
                assert_eq!((png.width(), png.height()), (size, size));
            }
        }
    }
}
