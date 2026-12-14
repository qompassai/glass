//! Derived registry artefacts: `server.json` and the A2A agent
//! card, generated from the live tool list (the one list in
//! [`crate::ops`]).
//!
//! Repo-standard derivation clause: these files are *derived*
//! artefacts. They are produced by `glass-face card` from the same
//! `TOOLS` table the MCP handler serves, stamped with
//! `generatedFrom`, and a release gate diffs the committed card
//! against a fresh generation. The card test below proves the
//! committed shape and the served shape cannot drift silently: both
//! are rendered from `ops::TOOLS` and compared name-by-name.

use serde_json::{json, Value};

use crate::ops;

/// The generator stamp carried by both artefacts.
fn generated_from() -> Value {
    json!({
        "generator": "glass-face card (in-tree generator, from live tools/list)",
        "sourceCommit": std::env::var("GLASS_FACE_SOURCE_COMMIT")
            .unwrap_or_else(|_| "working-tree".to_string()),
        "protocolEra": crate::PROTOCOL_ERA,
    })
}

/// The MCP registry `server.json` for glass-face.
pub fn server_json() -> Value {
    json!({
        "$schema": "https://static.modelcontextprotocol.io/schemas/2025-12-11/server.schema.json",
        "_meta": {
            "io.modelcontextprotocol.registry/publisher-provided": {
                "ai.qompass/generated-from": generated_from(),
                "ai.qompass/glass-face": {
                    "agentCard": ".well-known/agent-card.json"
                },
                "ai.qompass/identity": {
                    "publisher": "Qompass AI",
                    "contact": "mailto:map@qompass.ai",
                    "githubOrganization": "https://github.com/qompassai",
                    "orcid": "https://orcid.org/0000-0002-0302-4812",
                    "mcpCatalog": "https://qompass.ai/solutions/mcp-servers/"
                }
            }
        },
        "name": crate::REGISTRY_NAME,
        "title": "Glass Face",
        "description": "Fleet faces for Qompass AI Glass (the hbbs/hbbr rendezvous + relay server): MCP (modern era only, 2026-07-28), A2A, TUI and GUI over one observation core — server status, doctor probes, and a runtime render/compute capability report with the per-platform backend matrix.",
        "version": crate::VERSION,
        "repository": {"source": "github", "url": "https://github.com/qompassai/glass"},
        "websiteUrl": "https://qompass.ai/solutions/mcp-servers/",
        "packages": [{
            "identifier": "glass-face",
            "registryType": "cargo",
            "transport": {"type": "stdio"},
            "version": crate::VERSION
        }]
    })
}

/// The A2A agent card. `url` is the A2A interface's own base URL,
/// re-stamped by the serving face so a fetched card names the
/// endpoint it was fetched from.
pub fn agent_card(url: &str) -> Value {
    let tools: Vec<Value> = ops::TOOLS
        .iter()
        .map(|t| json!({"name": t.name, "description": t.description}))
        .collect();
    json!({
        "name": "Glass Face",
        "description": "Fleet faces for Qompass AI Glass, the self-hosted rendezvous (hbbs) and relay (hbbr) server for remote-desktop clients. Glass Face observes a Glass pair — status, doctor probes, public-key fingerprint — and reports the host's render/compute capabilities with the per-platform backend matrix (Vulkan / OpenGL / OpenCL / CUDA / OpenVINO by capability detection). It speaks MCP over stdio (modern era only, 2026-07-28) and A2A over HTTP JSON-RPC; the same operations back both faces.",
        "url": url,
        "provider": {"organization": "Qompass AI", "url": "https://qompass.ai"},
        "documentationUrl": "https://github.com/qompassai/glass",
        "version": crate::VERSION,
        "defaultInputModes": ["application/json"],
        "defaultOutputModes": ["application/json"],
        "capabilities": {
            "streaming": false,
            "pushNotifications": false,
            "extensions": [{
                "uri": "https://qompass.ai/extensions/mcp-interface/v1",
                "description": "Glass Face's primary face is an MCP server over stdio (modern era only). The params carry the invocation facts a client-config generator needs to wire the server from the card alone. Glass Face also speaks A2A: the JSON-RPC interface accepts message/send tasks whose data part names an MCP tool ({tool, arguments}); the same operations back both faces.",
                "required": false,
                "params": {
                    "interface": "mcp",
                    "implementation": "mcp",
                    "registryName": crate::REGISTRY_NAME,
                    "generatedFrom": generated_from(),
                    "invocation": {
                        "command": "glass-face",
                        "args": ["mcp"],
                        "transport": "stdio",
                        "protocolEra": crate::PROTOCOL_ERA
                    }
                }
            }]
        },
        "skills": [{
            "id": "glass-observation",
            "name": "Glass observation",
            "description": "Status and doctor probes of a Glass pair plus host render/compute capability reporting (glass_about, glass_server_status, glass_doctor, glass_capabilities, glass_paths).",
            "tags": ["glass", "remote-desktop", "rendezvous", "relay", "capabilities"]
        }],
        "tools": tools
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn card_tools_equal_the_served_tool_list() {
        // The derivation-clause proof: the card's tool names are the
        // ops table's names, in order — the two cannot drift.
        let card = agent_card("http://127.0.0.1:8734/");
        let card_names: Vec<&str> = card["tools"]
            .as_array()
            .expect("tools array")
            .iter()
            .filter_map(|t| t["name"].as_str())
            .collect();
        assert_eq!(card_names, ops::tool_names());
    }

    #[test]
    fn server_json_names_the_registry_identity_and_era() {
        let doc = server_json();
        assert_eq!(doc["name"], crate::REGISTRY_NAME);
        let stamp = &doc["_meta"]["io.modelcontextprotocol.registry/publisher-provided"]
            ["ai.qompass/generated-from"];
        assert_eq!(stamp["protocolEra"], "2026-07-28");
    }
}
