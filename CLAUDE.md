# CLAUDE.md — glass

Read `AGENTS.md` first: it is the primary instruction file for
this repo. Do not assume another instruction file was auto-loaded.
If anything here conflicts with `AGENTS.md`, surface the conflict
instead of silently weakening the repo rules in `AGENTS.md`.

## Claude Code notes

- Repo shape, from its own README: Glass is a self-hosted
  rendezvous and relay server for remote-desktop clients —
  `hbbs` (ID/rendezvous), `hbbr` (relay), and `glass-utils`
  (key and diagnostics tooling) — derived from the RustDesk
  open-source server codebase, with the licensing split recorded
  in `LICENSE-DUAL`, `LICENSE-AGPL`, and `LICENSE-APACHE`.
- Skills discovery: `.claude/skills/` is the Claude Code skills
  slot. This repo also carries a skill in evidence at
  `skills/glass-faces/` (`glass-faces`: operating the fleet faces
  for Glass — server status, doctor probes, host capability
  reports) — read it when a task matches its description.
- Memory: current-work notes live at `.ai/memory/current.md`;
  read it before assuming status.
- Build facts from the README and flake: the Rust toolchain is
  pinned in `rust-toolchain.toml` (Rust 1.96.0); `nix build`
  produces the binaries in `./result/bin/` and `nix develop`
  opens a shell with the same pinned toolchain. Note the sqlx
  prerequisite the README and flake describe: queries are
  type-checked against a live sqlite database at compile time.
