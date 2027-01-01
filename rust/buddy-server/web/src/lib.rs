#[path = "../../../reports-web/src/runner.rs"]
mod runner;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use eframe::egui;
use ravenswatch_buddy::plugin::ArchiveViewer;
use std::{cell::RefCell, rc::Rc};
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::{JsFuture, spawn_local};

type Inbox = Rc<RefCell<Option<Result<serde_json::Value, String>>>>;
struct Library {
    viewer: ArchiveViewer,
    art: Inbox,
    requested: std::collections::HashSet<String>,
    loading: bool,
    inbox: Inbox,
    busy: bool,
    refresh: f64,
    partial: bool,
    error: Option<String>,
}
async fn load(path: &str) -> Result<serde_json::Value, JsValue> {
    let w = web_sys::window().ok_or("Missing window")?;
    let response: web_sys::Response = JsFuture::from(w.fetch_with_str(path)).await?.dyn_into()?;
    if !response.ok() {
        return Err(response.status().into());
    }
    let text = JsFuture::from(response.text()?)
        .await?
        .as_string()
        .ok_or("Invalid response")?;
    serde_json::from_str(&text).map_err(|e| JsValue::from_str(&e.to_string()))
}
impl eframe::App for Library {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        let now = ctx.input(|i| i.time);
        if let Some(result) = self.inbox.borrow_mut().take() {
            self.busy = false;
            let handled = result.and_then(|v| {
                if v.get("runs").is_some() {
                    self.requested.clear();
                    self.partial = v["partial"] == true;
                    self.viewer.update_list(v)
                } else {
                    self.viewer.open(v)
                }
                .map_err(|e| e.to_string())
            });
            self.error = handled.err();
            if self.error.is_some() {
                self.refresh = now + 5.;
            }
        }
        let status = if self.error.is_some() {
            "Could not load recording. Retrying…"
        } else if self.partial {
            "Some recordings are unavailable."
        } else {
            ""
        };
        let wanted = self.viewer.draw(ctx, status);
        if let Some(reply) = self.art.borrow_mut().take() {
            self.loading = false;
            if let Ok(serde_json::Value::Object(icons)) = reply {
                for (key, value) in icons {
                    if let Some(data) = value.as_str()
                        && let Ok(bytes) = STANDARD.decode(data)
                    {
                        self.viewer.artwork(&key, &bytes);
                    }
                }
            }
        }
        if !self.loading {
            let keys: Vec<_> = self
                .viewer
                .missing_artwork()
                .filter(|k| self.requested.insert(k.clone()))
                .take(8)
                .collect();
            if !keys.is_empty() {
                self.loading = true;
                let inbox = self.art.clone();
                let ctx = ctx.clone();
                spawn_local(async move {
                    *inbox.borrow_mut() = Some(
                        load(&format!("/api/art/{}", keys.join(",")))
                            .await
                            .map_err(|_| "No artwork".into()),
                    );
                    ctx.request_repaint();
                });
            }
        }
        ctx.request_repaint_after(std::time::Duration::from_secs(2));
        if self.busy || self.error.is_some() && now < self.refresh {
            return;
        }
        let url = if now >= self.refresh {
            self.refresh = now + 30.;
            "/api/runs".into()
        } else if let Some(key) = wanted {
            format!("/api/runs/{key}")
        } else {
            return;
        };
        self.busy = true;
        let inbox = self.inbox.clone();
        let ctx = ctx.clone();
        spawn_local(async move {
            *inbox.borrow_mut() = Some(load(&url).await.map_err(|_| "Request failed".into()));
            ctx.request_repaint();
        });
    }
}
#[wasm_bindgen]
pub async fn start(canvas: web_sys::HtmlCanvasElement) -> Result<(), JsValue> {
    runner::start(
        canvas,
        Box::new(|cc| {
            Ok(Box::new(Library {
                viewer: ArchiveViewer::new(&cc.egui_ctx),
                inbox: Default::default(),
                art: Default::default(),
                requested: Default::default(),
                loading: false,
                busy: false,
                refresh: 0.,
                partial: false,
                error: None,
            }))
        }),
    )
    .await
}
