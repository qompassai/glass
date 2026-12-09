---
name: glass-faces
description: Operate glass-face, the fleet faces for Qompass AI Glass (hbbs/hbbr rendezvous + relay server): check server status, run doctor probes, read the host render/compute capability report and per-platform backend matrix, and read the XDG path-class resolution. Use when a task asks whether a Glass pair is serving, which GPU/compute backends a host offers, or where glass-face keeps its config/data/cache.
---

# Glass Faces

`glass-face` (in `crates/glass-face/`) is one Rust core with five
faces over a single dispatch — MCP (rmcp, modern era 2026-07-28
only), A2A (HTTP JSON-RPC), a ratatui TUI, a Slint GUI, and this
CLI. A behaviour fixed in the core is fixed on every face.

## Commands

```bash
glass-face status [--host H] [--workdir D]   # pair probe + key/DB facts
glass-face doctor [--host H]                 # port-by-port diagnosis
glass-face capabilities                      # backends detected + platform matrix
glass-face paths                             # XDG class resolution for this host
glass-face mcp                               # MCP server over stdio
glass-face a2a [--bind 127.0.0.1:8734]       # A2A face + /.well-known/agent-card.json
glass-face tui                               # console (Tab switches, r refreshes, q quits)
glass-face gui                               # Slint window
glass-face card [--out DIR]                  # regenerate server.json + agent-card.json
```

## Rules of the house

- Observation only: no face starts, stops, or reconfigures a Glass
  server. Service management stays with the operator.
- Capabilities are evidence, not assumption: a backend is
  "detected" only when its runtime is found on the host. The
  per-platform matrix (Vulkan first everywhere; CUDA never on
  Android) is design data in `src/caps.rs`.
- Paths follow the XDG fleet standard via `src/paths.rs`:
  per-user by default on every platform, rootfull system dirs only
  under `GLASS_FACE_ROOTFULL=1`, explicit `GLASS_FACE_<CLASS>_DIR`
  overrides win.
- The agent card and `server.json` are derived artefacts: regenerate
  with `glass-face card`, never hand-edit.
