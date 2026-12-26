//! Window identity belongs to the active plugin, including while managing games.
use eframe::egui;
use std::{io::Read, path::Path};

const MAX_BYTES: u64 = 2 * 1024 * 1024;

fn load(dir: &Path) -> Option<egui::IconData> {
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

pub fn apply(ctx: &egui::Context, plugin: Option<&crate::plugins::Installed>) {
    let title = plugin.map_or_else(
        || "Buddy".into(),
        |p| format!("Buddy · {}", p.manifest.name),
    );
    ctx.send_viewport_cmd(egui::ViewportCommand::Title(title));
    let icon = plugin.and_then(|p| load(&p.dir));
    #[cfg(target_os = "macos")]
    dock(icon);
    #[cfg(not(target_os = "macos"))]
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
