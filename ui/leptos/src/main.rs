//! Glass server GUI frontend — the Leptos CSR/WASM port of the
//! legacy `ui/html/main.js` View class.
//!
//! Behaviour parity with the legacy frontend is the contract; the
//! parity checklist lives in the lane record
//! (`~/workspace/glass-leptos-rewrite-20261212/RECORD.md` §2). The
//! Tauri event protocol (`__action__` / `__update__`) is unchanged.
//!
//! One structural translation, recorded in the lane record §4: the
//! legacy 33 ms poll loop existed to bridge the synchronous event
//! callback and the async fs reads. Here the `__update__` listener
//! spawns the same async read directly and the render side is
//! Leptos reactivity plus the same imperative editor pushes the
//! legacy `render()` performed. The stale-read guards keep the
//! original's shape (same sampled `now`, read after the same
//! awaits); one comparison is widened from `<` to `>=` because the
//! loop's tick separation was load-bearing — see `update_file`.

#![forbid(unsafe_code)]

mod editor;
mod tauri_api;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use editor::Editor;
use js_sys::Reflect;
use leptos::prelude::*;
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::spawn_local;

/// The default file content the legacy frontend seeds a missing
/// `.env` with in edit mode (byte-identical, trailing newline
/// included).
const ENV_TEMPLATE: &str = "# https://github.com/qompassai/glass#env-variables\nRUST_LOG=info\n";

/// Ctrl+S as the legacy keypress handler saw it: `keyCode === 19`.
const KEY_CODE_CTRL_S: u32 = 19;

/// The View state, mirroring main.js field for field. Signals carry
/// the values the legacy render loop polled; the editor handle and
/// the save lock stay plain shared cells, as they were plain fields.
#[derive(Clone)]
struct View {
    action_time: RwSignal<f64>,
    is_auto_scroll: RwSignal<bool>,
    is_edit_mode: RwSignal<bool>,
    file: RwSignal<Option<String>>,
    editor: Rc<RefCell<Option<Editor>>>,
    save_locked: Rc<Cell<bool>>,
}

impl View {
    fn new() -> Self {
        Self {
            action_time: RwSignal::new(0.0),
            is_auto_scroll: RwSignal::new(true),
            is_edit_mode: RwSignal::new(false),
            file: RwSignal::new(None),
            editor: Rc::new(RefCell::new(None)),
            save_locked: Rc::new(Cell::new(false)),
        }
    }

    fn with_editor(&self, f: impl FnOnce(&Editor)) {
        if let Some(editor) = self.editor.borrow().as_ref() {
            f(editor);
        }
    }

    /// The legacy `renderEditor()` push: readOnly from edit mode,
    /// setValue, clearHistory, focus — then the legacy `render()`
    /// tail: scroll to bottom when auto-scroll is on outside edit
    /// mode.
    fn apply_content(&self, content: &str) {
        let edit_mode = self.is_edit_mode.get_untracked();
        self.with_editor(|editor| {
            editor.set_option("readOnly", &JsValue::from_bool(!edit_mode));
            let doc = editor.get_doc();
            doc.set_value(content);
            doc.clear_history();
            editor.focus();
            if self.is_auto_scroll.get_untracked() && !edit_mode {
                let info = editor.get_scroll_info();
                editor.scroll_to(
                    editor::scroll_field(&info, "left"),
                    editor::scroll_field(&info, "height"),
                );
            }
        });
    }
}

fn now_ms() -> f64 {
    js_sys::Date::now()
}

fn log_error(context: &str, err: &JsValue) {
    web_sys::console::error_2(&JsValue::from_str(context), err);
}

fn log_warn(message: &str) {
    web_sys::console::warn_1(&JsValue::from_str(message));
}

/// The legacy `update()`: runs once per `file` action (the legacy
/// loop's `is_file_changed` gate is the listener's spawn here). The
/// `now` sample replicates the original's placement — sampled
/// before the awaits, compared against the then-current
/// `action_time` after them; the comparison itself is `>=`, not
/// the original's `<`, for the timing reason given at the
/// existing-file branch below.
fn update_file(view: View) {
    spawn_local(async move {
        let Some(relative) = view.file.get_untracked() else {
            return;
        };
        let now = now_ms();
        let resolved = match tauri_api::path_resolve_resource(&relative).await {
            Ok(path) => path,
            Err(err) => {
                log_error("resolveResource failed", &err);
                return;
            }
        };
        match tauri_api::fs_exists(&resolved).await {
            Ok(true) => match tauri_api::fs_read_text_file(&resolved).await {
                Ok(content) => {
                    // The legacy guard reads `action_time < now`,
                    // which held there only because the 33 ms loop
                    // sampled `now` on a strictly later tick than
                    // the action that set `action_time`. Spawned
                    // directly, both samples land in the same
                    // millisecond and the strict form never applies;
                    // `now >= action_time` is the same staleness
                    // test (apply iff no newer action superseded
                    // this read) under the port's timing.
                    if now >= view.action_time.get_untracked() {
                        view.apply_content(&content);
                    }
                }
                Err(err) => log_error("readTextFile failed", &err),
            },
            Ok(false) => {
                if now >= view.action_time.get_untracked() && view.is_edit_mode.get_untracked() {
                    view.apply_content(ENV_TEMPLATE);
                } else if now >= view.action_time.get_untracked() {
                    // Literal parity: the legacy branch sets
                    // is_content_changed with content "" even in
                    // non-edit mode, so the editor is cleared.
                    view.apply_content("");
                }
                log_warn(&format!("{relative} file is missing"));
            }
            Err(err) => log_error("exists failed", &err),
        }
    });
}

/// The legacy `editorSave`: Ctrl+S in edit mode writes the doc and
/// emits `restart`, under the `locked` guard.
fn save_file(view: View) {
    if view.save_locked.get() {
        return;
    }
    view.save_locked.set(true);
    spawn_local(async move {
        let outcome = save_file_inner(&view).await;
        if let Err(err) = outcome {
            log_error("save failed", &err);
        }
        view.save_locked.set(false);
    });
}

async fn save_file_inner(view: &View) -> Result<(), JsValue> {
    let Some(relative) = view.file.get_untracked() else {
        return Ok(());
    };
    let content = view
        .editor
        .borrow()
        .as_ref()
        .map(|editor| editor.get_doc().get_value())
        .unwrap_or_default();
    let resolved = tauri_api::path_resolve_resource(&relative).await?;
    tauri_api::fs_write_text_file(&resolved, &content).await?;
    tauri_api::emit("__action__", &JsValue::from_str("restart")).await
}

/// The legacy `appAction`: only the `file` action exists; anything
/// else changes nothing.
fn app_action(view: &View, payload: &JsValue) {
    let array = js_sys::Array::from(payload);
    let action = array.get(0).as_string().unwrap_or_default();
    if action != "file" {
        return;
    }
    let data = array.get(1).as_string().unwrap_or_default();
    if data == ".env" {
        view.is_edit_mode.set(true);
        view.file.set(Some("bin/.env".to_owned()));
    } else {
        view.is_edit_mode.set(false);
        view.file.set(Some(format!("logs/{data}")));
    }
    view.action_time.set(now_ms());
    update_file(view.clone());
}

/// The legacy `init()`: build the editor, wire its two handlers,
/// listen for `__update__`, emit `__init__` — in the original's
/// order. Handler closures are forgotten on purpose: the editor and
/// the listener live for the page's lifetime, exactly as the JS
/// registrations did.
fn init(view: &View, textarea: web_sys::HtmlTextAreaElement) {
    let options = match editor::legacy_options() {
        Ok(options) => options,
        Err(err) => {
            log_error("editor options failed", &err);
            return;
        }
    };
    let editor = Editor::from_text_area(&textarea, &options);
    *view.editor.borrow_mut() = Some(editor);
    // renderEditor() at init: empty content, readOnly (not edit mode).
    view.apply_content("");

    // Editor `scroll` → auto-scroll follows the bottom edge.
    let scroll_view = view.clone();
    let on_scroll = Closure::<dyn FnMut(JsValue)>::new(move |_: JsValue| {
        scroll_view.with_editor(|editor| {
            let info = editor.get_scroll_info();
            let distance = editor::scroll_field(&info, "height")
                - editor::scroll_field(&info, "top")
                - editor::scroll_field(&info, "clientHeight");
            let is_end = distance < 1.0;
            if scroll_view.is_auto_scroll.get_untracked() != is_end {
                scroll_view.is_auto_scroll.set(is_end);
            }
        });
    });
    view.with_editor(|editor| {
        editor.on("scroll", on_scroll.as_ref().unchecked_ref());
    });
    on_scroll.forget();

    // Editor `keypress` → the Ctrl+S save.
    let key_view = view.clone();
    let on_keypress = Closure::<dyn FnMut(JsValue, JsValue)>::new(move |_: JsValue, event: JsValue| {
        let Some(event) = event.dyn_ref::<web_sys::KeyboardEvent>() else {
            return;
        };
        if event.ctrl_key()
            && event.key_code() == KEY_CODE_CTRL_S
            && key_view.is_edit_mode.get_untracked()
        {
            save_file(key_view.clone());
        }
    });
    view.with_editor(|editor| {
        editor.on("keypress", on_keypress.as_ref().unchecked_ref());
    });
    on_keypress.forget();

    // `__update__` listener, then the one-shot `__init__` emit.
    let listen_view = view.clone();
    let on_update = Closure::<dyn FnMut(JsValue)>::new(move |event: JsValue| {
        if let Ok(payload) = Reflect::get(&event, &JsValue::from_str("payload")) {
            app_action(&listen_view, &payload);
        }
    });
    spawn_local(async move {
        match tauri_api::listen("__update__", &on_update).await {
            Ok(_unlisten) => {}
            Err(err) => log_error("listen __update__ failed", &err),
        }
        // The listener registration and the closure outlive this
        // task by design (page lifetime, as in the legacy code).
        on_update.forget();
        if let Err(err) = tauri_api::emit("__action__", &JsValue::from_str("__init__")).await {
            log_error("emit __init__ failed", &err);
        }
    });
}

#[component]
fn App() -> impl IntoView {
    let view = View::new();
    let textarea_ref = NodeRef::<leptos::html::Textarea>::new();
    let init_view = view.clone();
    let started = Rc::new(Cell::new(false));
    Effect::new(move |_| {
        if started.get() {
            return;
        }
        if let Some(textarea) = textarea_ref.get() {
            started.set(true);
            init(&init_view, textarea);
        }
    });

    let label_scroll_view = view.clone();
    let input_view = view.clone();
    let label_save_view = view.clone();
    view! {
        <textarea node_ref=textarea_ref></textarea>
        <form>
            <label style:display=move || {
                if label_scroll_view.is_edit_mode.get() { "none" } else { "block" }
            }>
                <input
                    type="checkbox"
                    prop:checked=move || input_view.is_auto_scroll.get()
                    on:change=move |ev| {
                        input_view.is_auto_scroll.set(event_target_checked(&ev));
                    }
                />
                <p>"Turn on auto scroll"</p>
            </label>
            <label style:display=move || {
                if label_save_view.is_edit_mode.get() { "block" } else { "none" }
            }>
                <p>"Press ctrl + s to save"</p>
            </label>
        </form>
    }
}

fn main() {
    console_error_panic_hook::set_once();
    leptos::mount::mount_to_body(App);
}
