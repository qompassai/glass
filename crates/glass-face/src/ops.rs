//! The one implementation of every Glass-face operation.
//!
//! Dual-usability doctrine: the MCP tools, the A2A tasks, the TUI,
//! the GUI, and the CLI all call [`dispatch`]. A behaviour fixed here
//! is fixed on every face at once; a face never re-implements an
//! operation. Tool definitions also live here, so the MCP
//! `tools/list`, the generated agent card, and the generated
//! `server.json` are three renderings of one list — proven equal by
//! the card tests.

use std::path::PathBuf;

use serde_json::{json, Value};

use crate::caps;
use crate::status::{self, Target};

/// A typed operation failure: an estate error code plus a message.
#[derive(Debug)]
pub struct ToolError {
    /// Stable machine-readable code, e.g. `GLS-ARG`.
    pub code: String,
    /// Human-readable detail, bounded by the producing check.
    pub message: String,
}

impl ToolError {
    fn arg(message: impl Into<String>) -> Self {
        ToolError {
            code: "GLS-ARG".to_string(),
            message: message.into(),
        }
    }

    /// The wire payload every face renders for a failure.
    pub fn to_payload(&self) -> String {
        json!({"error": {"code": self.code, "message": self.message}}).to_string()
    }
}

/// One tool's definition: the single source for every face's list.
pub struct ToolDef {
    /// Wire name of the tool.
    pub name: &'static str,
    /// One-line description for tool lists and cards.
    pub description: &'static str,
    /// JSON Schema for the arguments object.
    pub input_schema: fn() -> Value,
}

fn empty_schema() -> Value {
    json!({"type": "object", "properties": {}, "additionalProperties": false})
}

fn probe_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "host": {"type": "string", "description": "Glass server host (default 127.0.0.1)"},
            "workdir": {"type": "string", "description": "Glass server working directory for key/DB facts"}
        },
        "additionalProperties": false
    })
}

/// The tool list, in brief order.
pub const TOOLS: &[ToolDef] = &[
    ToolDef {
        name: "glass_about",
        description: "What glass-face is: version, faces, protocol era, registry identity.",
        input_schema: empty_schema,
    },
    ToolDef {
        name: "glass_capabilities",
        description: "Runtime render/compute capability report for this host plus the per-platform backend matrix.",
        input_schema: empty_schema,
    },
    ToolDef {
        name: "glass_server_status",
        description: "Probe a Glass pair (hbbs 21115/21116, hbbr 21117) and report working-directory facts.",
        input_schema: probe_schema,
    },
    ToolDef {
        name: "glass_paths",
        description: "The XDG path-class resolution (runtime/config/data/cache) for this platform: per-user by default, rootfull system dirs only under the opt-in.",
        input_schema: empty_schema,
    },
    ToolDef {
        name: "glass_doctor",
        description: "Port-by-port diagnosis of a Glass pair, in the shape of glass-utils doctor.",
        input_schema: probe_schema,
    },
];

/// The tool names, in brief order.
pub fn tool_names() -> Vec<&'static str> {
    TOOLS.iter().map(|t| t.name).collect()
}

fn opt_host(args: &Value) -> Result<Target, ToolError> {
    let file_host = crate::config::load().default_host;
    let host = args
        .get("host")
        .and_then(Value::as_str)
        .or(file_host.as_deref())
        .unwrap_or("127.0.0.1");
    Target::new(host).map_err(ToolError::arg)
}

fn opt_workdir(args: &Value) -> PathBuf {
    match args.get("workdir").and_then(Value::as_str) {
        Some(dir) => PathBuf::from(dir),
        None => match crate::config::load().default_workdir {
            Some(dir) => PathBuf::from(dir),
            None => std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
        },
    }
}

/// Run one operation by name. Unknown names are a typed failure,
/// never a panic; argument failures are `GLS-ARG`.
pub fn dispatch(name: &str, args: &Value) -> Result<Value, ToolError> {
    match name {
        "glass_about" => Ok(json!({
            "name": "glass-face",
            "version": crate::VERSION,
            "registryName": crate::REGISTRY_NAME,
            "protocolEra": crate::PROTOCOL_ERA,
            "faces": ["mcp", "a2a", "tui", "gui", "cli"],
            "subject": "Qompass AI Glass — self-hosted rendezvous (hbbs) and relay (hbbr) server for remote-desktop clients",
        })),
        "glass_capabilities" => Ok(json!({
            "platform": caps::this_platform(),
            "backends": caps::detect(),
            "matrix": caps::platform_matrix(),
        })),
        "glass_paths" => Ok(
            serde_json::to_value(crate::paths::resolve(&crate::paths::ProcessEnv)).map_err(
                |e| ToolError {
                    code: "GLS-OP".to_string(),
                    message: format!("paths do not serialize: {e}"),
                },
            )?,
        ),
        "glass_server_status" => {
            let target = opt_host(args)?;
            let probes = status::probe_all(&target);
            let facts = status::dir_facts(&opt_workdir(args));
            let serving = probes.iter().filter(|p| p.port != 21114).all(|p| p.open);
            Ok(json!({
                "host": target.host(),
                "serving": serving,
                "ports": probes,
                "workdir": facts,
            }))
        }
        "glass_doctor" => {
            let target = opt_host(args)?;
            let probes = status::probe_all(&target);
            let lines: Vec<String> = probes
                .iter()
                .map(|p| {
                    let verdict = if p.open {
                        "OK"
                    } else if p.port == 21114 {
                        "ERROR (expected: the open-source pair serves no API port)"
                    } else {
                        "ERROR"
                    };
                    format!("{} {} — {verdict}", p.port, p.role)
                })
                .collect();
            Ok(json!({"host": target.host(), "lines": lines, "ports": probes}))
        }
        _ => Err(ToolError {
            code: "GLS-NO-SUCH-TOOL".to_string(),
            message: format!("unknown tool: {name}"),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn about_reports_the_modern_era() {
        let out = dispatch("glass_about", &json!({})).expect("about works");
        assert_eq!(out["protocolEra"], "2026-07-28");
    }

    #[test]
    fn unknown_tool_is_typed_not_a_panic() {
        let err = dispatch("glass_nope", &json!({})).expect_err("must fail");
        assert_eq!(err.code, "GLS-NO-SUCH-TOOL");
    }

    #[test]
    fn hostile_host_is_refused_by_dispatch() {
        // Adversarial: the argument validation in ops is the same one
        // every face inherits — a shell-shaped host dies here.
        let err =
            dispatch("glass_server_status", &json!({"host": "a; reboot"})).expect_err("must fail");
        assert_eq!(err.code, "GLS-ARG");
    }

    #[test]
    fn capabilities_include_this_platform_in_matrix() {
        let out = dispatch("glass_capabilities", &json!({})).expect("caps work");
        let matrix = out["matrix"].as_array().expect("matrix is an array");
        assert!(matrix.iter().any(|p| p["platform"] == out["platform"]));
    }
}
