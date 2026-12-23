#!/bin/bash
# Glass black-box end-to-end gate.
#
# Builds the Glass server workspace and this harness, then runs the
# harness against a live loopback session (hbbs + hbbr + host and
# viewer endpoints) and fails if any assertion fails.
#
# Environment:
#   GLASS_E2E_CLIENT_DIR  extracted RustDesk 1.3.9 fixture package
#                         (default: ~/.local/share/pax/glass-e2e/fixture/rustdesk-1.3.9)
#   GLASS_E2E_SEAT        seat directory for the run
#                         (default: ~/.local/share/pax/glass-e2e/seat —
#                         deliberately short: the seat path is embedded
#                         in per-endpoint Unix socket paths, and long
#                         paths break the endpoint's audio service)
#
# The fixture client is a test fixture, not a dependency; see README.md
# for provenance and the endpoint rationale.
set -euo pipefail

CRATE_DIR=$(cd "$(dirname "$0")" && pwd)
REPO=$(cd "$CRATE_DIR/../.." && pwd)
CLIENT_DIR=${GLASS_E2E_CLIENT_DIR:-$HOME/.local/share/pax/glass-e2e/fixture/rustdesk-1.3.9}
SEAT=${GLASS_E2E_SEAT:-$HOME/.local/share/pax/glass-e2e/seat}

if [ ! -x "$CLIENT_DIR/usr/share/rustdesk/rustdesk" ]; then
  echo "glass-e2e gate: fixture client not found at $CLIENT_DIR" >&2
  echo "Extract rustdesk-1.3.9-0-x86_64.pkg.tar.zst there (see crates/glass-e2e/README.md)." >&2
  exit 2
fi

cd "$REPO"
# The server's sqlx query! macros validate against a live database at
# compile time (src/database.rs); a fresh checkout has none. Seed one
# with the schema of record (Database::create_tables, mirrored in
# seed-db.sql beside this script). db_v2.sqlite3 is gitignored.
if [ ! -f db_v2.sqlite3 ]; then
  sqlite3 db_v2.sqlite3 < "$CRATE_DIR/seed-db.sql"
fi
export DATABASE_URL="sqlite://$REPO/db_v2.sqlite3"

cargo build --workspace
cargo build --manifest-path "$CRATE_DIR/Cargo.toml"

exec "$CRATE_DIR/target/debug/glass-e2e" \
  --repo "$REPO" \
  --client-dir "$CLIENT_DIR" \
  --seat "$SEAT"
