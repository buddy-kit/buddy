//! Shared connection artwork. A device kind is a display hint, never a trust signal.
use egui::{Color32, ColorImage, Id, Painter, Rect, TextureHandle, TextureOptions, pos2};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Device {
    WindowsDesktop,
    SteamHandheld,
    LinuxDesktop,
    SteamDesktop,
    MacLaptop,
    MacDesktop,
    WindowsLaptop,
    LinuxLaptop,
    #[serde(rename = "freebsd_desktop")]
    FreeBsdDesktop,
    #[serde(alias = "Server")]
    Server,
    #[serde(rename = "freebsd_server")]
    FreeBsdServer,
    #[default]
    #[serde(other)]
    Unknown,
}

impl Device {
    pub fn local() -> Self {
        static KIND: std::sync::OnceLock<Device> = std::sync::OnceLock::new();
        *KIND.get_or_init(detect)
    }
    pub fn paint(self, p: &Painter, r: Rect, c: Color32) {
        paint(self as usize, p, r, c)
    }
}
#[derive(Clone, Copy)]
pub enum Icon {
    Person,
    Rename,
    Forget,
}
impl Icon {
    pub fn paint(self, p: &Painter, r: Rect, c: Color32) {
        paint(DEVICE_COUNT + self as usize, p, r, c)
    }
}
const DEVICE_COUNT: usize = Device::Unknown as usize + 1;
const ICON_COUNT: usize = DEVICE_COUNT + Icon::Forget as usize + 1;
const ATLAS_WIDTH: usize = 96 * ICON_COUNT;

fn paint(cell: usize, p: &Painter, r: Rect, c: Color32) {
    let ctx = p.ctx();
    let key = Id::new("buddy.connections.v2");
    let texture = ctx
        .data(|d| d.get_temp::<TextureHandle>(key))
        .unwrap_or_else(|| {
            let bytes: &[u8; 96 * ATLAS_WIDTH] = include_bytes!("../icons/connections.alpha");
            let image = ColorImage::new(
                [ATLAS_WIDTH, 96],
                bytes
                    .iter()
                    .copied()
                    .map(Color32::from_white_alpha)
                    .collect(),
            );
            let texture = ctx.load_texture("connection icons", image, TextureOptions::LINEAR);
            ctx.data_mut(|d| d.insert_temp(key, texture.clone()));
            texture
        });
    let x = cell as f32 * 96.;
    let width = ATLAS_WIDTH as f32;
    p.image(
        texture.id(),
        r,
        Rect::from_min_max(pos2((x + 0.5) / width, 0.), pos2((x + 95.5) / width, 1.)),
        c,
    );
}
#[cfg(target_os = "linux")]
fn detect() -> Device {
    let read = |path| std::fs::read_to_string(path).unwrap_or_default();
    linux(
        &read("/etc/os-release"),
        &read("/sys/class/dmi/id/product_name"),
        &read("/sys/class/dmi/id/chassis_type"),
    )
}
#[cfg(any(test, target_os = "linux"))]
fn linux(os: &str, model: &str, chassis: &str) -> Device {
    if os.lines().any(|line| {
        line.strip_prefix("ID=")
            .is_some_and(|id| id.trim_matches('"') == "steamos")
    }) {
        if matches!(model.trim(), "Jupiter" | "Galileo" | "Steam Deck") || chassis.trim() == "11" {
            Device::SteamHandheld
        } else {
            Device::SteamDesktop
        }
    } else if matches!(chassis.trim(), "8" | "9" | "10" | "14" | "31" | "32") {
        Device::LinuxLaptop
    } else {
        Device::LinuxDesktop
    }
}
#[cfg(target_os = "macos")]
fn detect() -> Device {
    let model = std::process::Command::new("/usr/sbin/sysctl")
        .args(["-n", "hw.model"])
        .output()
        .ok();
    if model.is_some_and(|o| o.stdout.starts_with(b"MacBook"))
        || std::process::Command::new("/usr/bin/pmset")
            .args(["-g", "batt"])
            .output()
            .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).contains("InternalBattery"))
    {
        Device::MacLaptop
    } else {
        Device::MacDesktop
    }
}
#[cfg(windows)]
fn detect() -> Device {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetSystemPowerStatus(status: *mut [u32; 3]) -> i32;
    }
    let mut status = [0u32; 3];
    // SYSTEM_POWER_STATUS is 12 bytes, BatteryFlag is byte 1.
    if unsafe { GetSystemPowerStatus(&mut status) } != 0 && status[0].to_le_bytes()[1] & 128 == 0 {
        Device::WindowsLaptop
    } else {
        Device::WindowsDesktop
    }
}
#[cfg(target_os = "freebsd")]
fn detect() -> Device {
    Device::FreeBsdDesktop
}
#[cfg(not(any(
    windows,
    target_os = "macos",
    target_os = "linux",
    target_os = "freebsd"
)))]
fn detect() -> Device {
    Device::Unknown
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn atlas_has_one_visible_mask_per_icon() {
        let atlas = include_bytes!("../icons/connections.alpha");
        assert_eq!(atlas.len(), ATLAS_WIDTH * 96);
        for i in 0..ICON_COUNT {
            assert!(
                atlas
                    .chunks_exact(ATLAS_WIDTH)
                    .any(|line| line[i * 96..(i + 1) * 96].contains(&255))
            );
        }
    }
    #[test]
    fn server_and_freebsd_hints_are_distinct() {
        for (hint, device) in [
            ("server", Device::Server),
            ("freebsd_server", Device::FreeBsdServer),
            ("freebsd_desktop", Device::FreeBsdDesktop),
        ] {
            let value = serde_json::json!(hint);
            assert_eq!(serde_json::to_value(device).unwrap(), value);
            assert_eq!(serde_json::from_value::<Device>(value).unwrap(), device);
        }
        assert_eq!(
            serde_json::from_str::<Device>(r#""Server""#).unwrap(),
            Device::Server
        );
    }
    #[test]
    fn shared_os_distinct_hardware() {
        assert_eq!(linux("ID=steamos", "Jupiter\n", ""), Device::SteamHandheld);
        assert_eq!(
            linux("ID=\"steamos\"", "Galileo", ""),
            Device::SteamHandheld
        );
        assert_eq!(linux("ID=steamos", "B850M", "3"), Device::SteamDesktop);
        assert_eq!(linux("ID=arch", "unknown", "10"), Device::LinuxLaptop);
        assert_eq!(
            serde_json::from_str::<Device>(r#""future""#).unwrap(),
            Device::Unknown
        );
    }
}
