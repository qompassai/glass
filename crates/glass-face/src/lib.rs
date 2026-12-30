//! glass-face core: the operations every Glass face serves.
//!
//! Glass itself is the estate's secure remote portal: the `hbbs`
//! rendezvous server and `hbbr` relay server (RustDesk-derived, in
//! the parent package). This crate adds the fleet faces — MCP, A2A,
//! TUI, GUI — over one dispatch, per the dual-usability doctrine:
//! every operation exists once, in [`ops::dispatch`], and each face
//! is a thin shell over it.
//!
//! Bounds: every probe carries a deadline, every input a size cap,
//! and no operation mutates the server it observes. Observation only:
//! starting/stopping Glass servers stays with the operator's service
//! manager, never with a face.

#![forbid(unsafe_code)]

pub mod a2a;
pub mod caps;
pub mod card;
pub mod config;
pub mod drive_client;
pub mod ops;
pub mod paths;
pub mod status;

#[cfg(feature = "mcp")]
pub mod mcp;

/// The MCP protocol era this server speaks — the fleet's modern era
/// (D-113). No other era is served.
pub const PROTOCOL_ERA: &str = "2026-07-28";

/// Crate version, surfaced by every face's about/status output.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Registry identity under the repo standard.
pub const REGISTRY_NAME: &str = "ai.qompass/glass-face";
