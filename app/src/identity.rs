//! Window identity belongs to the active plugin, including while managing games.
use eframe::egui;
use std::{io::Read, path::Path};

const MAX_BYTES: u64 = 2 * 1024 * 1024;

pub(crate) fn load(dir: &Path) -> Option<egui::IconData> {
    let path = dir.join("buddy-icon.png");
    let meta = path.symlink_metadata().ok()?;
    if !meta.is_file() || meta.len() > MAX_BYTES {
        return None;
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_BYTES {
        return None;
    }
    decode(&bytes)
}

fn decode(bytes: &[u8]) -> Option<egui::IconData> {
    let mut reader =
        image::ImageReader::with_format(std::io::Cursor::new(bytes), image::ImageFormat::Png);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(1024);
    limits.max_image_height = Some(1024);
    limits.max_alloc = Some(32 * 1024 * 1024);
    reader.limits(limits);
    let image = reader.decode().ok()?.into_rgba8();
    let (width, height) = image.dimensions();
    (width == height).then(|| egui::IconData {
        width,
        height,
        rgba: image.into_raw(),
    })
}

pub fn buddy_icon() -> egui::IconData {
    decode(include_bytes!("../assets/buddy.png")).expect("embedded Buddy PNG")
}

// Game artwork is resolved independently of the Buddy identity. Known game
// fallbacks serve legacy/broken packages, on every desktop platform.
fn game_artwork(
    id: Option<&str>,
    plugin: Option<&crate::plugins::Installed>,
) -> Option<egui::IconData> {
    plugin
        .filter(|p| Some(p.manifest.id.as_str()) == id)
        .and_then(|p| load(&p.dir))
        .or_else(|| match id {
            Some("dota2") => decode(include_bytes!("../assets/dota2-fallback.png")),
            Some("ravenswatch") => decode(include_bytes!("../assets/ravenswatch-fallback.png")),
            _ => None,
        })
}

// The manager and game cards always receive the unmodified game artwork.
#[cfg(target_os = "windows")]
pub fn windows_icon(
    id: Option<&str>,
    plugin: Option<&crate::plugins::Installed>,
) -> egui::IconData {
    game_artwork(id, plugin).unwrap_or_else(buddy_icon)
}

// All active plugin windows receive the same small Buddy mark. When no
// plugin is selected or artwork cannot be resolved, use plain Buddy instead
// of drawing Buddy over itself. The plugin never owns the badge artwork.
pub fn window_icon(
    id: Option<&str>,
    plugin: Option<&crate::plugins::Installed>,
) -> egui::IconData {
    let Some(icon) = game_artwork(id, plugin) else {
        return buddy_icon();
    };
    let original = image::RgbaImage::from_raw(icon.width, icon.height, icon.rgba)
        .expect("decoded game icon dimensions");
    // Keep the artwork intact outside the small badge, including its alpha.
    // An older low-resolution plugin asset needs a larger canvas so the logo
    // is not rasterized from just a handful of pixels before OS downscaling.
    let side = original.width().max(128);
    let filter = image::imageops::FilterType::Lanczos3;
    let mut composed = if side == original.width() {
        original
    } else {
        image::imageops::resize(&original, side, side, filter)
    };
    let brand = buddy_icon();
    let brand = image::RgbaImage::from_raw(brand.width, brand.height, brand.rgba)
        .expect("decoded Buddy icon dimensions");
    let badge_size = (side * 30 / 100).max(1);
    let outline = (side / 96).max(1);
    let margin = (side / 32).max(1);
    let backdrop_size = badge_size + 2 * outline;
    let x = i64::from(side - backdrop_size - margin);
    let y = x;
    // The thin brand-colored keyline makes the dark Buddy tile readable over
    // dark or colorful game art. Its silhouette follows the original alpha.
    let mut backdrop = image::imageops::resize(&brand, backdrop_size, backdrop_size, filter);
    for px in backdrop.pixels_mut() {
        px.0[..3].copy_from_slice(&[178, 230, 190]);
    }
    image::imageops::overlay(&mut composed, &backdrop, x, y);
    let badge = image::imageops::resize(&brand, badge_size, badge_size, filter);
    image::imageops::overlay(
        &mut composed,
        &badge,
        x + i64::from(outline),
        y + i64::from(outline),
    );
    egui::IconData {
        width: side,
        height: side,
        rgba: composed.into_raw(),
    }
}

pub fn apply(ctx: &egui::Context, plugin: Option<&crate::plugins::Installed>) {
    let title = plugin.map_or_else(
        || "Buddy".into(),
        |p| format!("Buddy · {}", p.manifest.name),
    );
    ctx.send_viewport_cmd(egui::ViewportCommand::Title(title));
    #[cfg(target_os = "windows")]
    {
        let icon = window_icon(plugin.map(|p| p.manifest.id.as_str()), plugin);
        ctx.send_viewport_cmd(egui::ViewportCommand::Icon(Some(icon.into())));
    }
    #[cfg(not(target_os = "windows"))]
    let icon = Some(window_icon(plugin.map(|p| p.manifest.id.as_str()), plugin));
    #[cfg(target_os = "macos")]
    dock(icon);
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    ctx.send_viewport_cmd(egui::ViewportCommand::Icon(icon.map(Into::into)));
}

// winit's window icon doesn't update the Dock. Give AppKit its own pixels.
#[cfg(target_os = "macos")]
fn dock(icon: Option<egui::IconData>) {
    use objc2::ClassType;
    use objc2_app_kit::{NSApplication, NSBitmapImageRep, NSDeviceRGBColorSpace, NSImage};
    use objc2_foundation::{MainThreadMarker, NSSize};
    let Some(main) = MainThreadMarker::new() else {
        return;
    };
    let app = NSApplication::sharedApplication(main);
    let image = icon.and_then(|mut icon| {
        let w = icon.width as isize;
        let h = icon.height as isize;
        for px in icon.rgba.chunks_exact_mut(4) {
            let alpha = px[3] as u16;
            for c in &mut px[..3] { *c = ((*c as u16 * alpha + 127) / 255) as u8; }
        }
        // SAFETY: null planes allocate AppKit-owned storage, with exactly
        // four bytes per pixel and no row padding. Only decoded RGBA enters here.
        unsafe {
            let rep = NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
                NSBitmapImageRep::alloc(), std::ptr::null_mut(), w,h,8,4,true,false,NSDeviceRGBColorSpace,w*4,32
            )?;
            let dst = rep.bitmapData();
            if dst.is_null() { return None; }
            std::ptr::copy_nonoverlapping(icon.rgba.as_ptr(), dst, icon.rgba.len());
            let image = NSImage::initWithSize(NSImage::alloc(), NSSize::new(w as f64,h as f64));
            image.addRepresentation(&rep);
            Some(image)
        }
    });
    // SAFETY: main thread, valid NSImage or nil to restore the bundle icon.
    unsafe { app.setApplicationIconImage(image.as_deref()) };
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(target_os = "windows")]
    #[test]
    fn windows_icons_have_real_default_and_distinct_game_fallbacks() {
        let default = windows_icon(None, None);
        let dota = windows_icon(Some("dota2"), None);
        let raven = windows_icon(Some("ravenswatch"), None);
        assert!(default.width > 1 && default.rgba.iter().any(|n| *n != 0));
        assert_ne!(default.rgba, dota.rgba);
        assert_ne!(dota.rgba, raven.rgba);
        assert_eq!(default.rgba, windows_icon(Some("unknown-game"), None).rgba);
        let temp = tempfile::tempdir().unwrap();
        let p=crate::plugins::Installed {dir:temp.path().into(), manifest:serde_json::from_value(serde_json::json!({"id":"dota2","name":"Dota","version":"1.0.0","api":1,"target":crate::plugins::target(),"entrypoint":"plugin.exe"})).unwrap()};
        let custom = image::RgbaImage::from_pixel(16, 16, image::Rgba([19, 30, 41, 255]));
        custom.save(p.dir.join("buddy-icon.png")).unwrap();
        assert_eq!(
            windows_icon(Some("dota2"), Some(&p)).rgba,
            custom.into_raw()
        );
        std::fs::write(p.dir.join("buddy-icon.png"), b"bad image").unwrap();
        assert_eq!(windows_icon(Some("dota2"), Some(&p)).rgba, dota.rgba);
    }
    #[cfg(target_os = "windows")]
    #[test]
    fn every_game_window_carries_original_buddy_badge() {
        for id in [None, Some("unknown-game")] {
            assert_eq!(
                window_icon(id, None).rgba,
                windows_icon(id, None).rgba
            );
        }
        for id in ["dota2", "ravenswatch"] {
            let game = windows_icon(Some(id), None);
            let window = window_icon(Some(id), None);
            assert_eq!((game.width, game.height), (window.width, window.height));
            assert_ne!(game.rgba, window.rgba);
            let side = game.width as usize;
            let corner = side - side * 30 / 100 - 2 * (side / 96).max(1) - (side / 32).max(1);
            for y in 0..side {
                for x in 0..side {
                    if x < corner || y < corner {
                        let i = (y * side + x) * 4;
                        assert_eq!(&game.rgba[i..i + 4], &window.rgba[i..i + 4]);
                    }
                }
            }
            let brand = decode(include_bytes!("../assets/buddy.png")).unwrap();
            let badge_x = corner + (side / 96).max(1);
            let badge = image::imageops::resize(
                &image::RgbaImage::from_raw(brand.width, brand.height, brand.rgba).unwrap(),
                (side * 30 / 100) as u32,
                (side * 30 / 100) as u32,
                image::imageops::FilterType::Lanczos3,
            );
            let center = side * 30 / 200;
            let i = ((badge_x + center) * side + badge_x + center) * 4;
            assert_eq!(
                &window.rgba[i..i + 4],
                &badge.get_pixel(center as u32, center as u32).0
            );
            // The small Windows taskbar image still differs in the lower corner.
            let original = image::RgbaImage::from_raw(game.width, game.height, game.rgba).unwrap();
            let marked = image::RgbaImage::from_raw(window.width, window.height, window.rgba).unwrap();
            let original =
                image::imageops::resize(&original, 16, 16, image::imageops::FilterType::Lanczos3);
            let marked =
                image::imageops::resize(&marked, 16, 16, image::imageops::FilterType::Lanczos3);
            assert_ne!(original.get_pixel(13, 13), marked.get_pixel(13, 13));
        }
    }
    #[test]
    fn third_party_game_art_automatically_gets_badged() {
        let temp = tempfile::tempdir().unwrap();
        let game = crate::plugins::Installed {
            dir: temp.path().into(),
            manifest: serde_json::from_value(serde_json::json!({"id":"third-party","name":"Game","version":"1.0.0","api":1,"target":crate::plugins::target(),"entrypoint":"plugin.exe"})).unwrap(),
        };
        let original = image::RgbaImage::from_pixel(128, 128, image::Rgba([91, 24, 70, 255]));
        original.save(game.dir.join("buddy-icon.png")).unwrap();
        let plain = game_artwork(Some("third-party"), Some(&game)).unwrap();
        assert_eq!(plain.rgba, original.into_raw());
        let marked = window_icon(Some("third-party"), Some(&game));
        assert_ne!(marked.rgba, plain.rgba);
        assert_eq!(&marked.rgba[..4], &plain.rgba[..4]);
        assert_eq!(window_icon(None, Some(&game)).rgba, buddy_icon().rgba);
        assert_eq!(window_icon(Some("unknown-game"), Some(&game)).rgba, buddy_icon().rgba);
    }

    #[test]
    fn switch_icons_and_fall_back_for_broken_or_missing_art() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let path = dir.join("buddy-icon.png");
        assert!(load(dir).is_none());
        for colour in [[255, 0, 0, 255], [0, 255, 0, 127]] {
            let rgba = image::RgbaImage::from_pixel(32, 32, image::Rgba(colour));
            rgba.save(&path).unwrap();
            assert_eq!(load(dir).unwrap().rgba, rgba.as_raw().as_slice());
        }
        for (w, h) in [(12, 16), (1025, 1025)] {
            image::RgbaImage::new(w, h).save(&path).unwrap();
            assert!(load(dir).is_none());
        }
        std::fs::write(&path, b"broken").unwrap();
        assert!(load(dir).is_none());
        std::fs::File::create(path)
            .unwrap()
            .set_len(MAX_BYTES + 1)
            .unwrap();
        assert!(load(dir).is_none());
    }
}
