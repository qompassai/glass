//! The MCP face: an rmcp server (fleet pin `=3.8.0`, modern era
//! only — protocol 2026-07-28) whose tools are the glass-face
//! operations in [`crate::ops`].
//!
//! The handler pins `supported_protocol_versions` to the modern era,
//! so an `initialize` from any other era is refused by the SDK
//! before a session exists. Domain failures return as `isError`
//! results carrying the typed payload `{"error":{"code","message"}}`;
//! an unknown tool is a protocol error (`-32602`). Dispatch is
//! shared with every other face — this module holds no operation
//! logic of its own.

use std::borrow::Cow;
use std::time::Duration;

use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
    InitializeResult, ListToolsResult, PaginatedRequestParams, ProtocolVersion, ServerCapabilities,
    Tool, ToolAnnotations,
};
use rmcp::service::RequestContext;
use rmcp::{ErrorData, RoleServer, ServerHandler};
use serde_json::Value;

use crate::ops::{self, ToolError};

/// Per-call execution bound. The slowest tool probes four ports at
/// two seconds each; thirty seconds is a generous ceiling.
const CALL_TIMEOUT: Duration = Duration::from_secs(30);

/// The `tools/list` definitions, built from the one list in `ops`.
pub fn tool_definitions() -> Vec<Tool> {
    ops::TOOLS
        .iter()
        .map(|def| {
            let Value::Object(schema) = (def.input_schema)() else {
                unreachable!("tool schemas are objects");
            };
            // Every glass-face tool is observation-only.
            let annotations =
                ToolAnnotations::from_raw(None, Some(true), Some(false), Some(true), Some(false));
            Tool::new(def.name, def.description, schema).with_annotations(annotations)
        })
        .collect()
}

fn render(result: Result<Value, ToolError>) -> CallToolResult {
    match result {
        Ok(value) => CallToolResult::success(vec![ContentBlock::text(value.to_string())]),
        Err(e) => CallToolResult::error(vec![ContentBlock::text(e.to_payload())]),
    }
}

/// The MCP server handler. Stateless: every call is an independent
/// observation, so there is no session state to protect.
pub struct GlassServer;

impl ServerHandler for GlassServer {
    fn get_info(&self) -> InitializeResult {
        let mut server_info = Implementation::default();
        server_info.name = "glass-face".to_string();
        server_info.version = crate::VERSION.to_string();
        let mut info = InitializeResult::default();
        info.protocol_version = ProtocolVersion::V_2026_07_28;
        info.capabilities = ServerCapabilities::builder().enable_tools().build();
        info.server_info = server_info;
        info
    }

    fn supported_protocol_versions(&self) -> Cow<'static, [ProtocolVersion]> {
        Cow::Borrowed(&[ProtocolVersion::V_2026_07_28])
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult {
            tools: tool_definitions(),
            ..Default::default()
        })
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let name = request.name.to_string();
        if !ops::tool_names().contains(&name.as_str()) {
            return Err(ErrorData::invalid_params(
                format!("unknown tool: {name}"),
                None,
            ));
        }
        let arguments = Value::Object(request.arguments.unwrap_or_default());
        let work = tokio::task::spawn_blocking(move || render(ops::dispatch(&name, &arguments)));
        match tokio::time::timeout(CALL_TIMEOUT, work).await {
            Ok(Ok(result)) => Ok(result.into()),
            Ok(Err(join)) => Err(ErrorData::internal_error(
                format!("tool task failed: {join}"),
                None,
            )),
            Err(_elapsed) => Ok(render(Err(ToolError {
                code: "GLS-TIMEOUT".to_string(),
                message: "tool exceeded its 30s timeout".to_string(),
            }))
            .into()),
        }
    }
}

/// Serve the MCP face over stdio until the client closes the stream.
pub fn run_blocking() -> i32 {
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("glass-face mcp: runtime failed: {e}");
            return 1;
        }
    };
    runtime.block_on(async {
        use rmcp::ServiceExt;
        let transport = rmcp::transport::stdio();
        match GlassServer.serve(transport).await {
            Ok(running) => match running.waiting().await {
                Ok(_) => 0,
                Err(e) => {
                    eprintln!("glass-face mcp: serve failed: {e}");
                    1
                }
            },
            Err(e) => {
                eprintln!("glass-face mcp: initialize failed: {e}");
                1
            }
        }
    })
}
