//! Experimental embedded native-egui transport. Version 1 exchanges values, not Rust objects or pointers.
//! Each game runs its own process and Context; the host owns the desktop surface.
use egui::{CursorIcon, Mesh, RawInput, Rect, TexturesDelta};
use serde::{Deserialize, Serialize};
use std::io::{self, Read, Write};
pub const PROTOCOL: u32 = 1;
pub mod notifications;
pub use buddy_widgets::keyboard;
pub mod share;
pub mod build;
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Request {
    Render {
        protocol: u32,
        input: RawInput,
    },
    Exit,
    // Opt in via buddy-window.json. Keep the two original discriminants stable.
    Window {
        protocol: u32,
        input: RawInput,
        closing: bool,
        multiple: bool,
    },
    // Only sent to games opting into shared_settings in buddy-window.json.
    SettingsWindow {
        protocol: u32,
        input: RawInput,
        closing: bool,
        multiple: bool,
        general: General,
    },
    // Sent only after a plugin explicitly opts in to network_host_v1.
    NetworkWindow {
        protocol: u32,
        input: RawInput,
        closing: bool,
        multiple: bool,
        general: General,
        mode: NetworkMode,
    },
    // Explicit sidecar capability. Never send to old API-1 packages.
    NotifyRender {
        protocol: u32,
        input: RawInput,
    },
    NotifyWindow {
        protocol: u32,
        input: RawInput,
        closing: bool,
        multiple: bool,
        general: Option<General>,
        mode: Option<NetworkMode>,
    },
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Frame {
    pub protocol: u32,
    pub meshes: Vec<(Rect, Mesh)>,
    pub textures: TexturesDelta,
    pub cursor: CursorIcon,
    pub wants_keyboard: bool,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct WindowFrame {
    pub frame: Frame,
    pub next_ms: u64,
    pub clipboard: Option<String>,
    pub open_games: bool,
    pub close_allowed: bool,
}

#[derive(Clone, Copy, PartialEq, Debug, Default, Serialize, Deserialize)]
pub struct General {
    pub scale_step: i8,
    pub prerelease: bool,
}

impl General {
    pub fn percent(self) -> i32 {
        100 + i32::from(self.scale_step.clamp(-2, 4)) * 5
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NetworkMode {
    Standalone,
    Embedded,
    Disabled,
}
impl NetworkMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Standalone => "Always available",
            Self::Embedded => "While Buddy is open",
            Self::Disabled => "Disabled",
        }
    }
}
pub fn network_mode(ctx: &egui::Context) -> Option<NetworkMode> {
    ctx.data(|d| d.get_temp(egui::Id::new("buddy.network.mode")))
}
pub fn open_network(ctx: &egui::Context) {
    ctx.data_mut(|d| d.insert_temp(egui::Id::new("buddy.network.open"), true));
}
pub type NotificationFrame = (
    WindowFrame,
    Option<General>,
    bool,
    Vec<notifications::Notice>,
);
pub fn receive_notifications(input: &mut impl Read) -> io::Result<NotificationFrame> {
    let output: NotificationFrame = dk2b_overlay_wire::read(input)?;
    validate(&output.0.frame)?;
    if output.3.len() > notifications::MAX_NOTICES || output.3.iter().any(|n| !n.valid()) {
        return Err(io::Error::other("invalid plugin notifications"));
    }
    Ok(output)
}

pub fn receive_network(input: &mut impl Read) -> io::Result<(WindowFrame, Option<General>, bool)> {
    let output: (WindowFrame, Option<General>, bool) = dk2b_overlay_wire::read(input)?;
    validate(&output.0.frame)?;
    Ok(output)
}

pub fn general(ctx: &egui::Context) -> Option<General> {
    ctx.data(|d| d.get_temp(egui::Id::new("buddy.general")))
}

pub fn update_general(ctx: &egui::Context, value: General) {
    ctx.data_mut(|d| d.insert_temp(egui::Id::new("buddy.general.change"), value));
}

pub fn receive_settings(input: &mut impl Read) -> io::Result<(WindowFrame, Option<General>)> {
    let output: (WindowFrame, Option<General>) = dk2b_overlay_wire::read(input)?;
    validate(&output.0.frame)?;
    Ok(output)
}

pub fn window_mode(ctx: &egui::Context) -> Option<bool> {
    ctx.data(|d| d.get_temp(egui::Id::new("buddy.window.multiple")))
}
pub fn open_games(ctx: &egui::Context) {
    ctx.data_mut(|d| d.insert_temp(egui::Id::new("buddy.window.games"), true));
}
pub fn receive_window(input: &mut impl Read) -> io::Result<WindowFrame> {
    let output: WindowFrame = dk2b_overlay_wire::read(input)?;
    validate(&output.frame)?;
    Ok(output)
}

/// Render one game-specific egui frame. Native secondary viewports belong to a
/// future host surface adapter; the independently launchable plugin retains them.
pub fn render(ctx: &egui::Context, input: RawInput, mut draw: impl FnMut(&egui::Context)) -> Frame {
    window_frame(ctx, input, false, &mut draw).frame
}
fn window_frame(
    ctx: &egui::Context,
    input: RawInput,
    closing: bool,
    mut draw: impl FnMut(&egui::Context),
) -> WindowFrame {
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
    let viewport = full.viewport_output.get(&egui::ViewportId::ROOT);
    let cancel = viewport.is_some_and(|v| {
        v.commands
            .iter()
            .any(|c| matches!(c, egui::ViewportCommand::CancelClose))
    });
    let next_ms = viewport.map_or(250, |v| v.repaint_delay.as_millis().min(500) as u64);
    let clipboard = full
        .platform_output
        .commands
        .into_iter()
        .find_map(|cmd| match cmd {
            egui::OutputCommand::CopyText(text) => Some(text),
            _ => None,
        });
    let open_games = ctx.data_mut(|d| {
        d.remove_temp::<bool>(egui::Id::new("buddy.window.games"))
            .unwrap_or_default()
    });
    WindowFrame {
        next_ms,
        clipboard,
        open_games,
        close_allowed: closing && !cancel,
        frame: Frame {
            protocol: PROTOCOL,
            meshes,
            textures: full.textures_delta,
            cursor: full.platform_output.cursor_icon,
            wants_keyboard: ctx.wants_keyboard_input(),
        },
    }
}
pub fn request(out: &mut impl Write, req: &Request) -> io::Result<()> {
    dk2b_overlay_wire::write(out, req)?;
    out.flush()
}
pub fn receive(input: &mut impl Read) -> io::Result<Frame> {
    let frame: Frame = dk2b_overlay_wire::read(input)?;
    validate(&frame)?;
    Ok(frame)
}
fn validate(frame: &Frame) -> io::Result<()> {
    if frame.protocol != PROTOCOL || frame.meshes.iter().any(|(_, m)| !m.is_valid()) {
        return Err(io::Error::other("invalid plugin UI frame"));
    }
    Ok(())
}
pub fn run(
    ctx: &egui::Context,
    input: impl Read,
    output: impl Write,
    draw: impl FnMut(&egui::Context),
) -> io::Result<()> {
    run_with_input(ctx, input, output, |_, _| {}, draw)
}

pub fn run_with_input(
    ctx: &egui::Context,
    mut input: impl Read,
    mut output: impl Write,
    mut before: impl FnMut(&egui::Context, &mut RawInput),
    mut draw: impl FnMut(&egui::Context),
) -> io::Result<()> {
    loop {
        let request = dk2b_overlay_wire::read::<Request>(&mut input);
        let notify = matches!(
            request,
            Ok(Request::NotifyRender { .. } | Request::NotifyWindow { .. })
        );
        notifications::negotiate(ctx, notify);
        let network = matches!(
            request,
            Ok(Request::NetworkWindow { .. } | Request::NotifyWindow { mode: Some(_), .. })
        );
        let request = match request {
            Ok(Request::NotifyRender { protocol, input }) => {
                Ok(Request::Render { protocol, input })
            }
            Ok(Request::NotifyWindow {
                protocol,
                input,
                closing,
                multiple,
                general,
                mode,
            }) => {
                if let Some(mode) = mode {
                    ctx.data_mut(|d| d.insert_temp(egui::Id::new("buddy.network.mode"), mode));
                }
                match general {
                    Some(general) => Ok(Request::SettingsWindow {
                        protocol,
                        input,
                        closing,
                        multiple,
                        general,
                    }),
                    None => Ok(Request::Window {
                        protocol,
                        input,
                        closing,
                        multiple,
                    }),
                }
            }
            Ok(Request::NetworkWindow {
                protocol,
                input,
                closing,
                multiple,
                general,
                mode,
            }) => {
                ctx.data_mut(|d| d.insert_temp(egui::Id::new("buddy.network.mode"), mode));
                Ok(Request::SettingsWindow {
                    protocol,
                    input,
                    closing,
                    multiple,
                    general,
                })
            }
            req => req,
        };
        let shared = matches!(request, Ok(Request::SettingsWindow { .. }));
        if let Ok(Request::SettingsWindow { general, .. }) = &request {
            ctx.data_mut(|d| d.insert_temp(egui::Id::new("buddy.general"), *general));
        }
        #[cfg(target_os = "macos")]
        match &request {
            Ok(
                Request::Window { input, closing, .. }
                | Request::SettingsWindow { input, closing, .. },
            ) => hosted_macos::hosted_frame(input.focused && !closing),
            Ok(Request::Render { input, .. }) => hosted_macos::hosted_frame(input.focused),
            _ => {}
        }
        match request {
            Ok(Request::Render { protocol, input }) if protocol == PROTOCOL => {
                if notify {
                    let mut frame = window_frame(ctx, input, false, &mut draw);
                    frame.next_ms = 33;
                    dk2b_overlay_wire::write(
                        &mut output,
                        &(frame, None::<General>, false, notifications::drain(ctx)),
                    )?;
                } else {
                    let frame = render(ctx, input, &mut draw);
                    dk2b_overlay_wire::write(&mut output, &frame)?;
                }
                output.flush()?;
            }
            Ok(Request::SettingsWindow {
                protocol,
                mut input,
                closing,
                multiple,
                ..
            })
            | Ok(Request::Window {
                protocol,
                mut input,
                closing,
                multiple,
            }) if protocol == PROTOCOL => {
                ctx.data_mut(|d| d.insert_temp(egui::Id::new("buddy.window.multiple"), multiple));
                if closing {
                    input
                        .viewports
                        .entry(egui::ViewportId::ROOT)
                        .or_default()
                        .events
                        .push(egui::ViewportEvent::Close);
                }
                before(ctx, &mut input);
                let frame = window_frame(ctx, input, closing, &mut draw);
                if notify {
                    let change = if shared {
                        ctx.data_mut(|d| {
                            d.remove_temp::<General>(egui::Id::new("buddy.general.change"))
                        })
                    } else {
                        None
                    };
                    let open = network
                        && ctx
                            .data_mut(|d| {
                                d.remove_temp::<bool>(egui::Id::new("buddy.network.open"))
                            })
                            .unwrap_or_default();
                    dk2b_overlay_wire::write(
                        &mut output,
                        &(frame, change, open, notifications::drain(ctx)),
                    )?;
                } else if shared {
                    let change = ctx.data_mut(|d| {
                        d.remove_temp::<General>(egui::Id::new("buddy.general.change"))
                    });
                    if network {
                        let open = ctx
                            .data_mut(|d| {
                                d.remove_temp::<bool>(egui::Id::new("buddy.network.open"))
                            })
                            .unwrap_or_default();
                        dk2b_overlay_wire::write(&mut output, &(frame, change, open))?;
                    } else {
                        dk2b_overlay_wire::write(&mut output, &(frame, change))?;
                    }
                } else {
                    dk2b_overlay_wire::write(&mut output, &frame)?;
                }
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

#[test]
fn window_close_and_settings_commands_survive_transport() {
    let ctx = egui::Context::default();
    let mut requests = vec![];
    for _ in 0..2 {
        request(
            &mut requests,
            &Request::Window {
                protocol: PROTOCOL,
                input: Default::default(),
                closing: true,
                multiple: true,
            },
        )
        .unwrap();
    }
    request(&mut requests, &Request::Exit).unwrap();
    let mut bytes = vec![];
    let mut busy = true;
    run(&ctx, &requests[..], &mut bytes, |ctx| {
        assert_eq!(window_mode(ctx), Some(true));
        assert!(ctx.input(|i| i.viewport().close_requested()));
        if busy {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            busy = false;
        } else {
            ctx.copy_text("peer".into());
            open_games(ctx);
        }
    })
    .unwrap();
    let mut stream = &bytes[..];
    assert!(!receive_window(&mut stream).unwrap().close_allowed);
    let frame = receive_window(&mut stream).unwrap();
    assert!(frame.close_allowed && frame.open_games);
    assert_eq!(frame.clipboard.as_deref(), Some("peer"));
}

#[test]
fn shared_preferences_round_trip_only_on_opted_in_windows() {
    let ctx = egui::Context::default();
    let mut requests = vec![];
    request(
        &mut requests,
        &Request::SettingsWindow {
            protocol: PROTOCOL,
            input: Default::default(),
            closing: false,
            multiple: false,
            general: General {
                scale_step: 1,
                prerelease: false,
            },
        },
    )
    .unwrap();
    request(&mut requests, &Request::Exit).unwrap();
    let mut bytes = vec![];
    run(&ctx, &requests[..], &mut bytes, |ctx| {
        let mut prefs = general(ctx).unwrap();
        assert_eq!(prefs.percent(), 105);
        prefs.scale_step = 4;
        prefs.prerelease = true;
        update_general(ctx, prefs);
    })
    .unwrap();
    let (_, change) = receive_settings(&mut &bytes[..]).unwrap();
    let prefs = change.unwrap();
    assert!(prefs.prerelease);
    assert_eq!(prefs.percent(), 120);
}

#[test]
fn network_window_only_requests_the_host_chooser() {
    let ctx = egui::Context::default();
    let mut requests = vec![];
    for mode in [
        NetworkMode::Standalone,
        NetworkMode::Embedded,
        NetworkMode::Disabled,
    ] {
        request(
            &mut requests,
            &Request::NetworkWindow {
                protocol: PROTOCOL,
                input: Default::default(),
                closing: false,
                multiple: false,
                general: General::default(),
                mode,
            },
        )
        .unwrap();
    }
    request(&mut requests, &Request::Exit).unwrap();
    let mut bytes = vec![];
    run(&ctx, &requests[..], &mut bytes, |ctx| {
        if network_mode(ctx) == Some(NetworkMode::Embedded) {
            open_network(ctx);
        }
    })
    .unwrap();
    let mut input = &bytes[..];
    for expected in [false, true, false] {
        let (_, prefs, open) = receive_network(&mut input).unwrap();
        assert_eq!(open, expected);
        assert!(prefs.is_none());
    }
}

#[test]
fn notifications_negotiation_preserves_legacy_frames_and_bounds_queue() {
    use notifications::{Kind, Notice};
    let ctx = egui::Context::default();
    let mut requests = vec![];
    for req in [
        Request::Render {
            protocol: PROTOCOL,
            input: Default::default(),
        },
        Request::NotifyRender {
            protocol: PROTOCOL,
            input: Default::default(),
        },
        Request::NotifyWindow {
            protocol: PROTOCOL,
            input: Default::default(),
            closing: false,
            multiple: true,
            general: Some(General::default()),
            mode: Some(NetworkMode::Embedded),
        },
        Request::Exit,
    ] {
        request(&mut requests, &req).unwrap();
    }
    let mut frames = vec![];
    let mut n = 0;
    run(&ctx, &requests[..], &mut frames, |ctx| {
        let notice = Notice::new(Kind::Success, "Hello");
        assert_eq!(notifications::send(ctx, notice.clone()), n > 0);
        assert_eq!(notifications::send(ctx, notice.clone()), n > 0);
        if n > 0 {
            for i in 0..20 {
                notifications::send(ctx, Notice::new(Kind::Info, format!("Event {i}")));
            }
        }
        if n == 2 {
            open_network(ctx);
            ctx.copy_text("sample".into());
        }
        n += 1;
    })
    .unwrap();
    let mut bytes = frames.as_slice();
    receive(&mut bytes).unwrap();
    let (_, _, open, list) = receive_notifications(&mut bytes).unwrap();
    assert!(!open);
    assert_eq!(list.len(), notifications::MAX_NOTICES);
    let (frame, _, open, list) = receive_notifications(&mut bytes).unwrap();
    assert!(open);
    assert_eq!(frame.clipboard.as_deref(), Some("sample"));
    assert_eq!(list[0].message, "Hello");
    assert!(bytes.is_empty());
    let huge = Notice::new(Kind::Warning, "é".repeat(1000));
    assert!(huge.valid() && huge.message.len() <= notifications::MAX_MESSAGE_BYTES);
}

#[cfg(target_os = "macos")]
mod hosted_macos;
