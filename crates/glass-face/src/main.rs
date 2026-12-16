//! glass-face CLI: the shell over the faces.
//!
//! Usage:
//!   glass-face mcp                     MCP server over stdio (era 2026-07-28 only)
//!   glass-face a2a [--bind ADDR]       A2A HTTP JSON-RPC face (default 127.0.0.1:8734)
//!   glass-face tui [--dump-frame [N]]  ratatui console (or one headless frame)
//!   glass-face gui                     Slint window
//!   glass-face capabilities            capability report as JSON
//!   glass-face status [--host H] [--workdir D]
//!   glass-face doctor [--host H]
//!   glass-face card [--out DIR]        write derived server.json + agent-card.json
//!   glass-face tools-list              the served tool list as JSON
//!
//! Every verb runs the same `ops::dispatch`; the CLI is a face, not
//! a second implementation.
//!
//! Note: no `#![forbid(unsafe_code)]` at this crate root — the Slint
//! compiler's generated code carries its own scoped
//! `#[allow(unsafe_code)]` for its vtable statics, which a root
//! `forbid` overrules. The library (`glass_face`) forbids unsafe
//! outright; all hand-written binary code is safe by construction
//! and reviewed as such.

#[cfg(feature = "gui")]
mod gui;
#[cfg(feature = "tui")]
mod tui;

use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;

use serde_json::{json, Value};

use glass_face::{a2a, card, ops};

fn print_value(value: &Value) {
    match serde_json::to_string_pretty(value) {
        Ok(text) => println!("{text}"),
        Err(e) => eprintln!("glass-face: serialize failed: {e}"),
    }
}

fn run_op(name: &str, args: Value) -> i32 {
    match ops::dispatch(name, &args) {
        Ok(value) => {
            print_value(&value);
            0
        }
        Err(e) => {
            eprintln!("{}", e.to_payload());
            1
        }
    }
}

/// `--key value` lookup in the argument tail.
fn flag(args: &[String], key: &str) -> Option<String> {
    args.windows(2).find(|w| w[0] == key).map(|w| w[1].clone())
}

fn probe_args(args: &[String]) -> Value {
    let mut map = serde_json::Map::new();
    if let Some(host) = flag(args, "--host") {
        map.insert("host".to_string(), Value::String(host));
    }
    if let Some(dir) = flag(args, "--workdir") {
        map.insert("workdir".to_string(), Value::String(dir));
    }
    Value::Object(map)
}

fn cmd_card(args: &[String]) -> i32 {
    let out_dir = flag(args, "--out")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    let well_known = out_dir.join(".well-known");
    if std::fs::create_dir_all(&well_known).is_err() {
        eprintln!("glass-face card: cannot create {}", well_known.display());
        return 1;
    }
    let server_path = out_dir.join("server.json");
    let card_path = well_known.join("agent-card.json");
    let write = |path: &PathBuf, value: &Value| -> std::io::Result<()> {
        let mut file = std::fs::File::create(path)?;
        file.write_all(
            serde_json::to_string_pretty(value)
                .unwrap_or_default()
                .as_bytes(),
        )?;
        file.write_all(b"\n")
    };
    if write(&server_path, &card::server_json()).is_err()
        || write(&card_path, &card::agent_card(a2a::DEFAULT_URL)).is_err()
    {
        eprintln!("glass-face card: write failed");
        return 1;
    }
    println!("wrote {}", server_path.display());
    println!("wrote {}", card_path.display());
    0
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let verb = args.first().map(String::as_str).unwrap_or("about");
    let rest = &args[args.len().min(1)..];
    let code = match verb {
        "mcp" => {
            #[cfg(feature = "mcp")]
            {
                glass_face::mcp::run_blocking()
            }
            #[cfg(not(feature = "mcp"))]
            {
                eprintln!("glass-face: built without the mcp feature");
                2
            }
        }
        "a2a" => {
            let bind = flag(rest, "--bind").or_else(|| glass_face::config::load().a2a_bind).unwrap_or_else(|| a2a::DEFAULT_BIND.to_string());
            match a2a::serve(&bind) {
                Ok(()) => 0,
                Err(e) => {
                    eprintln!("glass-face a2a: {e}");
                    1
                }
            }
        }
        "tui" => {
            #[cfg(feature = "tui")]
            {
                if let Some(pos) = rest.iter().position(|a| a == "--dump-frame") {
                    let tab: usize = rest.get(pos + 1).and_then(|v| v.parse().ok()).unwrap_or(0);
                    print!("{}", tui::dump_frame(tab));
                    0
                } else {
                    tui::run()
                }
            }
            #[cfg(not(feature = "tui"))]
            {
                eprintln!("glass-face: built without the tui feature");
                2
            }
        }
        "gui" => {
            #[cfg(feature = "gui")]
            {
                gui::run()
            }
            #[cfg(not(feature = "gui"))]
            {
                eprintln!("glass-face: built without the gui feature");
                2
            }
        }
        "capabilities" => run_op("glass_capabilities", json!({})),
        "paths" => run_op("glass_paths", json!({})),
        "status" => run_op("glass_server_status", probe_args(rest)),
        "doctor" => run_op("glass_doctor", probe_args(rest)),
        "about" => run_op("glass_about", json!({})),
        "tools-list" => {
            let tools: Vec<Value> = ops::TOOLS
                .iter()
                .map(|t| {
                    json!({"name": t.name, "description": t.description,
                           "inputSchema": (t.input_schema)()})
                })
                .collect();
            print_value(&json!({"tools": tools}));
            0
        }
        "card" => cmd_card(rest),
        _ => {
            eprintln!(
                "usage: glass-face <mcp|a2a|tui|gui|capabilities|paths|status|doctor|about|tools-list|card>"
            );
            2
        }
    };
    ExitCode::from(u8::try_from(code).unwrap_or(2))
}
