//! Desktop side of the Vulkan paint bridge and per-launch loader setup.
use anyhow::{Context, Result};
use dk2b_overlay_wire as wire;
use std::{
    collections::HashMap,
    net::TcpListener,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

#[derive(Default)]
pub struct Incoming {
    pub extent: [u32; 2],
    pub events: Vec<egui::Event>,
    pub last_seen: Option<Instant>,
    pub error: Option<String>,
    repaint_at: Option<Instant>,
}
pub struct Bridge {
    incoming: Arc<Mutex<Incoming>>,
    frame: Arc<Mutex<Arc<wire::Frame>>>,
    stop: Arc<AtomicBool>,
    textures: HashMap<egui::TextureId, Arc<wire::Texture>>,
    texture_version: u64,
    sequence: u64,
    cached_textures: Arc<wire::Textures>,
    freed: bool,
}
impl Drop for Bridge {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}
impl Bridge {
    pub fn start(ctx: egui::Context) -> Result<Self> {
        let path = wire::endpoint_path().context("Cannot find Vulkan bridge directory")?;
        Self::start_at(ctx, path)
    }
    pub fn start_raven(ctx: egui::Context) -> Result<Self> {
        Self::start_at(
            ctx,
            wire::raven_endpoint().context("No Ravenswatch bridge directory")?,
        )
    }
    pub fn start_at(ctx: egui::Context, path: std::path::PathBuf) -> Result<Self> {
        std::fs::create_dir_all(path.parent().unwrap())?;
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        let endpoint = wire::Endpoint {
            port: listener.local_addr()?.port(),
            token: uuid::Uuid::new_v4().to_string(),
            version: wire::VERSION,
        };
        use std::io::Write;
        let mut file = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
        file.write_all(&serde_json::to_vec(&endpoint)?)?;
        file.persist(&path)?;
        let incoming = Arc::new(Mutex::new(Incoming::default()));
        let frame = Arc::new(Mutex::new(Arc::new(wire::Frame {
            pixels_per_point: 1.,
            ..Default::default()
        })));
        let stop = Arc::new(AtomicBool::new(false));
        let (input_worker, frame_worker, stopped) = (incoming.clone(), frame.clone(), stop.clone());
        std::thread::spawn(move || {
            while !stopped.load(Ordering::Acquire) {
                let (mut socket, _) = match listener.accept() {
                    Ok(s) => s,
                    Err(_) => {
                        std::thread::sleep(Duration::from_millis(25));
                        continue;
                    }
                };
                // Winsock inherits the listener's nonblocking mode on accept.
                // The worker reads length-prefixed messages with read_exact,
                // including the idle time between two game frames.
                if socket.set_nonblocking(false).is_err() {
                    continue;
                }
                let _ = socket.set_read_timeout(Some(Duration::from_secs(5)));
                let _ = socket.set_write_timeout(Some(Duration::from_millis(700)));
                let _ = socket.set_nodelay(true);
                let mut previous: Option<Arc<wire::Frame>> = None;
                let mut last_wake = Instant::now();
                let trace = std::env::var_os("DK2B_VULKAN_TRACE").is_some();
                let mut last_status = None;
                while !stopped.load(Ordering::Acquire) {
                    let request: wire::Input = match wire::read(&mut socket) {
                        Ok(r) => r,
                        Err(error) => {
                            if trace {
                                eprintln!("Vulkan bridge input: {error}");
                            }
                            break;
                        }
                    };
                    if request.token != endpoint.token
                        || request.version != wire::VERSION
                        || request.events.len() > 512
                    {
                        break;
                    }
                    let wake = {
                        if let Some(error) = &request.error {
                            eprintln!("Vulkan layer: {error}");
                        }
                        let mut input = input_worker.lock().unwrap_or_else(|e| e.into_inner());
                        let wake = previous.is_none()
                            || input.extent != request.extent
                            || !request.events.is_empty()
                            || request.error.is_some()
                            || input.repaint_at.is_some_and(|at| Instant::now() >= at)
                            || last_wake.elapsed() >= Duration::from_millis(100);
                        if wake {
                            input.repaint_at = None;
                        }
                        input.extent = request.extent;
                        if input.events.len() + request.events.len() <= 1024 {
                            input.events.extend(request.events);
                        }
                        input.last_seen = Some(Instant::now());
                        if request.error.is_some() {
                            input.error = request.error;
                        }
                        wake
                    };
                    if wake {
                        last_wake = Instant::now();
                        ctx.request_repaint();
                    }
                    let frame = frame_worker
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .clone();
                    if trace {
                        let status = (
                            request.extent,
                            frame.visible,
                            frame.interactive,
                            frame.meshes.is_empty(),
                            frame.texture_version,
                        );
                        if last_status != Some(status) {
                            eprintln!(
                                "Vulkan HUD: extent={:?} visible={} mouse={} meshes={} textures={} atlas_bytes={} origin={:?} size={:?}",
                                request.extent,
                                frame.visible,
                                frame.interactive,
                                frame.meshes.len(),
                                frame.textures.len(),
                                frame.textures.iter().map(|t| t.rgba.len()).sum::<usize>(),
                                frame.origin,
                                frame.size
                            );
                            last_status = Some(status);
                        }
                    }
                    let next = frame.delta(previous.as_deref());
                    let result = wire::write(&mut socket, &next);
                    if let Err(error) = result {
                        if trace {
                            eprintln!("Vulkan bridge output: {error}");
                        }
                        break;
                    }
                    previous = Some(frame);
                }
            }
            // Do not remove an endpoint published by a newer desktop session.
            if std::fs::read(&path)
                .ok()
                .and_then(|b| serde_json::from_slice::<wire::Endpoint>(&b).ok())
                .is_some_and(|e| e.token == endpoint.token)
            {
                let _ = std::fs::remove_file(path);
            }
        });
        Ok(Self {
            incoming,
            frame,
            stop,
            textures: HashMap::new(),
            texture_version: 0,
            sequence: 0,
            cached_textures: Arc::default(),
            freed: false,
        })
    }
    pub fn take_input(&mut self) -> Incoming {
        let mut i = self.incoming.lock().unwrap_or_else(|e| e.into_inner());
        Incoming {
            extent: i.extent,
            events: std::mem::take(&mut i.events),
            last_seen: i.last_seen,
            error: i.error.take(),
            repaint_at: None,
        }
    }
    pub fn connected(&self) -> bool {
        self.incoming.lock().is_ok_and(|i| {
            i.last_seen
                .is_some_and(|t| t.elapsed() < Duration::from_secs(2))
        })
    }
    pub fn extent(&self) -> Option<[u32; 2]> {
        self.incoming.lock().ok().map(|input| input.extent)
    }
    pub fn hide(&self) {
        if let Ok(mut frame) = self.frame.lock() {
            if frame.visible {
                let mut next = (**frame).clone();
                next.visible = false;
                next.interactive = false;
                *frame = Arc::new(next);
            }
        }
    }
    pub fn publish(
        &mut self,
        ctx: &egui::Context,
        output: egui::FullOutput,
        origin: [f32; 2],
        size: [f32; 2],
        interactive: bool,
        repaint_at: Instant,
    ) {
        self.incoming
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .repaint_at = Some(repaint_at);
        let changed = self.freed || !output.textures_delta.set.is_empty();
        for (id, delta) in output.textures_delta.set {
            let egui::ImageData::Color(image) = delta.image;
            let update = Arc::new(wire::Texture {
                id,
                size: image.size,
                rgba: image.pixels.iter().flat_map(|p| p.to_array()).collect(),
                options: delta.options,
                pos: delta.pos,
                change: None,
            });
            if let Ok(texture) = update.apply(self.textures.get(&id)) {
                self.textures.insert(id, texture);
            }
        }
        // Keep antialiasing and font geometry at the settled DPI while the
        // shader applies the current wheel zoom on every input event.
        let primitives = ctx.tessellate(output.shapes, ctx.pixels_per_point());
        let meshes = primitives
            .into_iter()
            .filter_map(|p| match p.primitive {
                egui::epaint::Primitive::Mesh(m) => Some((p.clip_rect, Arc::new(m))),
                _ => None,
            })
            .collect();
        if changed {
            self.texture_version += 1;
            self.cached_textures = Arc::new(self.textures.values().cloned().collect());
        }
        let textures = self.cached_textures.clone();
        let mut popup_rects = Vec::new();
        if interactive {
            let layers = ctx.memory(|m| m.areas().visible_layer_ids());
            for layer in layers {
                if matches!(layer.order, egui::Order::Middle | egui::Order::Foreground)
                    && layer.id != egui::Id::new("overlay_canvas")
                    && let Some(area) = egui::containers::AreaState::load(ctx, layer.id)
                    && area.interactable
                {
                    let rect = area.rect();
                    let scale = output.pixels_per_point;
                    let offset = egui::vec2(origin[0], origin[1]);
                    popup_rects.push(egui::Rect::from_min_max(
                        rect.min * scale + offset,
                        rect.max * scale + offset,
                    ));
                }
            }
        }
        self.sequence += 1;
        let frame = wire::Frame {
            sequence: self.sequence,
            visible: true,
            interactive,
            popup_rects,
            wants_keyboard: interactive && ctx.wants_keyboard_input(),
            pixels_per_point: output.pixels_per_point,
            origin,
            size,
            opacity: 1.,
            meshes: Arc::new(meshes),
            texture_version: self.texture_version,
            textures,
            ..Default::default()
        };
        *self.frame.lock().unwrap_or_else(|e| e.into_inner()) = Arc::new(frame);
        // This frame may still use the freed textures. Retire them on the next publish.
        self.freed = !output.textures_delta.free.is_empty();
        for id in output.textures_delta.free {
            self.textures.remove(&id);
        }
    }
}

mod raster;
pub use raster::{Paint, paint};

static ENDPOINT: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();

pub fn available(dir: &std::path::Path) -> bool {
    dir.join("buddy.json").is_file() && dir.join("libdk2b_vulkan_layer.so").is_file()
}

/// Configure one recorder process and its game child. Leave other games alone.
pub fn prepare_ravenswatch(
    command: &mut std::process::Command,
    dir: &std::path::Path,
    endpoint: std::path::PathBuf,
) -> Result<()> {
    anyhow::ensure!(available(dir), "Missing Buddy Vulkan layer");
    let existing = std::env::var_os("VK_ADD_IMPLICIT_LAYER_PATH");
    let paths = std::env::join_paths(
        std::iter::once(dir.canonicalize()?).chain(existing.iter().flat_map(std::env::split_paths)),
    )?;
    ENDPOINT
        .set(endpoint.clone())
        .map_err(|_| anyhow::anyhow!("Already configured"))?;
    command
        .env("VK_ADD_IMPLICIT_LAYER_PATH", paths)
        .env("BUDDY_VULKAN", "1")
        .env("BUDDY_RAVEN_ENDPOINT", endpoint);
    Ok(())
}

#[test]
fn layer_is_opt_in_and_scoped_to_child() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path();
    let mut child = std::process::Command::new("probe");
    let endpoint = path.join("socket.json");
    assert!(prepare_ravenswatch(&mut child, path, endpoint.clone()).is_err());
    assert_eq!(child.get_envs().count(), 0);
    for name in ["buddy.json", "libdk2b_vulkan_layer.so"] {
        std::fs::write(path.join(name), [])?;
    }
    prepare_ravenswatch(&mut child, path, endpoint.clone())?;
    let vars: std::collections::BTreeMap<_, _> = child.get_envs().collect();
    assert_eq!(
        vars[std::ffi::OsStr::new("BUDDY_RAVEN_ENDPOINT")],
        Some(endpoint.as_os_str())
    );
    assert_eq!(
        vars[std::ffi::OsStr::new("BUDDY_VULKAN")],
        Some("1".as_ref())
    );
    Ok(())
}
