//! Typed-enough wrappers over the Tauri v1 JS API surface the legacy
//! frontend used (`window.__TAURI__`): event listen/emit, the fs
//! read/write/exists trio, and `path.resolveResource`.
//!
//! The wire shape is the protocol of record and does not change:
//! `__action__` carries a JSON string payload, `__update__` carries a
//! `[action, data]` array. Every call returns the JS promise's
//! outcome as a `Result`; nothing here unwraps external data.

use js_sys::{Function, Object, Promise, Reflect};
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;

/// One namespace object under `window.__TAURI__` (e.g. `"event"`).
fn namespace(name: &str) -> Result<Object, JsValue> {
    let window = web_sys::window().ok_or_else(|| JsValue::from_str("no window"))?;
    let tauri = Reflect::get(&window, &JsValue::from_str("__TAURI__"))?;
    let ns = Reflect::get(&tauri, &JsValue::from_str(name))?;
    ns.dyn_ref::<Object>()
        .cloned()
        .ok_or_else(|| JsValue::from_str("namespace is not an object"))
}

/// A function property of a namespace object.
fn method(ns: &Object, name: &str) -> Result<Function, JsValue> {
    let f = Reflect::get(ns, &JsValue::from_str(name))?;
    f.dyn_ref::<Function>()
        .cloned()
        .ok_or_else(|| JsValue::from_str("property is not a function"))
}

async fn await_promise(promise: Promise) -> Result<JsValue, JsValue> {
    JsFuture::from(promise).await
}

/// `event.emit(event, payload)` — fire-and-forget from the caller's
/// side in the legacy code; the promise is still awaited where the
/// caller needs ordering, and dropped (not unwrapped) where it does
/// not.
pub async fn emit(event: &str, payload: &JsValue) -> Result<(), JsValue> {
    let ns = namespace("event")?;
    let f = method(&ns, "emit")?;
    let promise = Promise::from(f.call2(&ns, &JsValue::from_str(event), payload)?);
    await_promise(promise).await?;
    Ok(())
}

/// `event.listen(event, handler)` — resolves to the unlisten
/// function once registered. The handler receives the Tauri event
/// object; its `payload` property is the decoded payload.
pub async fn listen(
    event: &str,
    handler: &Closure<dyn FnMut(JsValue)>,
) -> Result<Function, JsValue> {
    let ns = namespace("event")?;
    let f = method(&ns, "listen")?;
    let promise = Promise::from(f.call2(
        &ns,
        &JsValue::from_str(event),
        handler.as_ref().unchecked_ref(),
    )?);
    let unlisten = await_promise(promise).await?;
    unlisten
        .dyn_ref::<Function>()
        .cloned()
        .ok_or_else(|| JsValue::from_str("listen did not resolve to a function"))
}

/// `fs.exists(path)`.
pub async fn fs_exists(path: &str) -> Result<bool, JsValue> {
    let ns = namespace("fs")?;
    let f = method(&ns, "exists")?;
    let promise = Promise::from(f.call1(&ns, &JsValue::from_str(path))?);
    let value = await_promise(promise).await?;
    value
        .as_bool()
        .ok_or_else(|| JsValue::from_str("fs.exists did not resolve to a bool"))
}

/// `fs.readTextFile(path)`.
pub async fn fs_read_text_file(path: &str) -> Result<String, JsValue> {
    let ns = namespace("fs")?;
    let f = method(&ns, "readTextFile")?;
    let promise = Promise::from(f.call1(&ns, &JsValue::from_str(path))?);
    let value = await_promise(promise).await?;
    value
        .as_string()
        .ok_or_else(|| JsValue::from_str("fs.readTextFile did not resolve to a string"))
}

/// `fs.writeTextFile(path, contents)`.
pub async fn fs_write_text_file(path: &str, contents: &str) -> Result<(), JsValue> {
    let ns = namespace("fs")?;
    let f = method(&ns, "writeTextFile")?;
    let promise = Promise::from(f.call2(
        &ns,
        &JsValue::from_str(path),
        &JsValue::from_str(contents),
    )?);
    await_promise(promise).await?;
    Ok(())
}

/// `path.resolveResource(path)` — resolves a resource-relative path
/// exactly as the legacy frontend used it (`bin/.env`, `logs/<name>`).
pub async fn path_resolve_resource(path: &str) -> Result<String, JsValue> {
    let ns = namespace("path")?;
    let f = method(&ns, "resolveResource")?;
    let promise = Promise::from(f.call1(&ns, &JsValue::from_str(path))?);
    let value = await_promise(promise).await?;
    value
        .as_string()
        .ok_or_else(|| JsValue::from_str("path.resolveResource did not resolve to a string"))
}
