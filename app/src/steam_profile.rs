//! Optional local Steam display-name hint. Never use an account identifier,
//! login name or credential as Buddy's cryptographic profile identity.
use std::{io::Read, path::PathBuf};
#[derive(PartialEq, Eq)]
enum Token {
    Value(String),
    Open,
    Close,
}
fn tokenize(s: &str) -> Vec<Token> {
    let mut chars = s.chars().peekable();
    let mut out = Vec::new();
    while let Some(c) = chars.next() {
        match c {
            '{' => out.push(Token::Open),
            '}' => out.push(Token::Close),
            '/' if chars.peek() == Some(&'/') => {
                for c in chars.by_ref() {
                    if c == '\n' {
                        break;
                    }
                }
            }
            '"' => {
                let mut v = String::new();
                while let Some(c) = chars.next() {
                    if c == '"' {
                        break;
                    }
                    if c == '\\' && matches!(chars.peek(), Some('\\' | '"')) {
                        v.push(chars.next().unwrap());
                    } else {
                        v.push(c);
                    }
                }
                out.push(Token::Value(v));
            }
            _ => {}
        }
    }
    out
}
fn recent_account(text: &str) -> Option<(String, Option<String>)> {
    let tokens = tokenize(text);
    let mut depth = 0usize;
    let mut i = 0usize;
    let mut active: Option<(bool, u64, Option<String>, String)> = None;
    let mut best: Option<(bool, u64, Option<String>, String)> = None;
    let mut user_root = false;
    while i < tokens.len() {
        match &tokens[i] {
            Token::Value(key)
                if depth == 0
                    && key.eq_ignore_ascii_case("users")
                    && tokens.get(i + 1) == Some(&Token::Open) =>
            {
                user_root = true;
            }
            Token::Value(key)
                if user_root
                    && depth == 1
                    && key.len() == 17
                    && key.parse::<u64>().is_ok()
                    && tokens.get(i + 1) == Some(&Token::Open) =>
            {
                active = Some((false, 0, None, key.clone()));
            }
            Token::Value(key) if depth == 2 && active.is_some() => {
                if let Some(Token::Value(value)) = tokens.get(i + 1) {
                    let a = active.as_mut().unwrap();
                    if key.eq_ignore_ascii_case("PersonaName") {
                        a.2 = buddy_net::device_identity::normalize(value).ok();
                    } else if key.eq_ignore_ascii_case("MostRecent") {
                        a.0 = value == "1";
                    } else if key.eq_ignore_ascii_case("Timestamp") {
                        a.1 = value.parse().unwrap_or(0);
                    }
                    i += 1;
                }
            }
            Token::Open => depth += 1,
            Token::Close => {
                if depth == 2 {
                    if let Some(a) = active.take() {
                        if best.as_ref().is_none_or(|b| (a.0, a.1) > (b.0, b.1)) {
                            best = Some(a);
                        }
                    }
                }
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    user_root = false;
                }
            }
            _ => {}
        }
        i += 1;
    }
    best.map(|a| (a.3, a.2))
}
#[cfg(windows)]
fn registered_steam() -> Option<PathBuf> {
    use std::{ffi::OsString, os::windows::ffi::OsStringExt, ptr};
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW};
    let key = "Software\\Valve\\Steam\0"
        .encode_utf16()
        .collect::<Vec<_>>();
    let value = "SteamPath\0".encode_utf16().collect::<Vec<_>>();
    let mut buf = vec![0u16; 2048];
    let mut len = (buf.len() * 2) as u32;
    // SAFETY: bounded UTF-16 output buffer; read only the user's Steam install path.
    let result = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_SZ,
            ptr::null_mut(),
            buf.as_mut_ptr().cast(),
            &mut len,
        )
    };
    if result != 0 {
        return None;
    }
    let used = (len as usize / 2).min(buf.len());
    let end = buf[..used].iter().position(|v| *v == 0).unwrap_or(used);
    Some(PathBuf::from(OsString::from_wide(&buf[..end])))
}
fn roots() -> Vec<PathBuf> {
    let mut r = Vec::new();
    for key in ["STEAM_PATH", "DOKA_STEAM_DIR"] {
        if let Some(v) = std::env::var_os(key) {
            r.push(v.into());
        }
    }
    #[cfg(windows)]
    {
        if let Some(p) = registered_steam() {
            r.push(p);
        }
        for key in ["ProgramFiles(x86)", "ProgramFiles"] {
            if let Some(v) = std::env::var_os(key) {
                r.push(PathBuf::from(v).join("Steam"));
            }
        }
    }
    if let Some(base) = directories::BaseDirs::new() {
        let h = base.home_dir();
        #[cfg(target_os = "macos")]
        r.push(h.join("Library/Application Support/Steam"));
        #[cfg(target_os = "linux")]
        for p in [
            ".steam/steam",
            ".local/share/Steam",
            ".var/app/com.valvesoftware.Steam/.local/share/Steam",
        ] {
            r.push(h.join(p));
        }
        #[cfg(windows)]
        r.push(h.join(".steam/steam"));
    }
    r
}
fn local_account() -> Option<(PathBuf, String, Option<String>)> {
    for root in roots() {
        let path = root.join("config/loginusers.vdf");
        let Ok(file) = std::fs::File::open(path) else {
            continue;
        };
        let Ok(meta) = file.metadata() else {
            continue;
        };
        if !meta.is_file() || meta.len() > 1024 * 1024 {
            continue;
        }
        let mut s = String::new();
        if file.take(1024 * 1024 + 1).read_to_string(&mut s).is_ok() && s.len() <= 1024 * 1024 {
            // The account number is used solely to select its own local cached image;
            // it is never returned from the public profile API or sent over the network.
            if let Some((id, name)) = recent_account(&s) {
                return Some((root, id, name));
            }
        }
    }
    None
}
pub fn display_name() -> Option<String> {
    local_account().and_then(|(_, _, name)| name)
}
pub fn avatar() -> Option<eframe::egui::ColorImage> {
    let (root, id, _) = local_account()?;
    let directory = root.join("config/avatarcache");
    for extension in ["png", "jpg", "jpeg"] {
        let path = directory.join(format!("{id}.{extension}"));
        let Ok(meta) = path.symlink_metadata() else {
            continue;
        };
        if !meta.is_file() || meta.len() > 4 * 1024 * 1024 {
            continue;
        }
        let Ok(file) = std::fs::File::open(path) else {
            continue;
        };
        let mut bytes = Vec::new();
        if file
            .take(4 * 1024 * 1024 + 1)
            .read_to_end(&mut bytes)
            .is_err()
            || bytes.len() > 4 * 1024 * 1024
        {
            continue;
        }
        let Some(image) = decode_avatar(&bytes) else {
            continue;
        };
        return Some(image);
    }
    None
}
/// Only bounded pixels are published; Steam's account number and image metadata
/// never leave this installation. The network crate validates exact dimensions.
pub(crate) fn network_avatar(
    image: &eframe::egui::ColorImage,
) -> Option<buddy_net::social::Avatar> {
    let [w, h] = image.size;
    if w == 0 || h == 0 || w > 1024 || h > 1024 || image.pixels.len() != w * h {
        return None;
    }
    let rgba = image
        .pixels
        .iter()
        .flat_map(|p| p.to_srgba_unmultiplied())
        .collect();
    let rgba = image::RgbaImage::from_raw(w as u32, h as u32, rgba)?;
    let side = buddy_net::social::AVATAR_SIDE as u32;
    let small = image::imageops::resize(&rgba, side, side, image::imageops::FilterType::Lanczos3);
    buddy_net::social::Avatar::from_rgba(small.as_raw()).ok()
}
pub(crate) fn decode_avatar(bytes: &[u8]) -> Option<eframe::egui::ColorImage> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(1024);
    limits.max_image_height = Some(1024);
    limits.max_alloc = Some(16 * 1024 * 1024);
    reader.limits(limits);
    let img = reader
        .decode()
        .ok()?
        .resize_to_fill(64, 64, image::imageops::FilterType::Lanczos3)
        .into_rgba8();
    Some(eframe::egui::ColorImage::from_rgba_unmultiplied(
        [64, 64],
        img.as_raw(),
    ))
}
#[cfg(test)]
fn persona(text: &str) -> Option<String> {
    recent_account(text).and_then(|(_, name)| name)
}
#[test]
fn avatar_is_bounded_and_normalized() {
    let img = image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
        100,
        50,
        image::Rgba([1, 2, 3, 255]),
    ));
    let mut encoded = std::io::Cursor::new(Vec::new());
    img.write_to(&mut encoded, image::ImageFormat::Png).unwrap();
    let decoded = decode_avatar(encoded.get_ref()).unwrap();
    assert_eq!(decoded.size, [64, 64]);
    let published = network_avatar(&decoded).unwrap();
    assert_eq!(published.pixels().unwrap().len(), 32 * 32 * 4);
    assert_eq!(&published.pixels().unwrap()[..4], &[1, 2, 3, 255]);
    assert!(decode_avatar(b"invalid").is_none());
}
#[test]
fn uses_recent_persona_not_private_login() {
    let s = r#""users" { "76561197960265729" { "PersonaName" "OldDisplay" "AccountName" "private-login" "Timestamp" "999" "MostRecent" "0" } "76561197960265730" { "PersonaName" "CurrentDisplay" "Timestamp" "1" "MostRecent" "1" } }"#;
    assert_eq!(persona(s).as_deref(), Some("CurrentDisplay"));
    assert_eq!(
        persona(&s.replace(r#""PersonaName" "CurrentDisplay""#, "")),
        None
    );
    assert_eq!(
        persona(
            r#""users" {"76561197960265729" {"AccountName" "private-login" "MostRecent" "1"}}"#
        ),
        None
    );
}
