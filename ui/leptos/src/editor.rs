//! CodeMirror 5 wrapped as its vendored UMD global — the editor
//! widget does not change in this rewrite, only its host language.
//! The bindings cover exactly the surface the legacy frontend used:
//! `fromTextArea`, `on`, `setOption`, `getDoc`, `getScrollInfo`,
//! `scrollTo`, `focus`, and the doc's value/history methods.

use js_sys::{Object, Reflect};
use wasm_bindgen::prelude::*;
use web_sys::HtmlTextAreaElement;

#[wasm_bindgen]
extern "C" {
    /// The CodeMirror editor instance.
    #[wasm_bindgen(js_name = CodeMirror)]
    pub type Editor;

    /// `CodeMirror.fromTextArea(textarea, options)`.
    #[wasm_bindgen(static_method_of = Editor, js_class = CodeMirror, js_name = fromTextArea)]
    pub fn from_text_area(textarea: &HtmlTextAreaElement, options: &JsValue) -> Editor;

    #[wasm_bindgen(method, js_name = on)]
    pub fn on(this: &Editor, event: &str, handler: &js_sys::Function);

    #[wasm_bindgen(method, js_name = setOption)]
    pub fn set_option(this: &Editor, name: &str, value: &JsValue);

    #[wasm_bindgen(method, js_name = getDoc)]
    pub fn get_doc(this: &Editor) -> Doc;

    #[wasm_bindgen(method, js_name = getScrollInfo)]
    pub fn get_scroll_info(this: &Editor) -> JsValue;

    #[wasm_bindgen(method, js_name = scrollTo)]
    pub fn scroll_to(this: &Editor, x: f64, y: f64);

    #[wasm_bindgen(method)]
    pub fn focus(this: &Editor);

    /// The editor's document (`editor.doc` in the legacy code).
    #[wasm_bindgen]
    pub type Doc;

    #[wasm_bindgen(method, js_name = getValue)]
    pub fn get_value(this: &Doc) -> String;

    #[wasm_bindgen(method, js_name = setValue)]
    pub fn set_value(this: &Doc, value: &str);

    #[wasm_bindgen(method, js_name = clearHistory)]
    pub fn clear_history(this: &Doc);
}

/// The constructor options the legacy frontend passed:
/// `{ mode: { name: "toml" }, lineNumbers: true, autofocus: true }`.
pub fn legacy_options() -> Result<JsValue, JsValue> {
    let mode = Object::new();
    Reflect::set(&mode, &JsValue::from_str("name"), &JsValue::from_str("toml"))?;
    let options = Object::new();
    Reflect::set(&options, &JsValue::from_str("mode"), &mode)?;
    Reflect::set(&options, &JsValue::from_str("lineNumbers"), &JsValue::TRUE)?;
    Reflect::set(&options, &JsValue::from_str("autofocus"), &JsValue::TRUE)?;
    Ok(options.into())
}

/// One numeric field of `getScrollInfo()`; a missing or non-numeric
/// field reads as 0, matching how the legacy arithmetic would treat
/// `undefined` in its comparisons (it never takes the branch).
pub fn scroll_field(info: &JsValue, name: &str) -> f64 {
    Reflect::get(info, &JsValue::from_str(name))
        .ok()
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0)
}
