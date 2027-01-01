//! Shared browser event loop for hosted egui review applications.
pub async fn start(
    canvas: web_sys::HtmlCanvasElement,
    create: eframe::AppCreator<'static>,
) -> Result<(), wasm_bindgen::JsValue> {
    eframe::WebRunner::new()
        .start(canvas, Default::default(), create)
        .await
}
