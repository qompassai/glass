//! The A2A face: an HTTP JSON-RPC server in the fleet's A2A dialect
//! (hand-rolled `std::net` HTTP, one request per connection, the
//! agent card at `/.well-known/agent-card.json`, task states under
//! their `TASK_STATE_*` names).
//!
//! Operations ride as tasks: a `message/send` whose message carries
//! a data part `{"tool": "<name>", "arguments": {...}}` dispatches
//! through the same [`crate::ops::dispatch`] the MCP tools use, and
//! the result returns as the task's artifact. Execution is
//! synchronous — a task is terminal when `message/send` returns —
//! so `tasks/cancel` on an existing task answers the not-cancelable
//! error, and on an unknown id the not-found error.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use crate::card;
use crate::ops;

/// Default loopback bind for the A2A face.
pub const DEFAULT_BIND: &str = "127.0.0.1:8734";
/// The card's A2A interface URL at the default bind.
pub const DEFAULT_URL: &str = "http://127.0.0.1:8734/";

const MAX_BODY_BYTES: usize = 1024 * 1024;
const MAX_PARTS: usize = 32;

const PARSE_ERROR: i32 = -32700;
const INVALID_REQUEST: i32 = -32600;
const METHOD_NOT_FOUND: i32 = -32601;
const INVALID_PARAMS: i32 = -32602;
const TASK_NOT_FOUND: i32 = -32001;
const TASK_NOT_CANCELABLE: i32 = -32002;

struct Store {
    tasks: Mutex<BTreeMap<String, Value>>,
    counter: AtomicU64,
}

impl Store {
    fn new() -> Self {
        Store {
            tasks: Mutex::new(BTreeMap::new()),
            counter: AtomicU64::new(0),
        }
    }

    fn next_id(&self) -> String {
        let n = self.counter.fetch_add(1, Ordering::SeqCst);
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        format!("glass-task-{now}-{n}")
    }
}

fn rpc_error(id: &Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

fn rpc_result(id: &Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

/// Extract the `{tool, arguments}` data part from a message/send
/// params object. Bounded: at most MAX_PARTS parts are examined.
fn extract_call(params: &Value) -> Result<(String, Value), String> {
    let parts = params
        .get("message")
        .and_then(|m| m.get("parts"))
        .and_then(Value::as_array)
        .ok_or("message.parts must be an array")?;
    if parts.len() > MAX_PARTS {
        return Err("message has too many parts".to_string());
    }
    for part in parts {
        if let Some(data) = part.get("data") {
            if let Some(tool) = data.get("tool").and_then(Value::as_str) {
                let arguments = data.get("arguments").cloned().unwrap_or_else(|| json!({}));
                return Ok((tool.to_string(), arguments));
            }
        }
    }
    Err("no data part carrying {tool, arguments}".to_string())
}

/// Handle one JSON-RPC request value; pure over the store, so the
/// task lifecycle is unit-testable without HTTP.
fn handle_rpc(store: &Store, request: &Value, card_url: &str) -> Value {
    let id = request.get("id").cloned().unwrap_or(Value::Null);
    let method = request.get("method").and_then(Value::as_str).unwrap_or("");
    let params = request.get("params").cloned().unwrap_or_else(|| json!({}));
    match method {
        "message/send" => {
            let (tool, arguments) = match extract_call(&params) {
                Ok(pair) => pair,
                Err(e) => return rpc_error(&id, INVALID_PARAMS, &e),
            };
            let task_id = store.next_id();
            let (state, artifact) = match ops::dispatch(&tool, &arguments) {
                Ok(value) => ("TASK_STATE_COMPLETED", json!({"parts": [{"data": value}]})),
                Err(e) => (
                    "TASK_STATE_FAILED",
                    json!({"parts": [{"data": {"error": {"code": e.code, "message": e.message}}}]}),
                ),
            };
            let task = json!({
                "id": task_id,
                "status": {"state": state},
                "artifacts": [artifact],
            });
            if let Ok(mut tasks) = store.tasks.lock() {
                tasks.insert(task_id, task.clone());
            }
            rpc_result(&id, task)
        }
        "tasks/get" => {
            let task_id = params.get("id").and_then(Value::as_str).unwrap_or("");
            match store.tasks.lock() {
                Ok(tasks) => match tasks.get(task_id) {
                    Some(task) => rpc_result(&id, task.clone()),
                    None => rpc_error(&id, TASK_NOT_FOUND, "no such task"),
                },
                Err(_) => rpc_error(&id, INVALID_REQUEST, "task store unavailable"),
            }
        }
        "tasks/cancel" => {
            let task_id = params.get("id").and_then(Value::as_str).unwrap_or("");
            let exists = store
                .tasks
                .lock()
                .map(|tasks| tasks.contains_key(task_id))
                .unwrap_or(false);
            if exists {
                rpc_error(&id, TASK_NOT_CANCELABLE, "task already terminal")
            } else {
                rpc_error(&id, TASK_NOT_FOUND, "no such task")
            }
        }
        "agent/card" | "card" => rpc_result(&id, card::agent_card(card_url)),
        _ => rpc_error(&id, METHOD_NOT_FOUND, "unknown method"),
    }
}

/// Read one HTTP request (head + content-length body), bounded.
fn read_request(stream: &mut TcpStream) -> Option<(String, String, Vec<u8>)> {
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while head.len() < 16 * 1024 {
        match stream.read(&mut byte) {
            Ok(0) => return None,
            Ok(_) => {
                head.push(byte[0]);
                if head.ends_with(b"\r\n\r\n") {
                    break;
                }
            }
            Err(_) => return None,
        }
    }
    let head_text = String::from_utf8_lossy(&head).to_string();
    let mut lines = head_text.split("\r\n");
    let request_line = lines.next()?;
    let mut split = request_line.split_whitespace();
    let method = split.next()?.to_string();
    let path = split.next()?.to_string();
    let mut content_length = 0usize;
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            if name.trim().eq_ignore_ascii_case("content-length") {
                content_length = value.trim().parse().unwrap_or(0);
            }
        }
    }
    if content_length > MAX_BODY_BYTES {
        return None;
    }
    let mut body = vec![0u8; content_length];
    if stream.read_exact(&mut body).is_err() {
        return None;
    }
    Some((method, path, body))
}

fn write_response(stream: &mut TcpStream, status: &str, content_type: &str, body: &str) {
    let response = format!(
        "HTTP/1.1 {status}\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes());
}

/// Serve the A2A face on `bind` until the process is stopped.
pub fn serve(bind: &str) -> Result<(), String> {
    let listener = TcpListener::bind(bind).map_err(|e| format!("bind {bind}: {e}"))?;
    let url = format!("http://{bind}/");
    let store = Arc::new(Store::new());
    for stream in listener.incoming() {
        let mut stream = match stream {
            Ok(s) => s,
            Err(_) => continue,
        };
        let store = Arc::clone(&store);
        let url = url.clone();
        std::thread::spawn(move || {
            let Some((method, path, body)) = read_request(&mut stream) else {
                return;
            };
            if method == "GET" && path.starts_with("/.well-known/agent-card.json") {
                let card = card::agent_card(&url);
                write_response(&mut stream, "200 OK", "application/json", &card.to_string());
                return;
            }
            if method != "POST" {
                write_response(
                    &mut stream,
                    "405 Method Not Allowed",
                    "text/plain",
                    "POST only",
                );
                return;
            }
            let request: Value = match serde_json::from_slice(&body) {
                Ok(v) => v,
                Err(_) => {
                    let err = rpc_error(&Value::Null, PARSE_ERROR, "body is not JSON");
                    write_response(&mut stream, "200 OK", "application/json", &err.to_string());
                    return;
                }
            };
            let response = handle_rpc(&store, &request, &url);
            write_response(
                &mut stream,
                "200 OK",
                "application/json",
                &response.to_string(),
            );
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn send(store: &Store, tool: &str) -> Value {
        handle_rpc(
            store,
            &json!({"jsonrpc": "2.0", "id": 1, "method": "message/send",
                    "params": {"message": {"parts": [{"data": {"tool": tool, "arguments": {}}}]}}}),
            DEFAULT_URL,
        )
    }

    #[test]
    fn task_lifecycle_completes_and_is_gettable() {
        let store = Store::new();
        let sent = send(&store, "glass_about");
        assert_eq!(sent["result"]["status"]["state"], "TASK_STATE_COMPLETED");
        let task_id = sent["result"]["id"].as_str().expect("task id").to_string();
        let got = handle_rpc(
            &store,
            &json!({"jsonrpc": "2.0", "id": 2, "method": "tasks/get", "params": {"id": task_id}}),
            DEFAULT_URL,
        );
        assert_eq!(got["result"]["status"]["state"], "TASK_STATE_COMPLETED");
    }

    #[test]
    fn failed_tool_is_a_failed_task_not_a_protocol_error() {
        let store = Store::new();
        let sent = send(&store, "glass_nope");
        assert_eq!(sent["result"]["status"]["state"], "TASK_STATE_FAILED");
    }

    #[test]
    fn unknown_task_get_and_cancel_are_typed_errors() {
        let store = Store::new();
        let got = handle_rpc(
            &store,
            &json!({"jsonrpc": "2.0", "id": 3, "method": "tasks/get", "params": {"id": "nope"}}),
            DEFAULT_URL,
        );
        assert_eq!(got["error"]["code"], TASK_NOT_FOUND);
        let cancel = handle_rpc(
            &store,
            &json!({"jsonrpc": "2.0", "id": 4, "method": "tasks/cancel", "params": {"id": "nope"}}),
            DEFAULT_URL,
        );
        assert_eq!(cancel["error"]["code"], TASK_NOT_FOUND);
    }

    #[test]
    fn oversized_part_list_is_refused() {
        // Adversarial: a message stuffed with parts is refused by
        // the bound, not scanned without limit.
        let parts: Vec<Value> = (0..MAX_PARTS + 1).map(|_| json!({"text": "x"})).collect();
        let request = json!({"jsonrpc": "2.0", "id": 5, "method": "message/send",
                             "params": {"message": {"parts": parts}}});
        let response = handle_rpc(&Store::new(), &request, DEFAULT_URL);
        assert_eq!(response["error"]["code"], INVALID_PARAMS);
    }
}
