use crate::app::{Event, Inbox};
use egui::{ColorImage, Context};
use serde::de::DeserializeOwned;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::{JsFuture, spawn_local};
use web_sys::{Request, RequestInit, Response};

fn js_error(error: JsValue) -> String {
    let details = error.as_string().or_else(|| error.dyn_ref::<js_sys::Error>().map(|e| e.message().into()))
        .unwrap_or_else(|| format!("{error:?}"));
    format!("Network: {details}")
}

// Keep the deadline alive through consumption of the body, not merely receipt
// of response headers. A hung HTTP connection must eventually release loading.
struct Deadline {
    window: web_sys::Window,
    controller: web_sys::AbortController,
    timer: i32,
    _callback: wasm_bindgen::closure::Closure<dyn FnMut()>,
}
impl Deadline {
    fn new(timeout_ms: i32) -> Result<Self, String> {
        let window = web_sys::window().ok_or("Browser window unavailable")?;
        let controller = web_sys::AbortController::new().map_err(js_error)?;
        let abort = controller.clone();
        let callback = wasm_bindgen::closure::Closure::<dyn FnMut()>::new(move || abort.abort());
        let timer = window.set_timeout_with_callback_and_timeout_and_arguments_0(callback.as_ref().unchecked_ref(), timeout_ms).map_err(js_error)?;
        Ok(Self { window, controller, timer, _callback: callback })
    }
}
impl Drop for Deadline {
    fn drop(&mut self) {
        self.window.clear_timeout_with_handle(self.timer);
        self.controller.abort();
    }
}

async fn request(url: &str, body: Option<String>) -> Result<(Response, Deadline), String> {
    // A superseded timeline position must never hold the next one for minutes.
    let timeout_ms = if body.is_none() && url.contains("/packets/") { 8_000 } else { 30_000 };
    let deadline = Deadline::new(timeout_ms)?;
    let options = RequestInit::new();
    options.set_signal(Some(&deadline.controller.signal()));
    if let Some(body) = &body {
        options.set_method("POST");
        options.set_body(&JsValue::from_str(body));
    }
    let request = Request::new_with_str_and_init(url, &options).map_err(js_error)?;
    if body.is_some() {
        request.headers().set("Content-Type", "application/json").map_err(js_error)?;
    }
    let response = JsFuture::from(deadline.window.fetch_with_request(&request)).await.map_err(js_error)?
        .dyn_into::<Response>().map_err(js_error)?;
    if !response.ok() {
        // Preserve the status code even if a reverse proxy returns HTML or no body.
        let status = response.status();
        let detail = match response.text() {
            Ok(promise) => JsFuture::from(promise).await.ok().and_then(|v| v.as_string()).unwrap_or_default(),
            Err(_) => String::new(),
        };
        return Err(format!("HTTP {status} - {}", detail.chars().take(200).collect::<String>()));
    }
    Ok((response, deadline))
}

async fn wait_ms(ms: i32) {
    if let Some(window) = web_sys::window() {
        let promise = js_sys::Promise::new(&mut |resolve, _| {
            if window.set_timeout_with_callback_and_timeout_and_arguments_0(&resolve, ms).is_err() {
                let _ = resolve.call0(&JsValue::UNDEFINED);
            }
        });
        let _ = JsFuture::from(promise).await;
    }
}

async fn get_bytes(url: &str) -> Result<Vec<u8>, String> {
    for attempt in 0..3 {
        let result = async {
            let (response, _deadline) = request(url, None).await?;
            let buffer = JsFuture::from(response.array_buffer().map_err(js_error)?).await.map_err(js_error)?;
            Ok::<_, String>(js_sys::Uint8Array::new(&buffer).to_vec())
        }.await;
        match result {
            Err(ref error) if attempt < 2 && crate::recovery::transient(error) => {
                wait_ms(if attempt == 0 { 350 } else { 1200 }).await;
            }
            result => return result,
        }
    }
    unreachable!()
}

pub fn get<T: DeserializeOwned + 'static>(
    ctx: &Context,
    inbox: &Inbox,
    url: String,
    event: impl FnOnce(Result<T, String>) -> Event + 'static,
) {
    let (ctx, inbox) = (ctx.clone(), inbox.clone());
    spawn_local(async move {
        let result = get_bytes(&url).await.and_then(|bytes|
            serde_json::from_slice(&bytes).map_err(|err| format!("Invalid response: {err}")));
        inbox.borrow_mut().push(event(result));
        ctx.request_repaint();
    });
}

pub fn ask(ctx: &Context, inbox: &Inbox, generation: u64, id: String, body: String) {
    let (ctx, inbox) = (ctx.clone(), inbox.clone());
    spawn_local(async move {
        let result = request(&format!("/api/reports/{id}/chat"), Some(body))
            .await
            .map(|_| ());
        inbox.borrow_mut().push(Event::Sent(generation, id, result));
        ctx.request_repaint();
    });
}

pub fn delete(ctx: &Context, inbox: &Inbox, ids: Vec<String>) {
    let (ctx, inbox) = (ctx.clone(), inbox.clone());
    spawn_local(async move {
        let result = request(
            "/api/reports/delete",
            Some(serde_json::json!({"ids":ids}).to_string()),
        )
        .await
        .map(|_| ());
        inbox.borrow_mut().push(Event::Deleted(ids, result));
        ctx.request_repaint();
    });
}

pub fn icon(ctx: &Context, inbox: &Inbox, kind: &str, key: &str) {
    let (ctx, inbox) = (ctx.clone(), inbox.clone());
    let path = format!("{kind}/{key}");
    spawn_local(async move {
        let result = async {
            let bytes = get_bytes(&format!("/api/icons/{path}")).await?;
            let image = image::load_from_memory(&bytes).map_err(|e| format!("Invalid image: {e}"))?
                .thumbnail(128, 96).to_rgba8();
            Ok::<_, String>(ColorImage::from_rgba_unmultiplied(
                [image.width() as usize, image.height() as usize], image.as_raw()))
        }.await;
        inbox.borrow_mut().push(Event::Icon(path, result));
        ctx.request_repaint();
    });
}

pub fn terrain(ctx: &Context, inbox: &Inbox) {
    let (ctx, inbox) = (ctx.clone(), inbox.clone());
    spawn_local(async move {
        let result = get_bytes("/api/terrain/7.42").await.and_then(|bytes| dota_review::review_map::decode(&bytes).map_err(|e| e.to_string()));
        inbox.borrow_mut().push(Event::Terrain(result.ok()));
        ctx.request_repaint();
    });
}
