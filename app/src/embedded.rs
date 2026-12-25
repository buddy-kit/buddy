//! Experimental renderer for the independently dispatched game UI process.
use crate::plugins::Installed;
use buddy_plugin_api::{Frame, Request};
use eframe::egui::{self, Event, TextureHandle, TextureId};
use std::{
    collections::BTreeMap,
    process::{Command, Stdio},
    sync::mpsc,
    time::Duration,
};

pub struct Preview {
    pub name: String,
    pub id: String,
    tx: mpsc::Sender<Request>,
    rx: mpsc::Receiver<Result<Frame, String>>,
    pending: bool,
    events: Vec<Event>,
    textures: BTreeMap<TextureId, TextureHandle>,
    frame: Option<Frame>,
    error: Option<String>,
    pointer_down: bool,
}
impl Drop for Preview {
    fn drop(&mut self) {
        let _ = self.tx.send(Request::Exit);
    }
}
impl Preview {
    pub fn spawn(plugin: &Installed, ctx: &egui::Context) -> anyhow::Result<Self> {
        let mut child = Command::new(plugin.dir.join(&plugin.manifest.entrypoint))
            .arg("--buddy-plugin-ui")
            .current_dir(&plugin.dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()?;
        let mut input = child
            .stdin
            .take()
            .ok_or_else(|| anyhow::anyhow!("no plugin input"))?;
        let mut output = child
            .stdout
            .take()
            .ok_or_else(|| anyhow::anyhow!("no plugin output"))?;
        let (tx, requests) = mpsc::channel();
        let (results, rx) = mpsc::channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            while let Ok(req) = requests.recv() {
                let exit = matches!(req, Request::Exit);
                let result = buddy_plugin_api::request(&mut input, &req).and_then(|_| {
                    if exit {
                        Ok(None)
                    } else {
                        buddy_plugin_api::receive(&mut output).map(Some)
                    }
                });
                match result {
                    Ok(Some(frame)) => {
                        if results.send(Ok(frame)).is_err() {
                            break;
                        }
                        ctx.request_repaint();
                    }
                    Ok(None) => break,
                    Err(e) => {
                        let _ = results.send(Err(e.to_string()));
                        ctx.request_repaint();
                        break;
                    }
                }
            }
            drop(input);
            let _ = child.wait();
        });
        Ok(Self {
            name: plugin.manifest.name.clone(),
            id: plugin.manifest.id.clone(),
            tx,
            rx,
            pending: false,
            events: vec![],
            textures: BTreeMap::new(),
            frame: None,
            error: None,
            pointer_down: false,
        })
    }
    pub fn draw(&mut self, ui: &mut egui::Ui) {
        let rect = ui.available_rect_before_wrap();
        if rect.width() < 2. || rect.height() < 2. {
            return;
        }
        let response = ui.allocate_rect(rect, egui::Sense::click_and_drag());
        if let Some(error) = &self.error {
            ui.label(format!("Plugin preview unavailable: {error}"));
            return;
        }
        while let Ok(result) = self.rx.try_recv() {
            self.pending = false;
            match result {
                Err(e) => self.error = Some(e),
                Ok(frame) => {
                    for (id, delta) in &frame.textures.set {
                        if let Some(pos) = delta.pos {
                            if let Some(h) = self.textures.get_mut(id) {
                                h.set_partial(pos, delta.image.clone(), delta.options);
                            }
                        } else if let Some(h) = self.textures.get_mut(id) {
                            h.set(delta.image.clone(), delta.options);
                        } else {
                            let h = ui.ctx().load_texture(
                                format!("{}-{:?}", self.id, id),
                                delta.image.clone(),
                                delta.options,
                            );
                            self.textures.insert(*id, h);
                        }
                    }
                    // Texture handles remain alive until the frame is painted below. Retain the latest frame for mouse/repaint latency.
                    self.frame = Some(frame);
                }
            }
        }
        if let Some(frame) = &self.frame {
            let painter = ui.painter_at(rect);
            for (clip, mesh) in &frame.meshes {
                let Some(texture) = self.textures.get(&mesh.texture_id) else {
                    continue;
                };
                let mut mesh = mesh.clone();
                mesh.texture_id = texture.id();
                for v in &mut mesh.vertices {
                    v.pos += rect.min.to_vec2();
                }
                let clip = clip.translate(rect.min.to_vec2()).intersect(rect);
                if clip.is_positive() {
                    painter.with_clip_rect(clip).add(egui::Shape::mesh(mesh));
                }
            }
            if response.hovered() {
                ui.ctx().set_cursor_icon(frame.cursor);
            }
        } else {
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                "Opening original game interface…",
                egui::FontId::proportional(14.),
                ui.visuals().text_color(),
            );
        }
        // Forward local input, including a release outside the panel if dragging began inside.
        let raw = ui.ctx().input(|i| i.raw.clone());
        let offset = rect.min.to_vec2();
        let hovered = response.hovered();
        for event in raw.events {
            match event {
                Event::PointerMoved(pos) => {
                    if rect.contains(pos) || self.pointer_down {
                        self.events.push(Event::PointerMoved(pos - offset));
                    } else {
                        self.events.push(Event::PointerGone);
                    }
                }
                Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    modifiers,
                } => {
                    if rect.contains(pos) || self.pointer_down {
                        self.pointer_down = pressed;
                        self.events.push(Event::PointerButton {
                            pos: pos - offset,
                            button,
                            pressed,
                            modifiers,
                        });
                    }
                }
                Event::PointerGone => self.events.push(Event::PointerGone),
                Event::MouseWheel { .. } | Event::Zoom(_) | Event::MouseMoved(_)
                    if hovered || self.pointer_down =>
                {
                    self.events.push(event)
                }
                Event::Key { .. } | Event::Text(_) | Event::Copy | Event::Cut | Event::Paste(_)
                    if hovered || self.frame.as_ref().is_some_and(|f| f.wants_keyboard) =>
                {
                    self.events.push(event)
                }
                _ => {}
            }
        }
        // Prevent unbounded mouse movement accumulation if a trusted plugin is slow.
        if self.events.len() > 1024 {
            self.events.drain(..self.events.len() - 1024);
        }
        if !self.pending && self.error.is_none() {
            let mut input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, rect.size())),
                time: raw.time,
                modifiers: raw.modifiers,
                events: std::mem::take(&mut self.events),
                focused: raw.focused,
                ..Default::default()
            };
            input
                .viewports
                .get_mut(&egui::ViewportId::ROOT)
                .unwrap()
                .native_pixels_per_point = Some(ui.ctx().pixels_per_point());
            if self
                .tx
                .send(Request::Render {
                    protocol: buddy_plugin_api::PROTOCOL,
                    input,
                })
                .is_ok()
            {
                self.pending = true;
            } else {
                self.error = Some("plugin process exited".into());
            }
        }
        // Released texture IDs are applied on subsequent frames; retaining handles through current paint avoids dangling meshes.
        if let Some(frame) = self.frame.as_mut() {
            for id in frame.textures.free.drain(..) {
                self.textures.remove(&id);
            }
        }
        ui.ctx().request_repaint_after(Duration::from_millis(33));
    }
}
