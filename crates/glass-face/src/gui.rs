//! The GUI face: a Slint window (estate face of record, 1.19.1)
//! over the same `ops::dispatch` the other faces serve.
//!
//! Rendering is Slint's software renderer — full colour, and
//! identical on a Wayland desktop, a Windows box, and a phone. The
//! GPU backends in the capability report (Vulkan / CUDA / OpenVINO /
//! …) are the *subject* of the report, detected at runtime by
//! `glass_face::caps`; the widget renderer never hard-depends on a
//! vendor stack a target may lack, which is exactly the degradation
//! rule the capability layer encodes.

use std::rc::Rc;

use serde_json::{json, Value};
use slint::{Color, ModelRc, SharedString, VecModel};

use glass_face::ops;

slint::include_modules!();

/// Build the capability rows for the window from a live dispatch.
fn cap_rows(capabilities: &Value) -> Vec<CapRow> {
    let mut rows = Vec::new();
    if let Some(backends) = capabilities["backends"].as_array() {
        for backend in backends {
            let detected = backend["detected"].as_bool().unwrap_or(false);
            rows.push(CapRow {
                name: SharedString::from(backend["backend"].as_str().unwrap_or("")),
                state: SharedString::from(if detected { "detected" } else { "absent" }),
                detail: SharedString::from(backend["evidence"].as_str().unwrap_or("")),
                color: if detected {
                    Color::from_rgb_u8(0x3f, 0xb9, 0x50)
                } else {
                    Color::from_rgb_u8(0x6e, 0x76, 0x81)
                },
            });
        }
    }
    rows
}

/// The per-platform matrix as wrapped text for the window footer.
fn matrix_text(capabilities: &Value) -> String {
    let mut out = String::new();
    if let Some(matrix) = capabilities["matrix"].as_array() {
        for plan in matrix {
            let preferred: Vec<&str> = plan["preferred"]
                .as_array()
                .map(|a| a.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            out.push_str(&format!(
                "{}: {}\n",
                plan["platform"].as_str().unwrap_or(""),
                preferred.join(" > ")
            ));
        }
    }
    out
}

/// Open the window with live data and run the event loop.
pub fn run() -> i32 {
    let args = json!({});
    let capabilities = ops::dispatch("glass_capabilities", &args).unwrap_or(Value::Null);
    let status = ops::dispatch("glass_server_status", &args).unwrap_or(Value::Null);

    let window = match MainWindow::new() {
        Ok(w) => w,
        Err(e) => {
            eprintln!("glass-face gui: window failed: {e}");
            return 1;
        }
    };
    window.set_platform_line(SharedString::from(format!(
        "platform: {} — protocol era {}",
        capabilities["platform"].as_str().unwrap_or("unknown"),
        glass_face::PROTOCOL_ERA
    )));
    let serving = status["serving"].as_bool().unwrap_or(false);
    window.set_serving_line(SharedString::from(if serving {
        "Glass pair: SERVING"
    } else {
        "Glass pair: NOT SERVING (probed on 127.0.0.1)"
    }));
    window.set_serving_color(if serving {
        Color::from_rgb_u8(0x3f, 0xb9, 0x50)
    } else {
        Color::from_rgb_u8(0xf0, 0x9f, 0x3a)
    });
    let model: Rc<VecModel<CapRow>> = Rc::new(VecModel::from(cap_rows(&capabilities)));
    window.set_caps(ModelRc::from(model));
    window.set_matrix_line(SharedString::from(matrix_text(&capabilities)));

    match window.run() {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("glass-face gui: event loop failed: {e}");
            1
        }
    }
}
