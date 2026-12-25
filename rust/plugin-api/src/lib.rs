//! Experimental embedded native-egui transport. Version 1 exchanges values, not Rust objects or pointers.
//! Each game runs its own process and Context; the host owns the desktop surface.
use egui::{CursorIcon, Mesh, RawInput, Rect, TexturesDelta};
use serde::{Deserialize, Serialize};
use std::io::{self, Read, Write};
pub const PROTOCOL: u32 = 1;
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Request {
    Render { protocol: u32, input: RawInput },
    Exit,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Frame {
    pub protocol: u32,
    pub meshes: Vec<(Rect, Mesh)>,
    pub textures: TexturesDelta,
    pub cursor: CursorIcon,
    pub wants_keyboard: bool,
}
/// Render one game-specific egui frame. Native secondary viewports belong to a
/// future host surface adapter; the independently launchable plugin retains them.
pub fn render(ctx: &egui::Context, input: RawInput, mut draw: impl FnMut(&egui::Context)) -> Frame {
    ctx.set_embed_viewports(false);
    let full = ctx.run(input, |ctx| draw(ctx));
    let meshes = ctx
        .tessellate(full.shapes, full.pixels_per_point)
        .into_iter()
        .filter_map(|p| match p.primitive {
            egui::epaint::Primitive::Mesh(m) => Some((p.clip_rect, m)),
            _ => None,
        })
        .collect();
    Frame {
        protocol: PROTOCOL,
        meshes,
        textures: full.textures_delta,
        cursor: full.platform_output.cursor_icon,
        wants_keyboard: ctx.wants_keyboard_input(),
    }
}
pub fn request(out: &mut impl Write, req: &Request) -> io::Result<()> {
    dk2b_overlay_wire::write(out, req)?;
    out.flush()
}
pub fn receive(input: &mut impl Read) -> io::Result<Frame> {
    let frame: Frame = dk2b_overlay_wire::read(input)?;
    if frame.protocol != PROTOCOL || frame.meshes.iter().any(|(_, m)| !m.is_valid()) {
        return Err(io::Error::other("invalid plugin UI frame"));
    }
    Ok(frame)
}
pub fn run(
    ctx: &egui::Context,
    mut input: impl Read,
    mut output: impl Write,
    mut draw: impl FnMut(&egui::Context),
) -> io::Result<()> {
    loop {
        match dk2b_overlay_wire::read::<Request>(&mut input) {
            Ok(Request::Render { protocol, input }) if protocol == PROTOCOL => {
                let frame = render(ctx, input, &mut draw);
                dk2b_overlay_wire::write(&mut output, &frame)?;
                output.flush()?;
            }
            Ok(Request::Exit) => return Ok(()),
            Ok(_) => return Err(io::Error::other("incompatible plugin UI protocol")),
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(()),
            Err(e) => return Err(e),
        }
    }
}
/// Dedicated pipes; game logging must be sent to stderr, not stdout.
pub fn serve(ctx: &egui::Context, draw: impl FnMut(&egui::Context)) -> io::Result<()> {
    run(ctx, io::stdin().lock(), io::stdout().lock(), draw)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn two_native_egui_frames_roundtrip_with_texture_and_mesh() {
        let ctx = egui::Context::default();
        let mut requests = Vec::new();
        for _ in 0..2 {
            request(
                &mut requests,
                &Request::Render {
                    protocol: PROTOCOL,
                    input: RawInput {
                        screen_rect: Some(Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(640., 480.),
                        )),
                        ..Default::default()
                    },
                },
            )
            .unwrap();
        }
        request(&mut requests, &Request::Exit).unwrap();
        let mut frames = Vec::new();
        run(&ctx, requests.as_slice(), &mut frames, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.heading("Game owns its own UI");
            });
        })
        .unwrap();
        let mut bytes = frames.as_slice();
        let first = receive(&mut bytes).unwrap();
        let second = receive(&mut bytes).unwrap();
        assert!(!first.meshes.is_empty());
        assert!(!first.textures.set.is_empty());
        assert!(!second.meshes.is_empty());
        assert!(bytes.is_empty());
    }
}
