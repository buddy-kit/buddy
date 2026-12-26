use super::Bridge;
use egui::*;
use std::time::{Duration, Instant};
pub enum Paint<'a> {
    Check,
    Hide,
    Image {
        rgba: &'a [u8],
        size: [usize; 2],
        origin: [i32; 2],
        screen: [u16; 2],
    },
}
struct Vulkan {
    bridge: Bridge,
    ctx: Context,
    texture: Option<TextureHandle>,
}
impl Vulkan {
    fn new() -> anyhow::Result<Self> {
        let ctx = Context::default();
        Ok(Self {
            bridge: Bridge::start_at(
                ctx.clone(),
                super::ENDPOINT
                    .get()
                    .cloned()
                    .ok_or_else(|| anyhow::anyhow!("Missing endpoint"))?,
            )?,
            ctx,
            texture: None,
        })
    }
    fn draw(&mut self, cmd: Paint<'_>) -> bool {
        let input = self.bridge.take_input();
        if matches!(cmd, Paint::Hide)
            || !self.bridge.connected()
            || input.extent.contains(&0)
            || input.error.is_some()
        {
            self.bridge.hide();
            return false;
        }
        let Paint::Image {
            rgba,
            size,
            origin,
            screen,
        } = cmd
        else {
            return true;
        };
        if screen.contains(&0) {
            return false;
        }
        let image = ColorImage::from_rgba_unmultiplied(size, rgba);
        let texture = match &mut self.texture {
            Some(tex) => {
                tex.set(image, TextureOptions::LINEAR);
                tex
            }
            None => self.texture.insert(self.ctx.load_texture(
                "raven-hud",
                image,
                TextureOptions::LINEAR,
            )),
        };
        let scale = Vec2::new(
            input.extent[0] as f32 / screen[0] as f32,
            input.extent[1] as f32 / screen[1] as f32,
        );
        let size = vec2(size[0] as f32, size[1] as f32) * scale;
        let pos = vec2(origin[0] as f32, origin[1] as f32) * scale;
        let rect = Rect::from_min_size(Pos2::ZERO, size);
        let output = self.ctx.run(
            RawInput {
                screen_rect: Some(rect),
                ..Default::default()
            },
            |ctx| {
                ctx.layer_painter(LayerId::background()).image(
                    texture.id(),
                    rect,
                    Rect::from_min_max(pos2(0., 0.), pos2(1., 1.)),
                    Color32::WHITE,
                );
            },
        );
        self.bridge.publish(
            &self.ctx,
            output,
            [pos.x, pos.y],
            [size.x, size.y],
            false,
            Instant::now() + Duration::from_millis(200),
        );
        true
    }
}
pub fn paint(cmd: Paint<'_>) -> bool {
    thread_local! {static DRIVER:std::cell::RefCell<Option<Vulkan>>=const{std::cell::RefCell::new(None)};}
    DRIVER.with(|driver| {
        let mut d = driver.borrow_mut();
        if d.is_none() && !matches!(cmd, Paint::Hide) {
            match Vulkan::new() {
                Ok(v) => *d = Some(v),
                Err(e) => {
                    eprintln!("Vulkan: {e}");
                    return false;
                }
            }
        }
        d.as_mut().is_some_and(|v| v.draw(cmd))
    })
}

#[test]
fn raster_reaches_layer_with_origin_texture_and_passive_input() -> anyhow::Result<()> {
    use dk2b_overlay_wire as wire;
    use std::net::{Ipv4Addr, TcpStream};
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("bridge.json");
    let ctx = Context::default();
    let mut driver = Vulkan {
        bridge: Bridge::start_at(ctx.clone(), path.clone())?,
        ctx,
        texture: None,
    };
    let endpoint: wire::Endpoint = serde_json::from_slice(&std::fs::read(path)?)?;
    let mut sock = TcpStream::connect((Ipv4Addr::LOCALHOST, endpoint.port))?;
    sock.set_read_timeout(Some(Duration::from_secs(3)))?;
    let mut poll = || -> std::io::Result<wire::Frame> {
        wire::write(
            &mut sock,
            &wire::Input {
                token: endpoint.token.clone(),
                version: wire::VERSION,
                extent: [1600, 1200],
                ..Default::default()
            },
        )?;
        wire::read(&mut sock)
    };
    assert!(!driver.draw(Paint::Check));
    assert!(!poll()?.visible);
    assert!(driver.draw(Paint::Check));
    let pixels = [255u8; 32 * 24 * 4];
    assert!(driver.draw(Paint::Image {
        rgba: &pixels,
        origin: [40, 30],
        size: [32, 24],
        screen: [800, 600]
    }));
    let frame = poll()?;
    assert!(frame.visible && !frame.interactive && !frame.meshes.is_empty());
    assert_eq!(frame.origin, [80., 60.]);
    assert_eq!(frame.size, [64., 48.]);
    assert!(frame.textures.iter().any(|t| t.size == [32, 24]));
    assert!(!driver.draw(Paint::Hide));
    assert!(!poll()?.visible);
    Ok(())
}
