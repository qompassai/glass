# glass-e2e — black-box end-to-end verification harness for Glass

A live-session verification suite for the Glass rendezvous (hbbs) and
relay (hbbr) servers. It stands up a complete Glass deployment on
loopback — the servers built from this repository, a host endpoint,
and a viewer endpoint — establishes a real remote-desktop session
through them, and asserts measured properties of that session. It
exists because Glass's servers previously had no end-to-end evidence
at all: unit tests pass while nothing proves a session can carry
video, audio, and input between two endpoints.

## Assertions

Every assertion is a measured check with a threshold; the harness
prints the measured values and exits non-zero if any fail.

| # | Assertion | Stimulus | Pass condition |
|---|-----------|----------|----------------|
| 1 | `frames_decode_and_change` | host fixture paints solid red, then blue | viewer's decoded picture (saturated-pixel mean) tracks both: dominant channel ≥ 150, others ≤ 90 |
| 2 | `audio_tone_fft` | 440 Hz sine played into the host's audio sink for 4 s | best 1 s window of the viewer's recorded output: Goertzel amplitude at 440 Hz ≥ 200 and ≥ 10× the 300 Hz and 600 Hz bins |
| 3 | `input_round_trip` | key sequence `g7e2` typed into the viewer session | the host fixture's key log records keycodes `0x2a 0x10 0x1a 0x0b` in order |
| 4 | `frame_cadence` | host fixture flips black/white every 50 ms (20 transitions/s) | ≥ 6 visible transitions/s in a 4 s, 60 fps capture of the viewer |
| 5 | `relay_path` | the topology below (direct path unavailable) | ≥ 2 established TCP legs to hbbr's port and hbbr's log records the pair (`got paired`) |

## Topology

```
            root namespace                      viewer namespace (user+mount+net)
 ┌───────────────────────────────┐   slirp4netns  ┌──────────────────────────────┐
 │ hbbs :31116   hbbr :31117     │ ◄───────────── │ viewer endpoint (RustDesk)   │
 │ host endpoint (RustDesk)      │   10.0.2.2 gw  │ Xvfb :92, own PipeWire       │
 │ Xvfb :91, own PipeWire        │                │ own /tmp/RustDesk (bind)     │
 │ fixture screen (glass-e2e-    │                └──────────────────────────────┘
 │   fixture, this crate)        │
 └───────────────────────────────┘
```

* The **viewer runs in a separate network namespace** behind
  slirp4netns. From there, the host endpoint's direct addresses are
  unreachable (its intranet socket is on the root namespace's
  loopback), so the session can only be established through hbbr.
  hbbs is started with `-r <lan-address>:31117` — the relay address
  both namespaces can reach.
* Each endpoint gets its own Xvfb display (host 1280×1024 — Xvfb's
  RandR advertises that mode and the endpoint believes it, so the
  framebuffer must match it; viewer 1280×720), its own D-Bus session,
  and its own PipeWire/PipeWire-Pulse/WirePlumber stack with a null
  sink (`e2e_sink`) as the default device.
* Each endpoint also gets a **private `/tmp/RustDesk`** (bind mount
  inside its mount namespace). RustDesk keeps a per-user IPC service
  at that fixed path and a GUI adopts the service's configuration;
  without the bind, two endpoints on one machine cross-contaminate
  each other's config and the second GUI never really starts.
* The host endpoint is forced to X11 capture with
  `RUSTDESK_FORCED_DISPLAY_SERVER=x11`: the endpoint otherwise
  detects the *machine's* logind seat0 session (on a Wayland desktop
  it would attempt portal/PipeWire capture of the operator's real
  session, which a seat must never touch).

Nothing attaches to the operator's own session, displays, or audio.

## The endpoint fixture

Glass ships no first-party host or viewer, so the harness's
endpoints are the reference client Glass deployments actually use:
**RustDesk 1.3.9** (official release package
`rustdesk-1.3.9-0-x86_64.pkg.tar.zst`, sha256
`ede7a0aa6f48e263ab2fcc39f00c03212937a5253434c73202a5ccae136ec167`),
extracted into the seat — never installed, never a build or runtime
dependency of Glass itself. The servers under test are always
Glass's own, built from this tree.

Why 1.3.9 and not the newest client: 1.5.x probes the machine for a
Wayland session at the logind level and cannot be seated on Xvfb;
1.3.9 honours `RUSTDESK_FORCED_DISPLAY_SERVER=x11` (upstream PR
#7811). One compatibility shim is needed: 1.3.9 links
`libxdo.so.3` while current distributions ship `libxdo.so.4`; the
harness provides the requested soname as a symlink inside the seat.

**Limits.** The harness verifies Glass's servers through the
reference client. It does not verify a future first-party Glass
host/viewer (that is the viewer/host work item, which will need its
own gates), and it runs on one machine: it proves rendezvous,
registration, authentication, relay pairing, and media/input flow,
not WAN behaviour or NAT traversal classes beyond the forced-relay
path.

## Running

```sh
crates/glass-e2e/run-gate.sh
```

builds the server workspace and the harness, then runs the suite.
The suite itself is the `glass-e2e` binary:

```sh
glass-e2e --repo <glass tree> --client-dir <extracted fixture> --seat <dir>
```

(or `GLASS_E2E_REPO` / `GLASS_E2E_CLIENT_DIR` / `GLASS_E2E_SEAT`).
Exit codes: 0 = all assertions pass; 1 = an assertion failed;
2 = setup failure. A JSON report lands in `<seat>/report.json`; the
seat (with all endpoint and server logs) is kept for forensics.

Prerequisites on the host: Xvfb, ffmpeg, xdotool, pactl, PipeWire +
WirePlumber, dbus-run-session, unshare/nsenter (util-linux),
slirp4netns, sqlite3, iproute2 — and the fixture package extracted
at `~/.local/share/pax/glass-e2e/fixture/rustdesk-1.3.9` (or wherever
`GLASS_E2E_CLIENT_DIR` points).

## The host fixture screen

`glass-e2e-fixture` (second binary in this crate) is the known
screen and known input sink on the host display: a fullscreen X11
window that paints what `control.txt` commands (`SOLID <rrggbb>` /
`FLIP <period-ms>`) and appends every key press it receives to
`keys.log`. It re-asserts input focus periodically — in a bare Xvfb
seat, focus is the only input-routing rule, and the endpoint's
connection manager may move it.
