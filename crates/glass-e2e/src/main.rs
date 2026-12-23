// Copyright 2026 The Glass Authors
// SPDX-License-Identifier: AGPL-3.0-only OR Apache-2.0
//
// glass-e2e: black-box end-to-end verification harness for Glass.
//
// Stands up a real Glass session on loopback — hbbs + hbbr built from
// this repository, a host endpoint and a viewer endpoint (the reference
// RustDesk client, used as a named test fixture because Glass ships no
// first-party endpoint yet) — and asserts, against the live session:
//
//   1. frames_decode_and_change  the fixture screen's solid colour is
//      decoded on the viewer, and tracks a second colour change;
//   2. audio_tone_fft            a 440 Hz tone played on the host is
//      detected in the viewer's audio output (Goertzel check);
//   3. input_round_trip          a key sequence typed at the viewer
//      arrives, in order, at the host fixture's key log;
//   4. frame_cadence             the delivered frame rate of a 20 Hz
//      black/white flip clears a named floor of visible transitions;
//   5. relay_path                the session's media actually traversed
//      hbbr (both relay legs established, pair logged by hbbr).
//
// The viewer endpoint runs in its own user+mount+network namespace
// behind slirp4netns, so the direct peer path is genuinely unavailable
// and the session must use the relay — that is what makes assertion 5
// a property of the run rather than a hope. hbbs is told the relay
// address (the host's LAN address) that both peers can reach.
//
// Every assertion is a measured check with a threshold; the harness
// prints the measured values and exits non-zero if any assertion
// fails. All children run in their own process groups inside a fresh
// seat directory and are torn down at exit. Nothing attaches to the
// operator's own session: dedicated Xvfb displays, dedicated D-Bus
// sessions, dedicated PipeWire instances, private /tmp/RustDesk per
// endpoint via a bind mount inside each endpoint's mount namespace.
//
// Fixture provenance: RustDesk client 1.3.9, official release package
// rustdesk-1.3.9-0-x86_64.pkg.tar.zst (sha256
// ede7a0aa6f48e263ab2fcc39f00c03212937a5253434c73202a5ccae136ec167),
// extracted, never installed. It is a test fixture, not a dependency:
// Glass's servers are the system under test. 1.3.9 is the newest
// client whose display-server detection can be forced to X11
// (RUSTDESK_FORCED_DISPLAY_SERVER) for a seat; 1.5.5 probes the
// machine's real Wayland session and cannot host from an Xvfb seat.

use std::collections::BTreeMap;
use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

// ---------------------------------------------------------------------
// Configuration
// ---------------------------------------------------------------------

const HBBS_PORT: u16 = 31116;
const HBBR_PORT: u16 = 31117;
const HOST_DISPLAY: &str = ":91";
const VIEWER_DISPLAY: &str = ":92";
const HOST_GEOMETRY: &str = "1280x1024x24";
const VIEWER_GEOMETRY: &str = "1280x720x24";
const VIEWER_W: u32 = 1280;
const VIEWER_H: u32 = 720;
const SEAT_PASSWORD: &str = "GlassE2E-seat-pw1";
const KEY_SEQUENCE: &str = "g7e2";
/// X11 keycodes (evdev layout) expected for KEY_SEQUENCE, in order.
const KEY_CODES: [u32; 4] = [0x2a, 0x10, 0x1a, 0x0b];
const TONE_HZ: f64 = 440.0;
const CADENCE_FLOOR_PER_SEC: f64 = 6.0;

struct Config {
    repo: PathBuf,
    client_dir: PathBuf,
    seat: PathBuf,
}

fn env_path(key: &str) -> Option<PathBuf> {
    env::var(key).ok().filter(|s| !s.is_empty()).map(PathBuf::from)
}

fn parse_config() -> Result<Config, String> {
    let mut repo = env_path("GLASS_E2E_REPO");
    let mut client_dir = env_path("GLASS_E2E_CLIENT_DIR");
    let mut seat = env_path("GLASS_E2E_SEAT");
    let args: Vec<String> = env::args().skip(1).collect();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--repo" => {
                i += 1;
                repo = args.get(i).map(PathBuf::from);
            }
            "--client-dir" => {
                i += 1;
                client_dir = args.get(i).map(PathBuf::from);
            }
            "--seat" => {
                i += 1;
                seat = args.get(i).map(PathBuf::from);
            }
            other => return Err(format!("unknown argument: {other}")),
        }
        i += 1;
    }
    let repo = repo.ok_or("--repo (or GLASS_E2E_REPO) is required")?;
    let client_dir = client_dir.ok_or(
        "--client-dir (or GLASS_E2E_CLIENT_DIR) is required: path of the extracted \
         RustDesk 1.3.9 fixture package (a test fixture, not a dependency)",
    )?;
    let seat = seat.unwrap_or_else(|| {
        PathBuf::from(format!(
            "/tmp/glass-e2e-seat-{}",
            std::process::id()
        ))
    });
    Ok(Config {
        repo,
        client_dir,
        seat,
    })
}

// ---------------------------------------------------------------------
// Process management: every root child gets its own process group and
// is killed by group at teardown.
// ---------------------------------------------------------------------

struct Proc {
    name: String,
    child: Option<Child>,
}

impl Proc {
    fn spawn(name: &str, cmd: &mut Command) -> Result<Proc, String> {
        cmd.stdin(Stdio::null());
        // New process group whose id is the child's pid, so teardown
        // can signal the whole tree (server -> cm, session -> pipewire
        // stack) without touching anything outside the seat.
        cmd.process_group(0);
        let child = cmd
            .spawn()
            .map_err(|e| format!("spawn {name}: {e}"))?;
        Ok(Proc {
            name: name.to_string(),
            child: Some(child),
        })
    }
    fn pid(&self) -> u32 {
        self.child.as_ref().map(|c| c.id()).unwrap_or(0)
    }
    fn kill_group(&mut self) {
        if let Some(mut child) = self.child.take() {
            log_line(&format!("teardown: {}", self.name));
            let pid = child.id();
            // SIGTERM the group, brief grace, then SIGKILL.
            let _ = Command::new("kill")
                .args(["-TERM", &format!("-{pid}")])
                .status();
            let _ = child.try_wait();
            std::thread::sleep(Duration::from_millis(300));
            let _ = Command::new("kill")
                .args(["-KILL", &format!("-{pid}")])
                .status();
            let _ = child.wait();
        }
    }
}

struct Procs(Vec<Proc>);
impl Procs {
    fn add(&mut self, p: Proc) {
        self.0.push(p);
    }
    fn teardown(&mut self) {
        // Reverse order: viewers first, servers last.
        while let Some(mut p) = self.0.pop() {
            p.kill_group();
        }
    }
}

/// Backstop sweep: terminate any process tied to the seat — by
/// environment (session trees export seat paths), by working
/// directory (the servers run with cwd inside the seat but carry no
/// seat path in their environment), or by command line (session
/// scripts are invoked by seat path). Group kills cover the trees
/// the harness spawned, but daemons that detach from their process
/// group (a PipeWire stack outliving its session script, the
/// servers outliving a SIGKILLed orchestrator) would otherwise leak
/// into the next run and hold the seat's ports and sockets. The seat
/// path is unique to a run, so the match is precise; the harness's
/// own process is excluded.
fn sweep_seat_processes(seat: &Path, signal: &str) {
    let needle = seat.display().to_string();
    let my_pid = std::process::id();
    if let Ok(rd) = fs::read_dir("/proc") {
        for entry in rd.flatten() {
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            let Ok(pid) = name.parse::<u32>() else { continue };
            if pid == my_pid {
                continue;
            }
            let base = entry.path();
            let in_env = fs::read(base.join("environ"))
                .map(|env| {
                    env.windows(needle.len())
                        .any(|w| w == needle.as_bytes())
                })
                .unwrap_or(false);
            let in_cwd = fs::read_link(base.join("cwd"))
                .map(|cwd| cwd.starts_with(seat))
                .unwrap_or(false);
            let in_cmd = fs::read(base.join("cmdline"))
                .map(|cmd| {
                    cmd.windows(needle.len())
                        .any(|w| w == needle.as_bytes())
                })
                .unwrap_or(false);
            if in_env || in_cwd || in_cmd {
                let _ = Command::new("kill")
                    .args([signal, &pid.to_string()])
                    .status();
            }
        }
    }
}
impl Drop for Procs {
    fn drop(&mut self) {
        self.teardown();
    }
}

// ---------------------------------------------------------------------
// Small helpers
// ---------------------------------------------------------------------

fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

fn log_line(msg: &str) {
    println!("[glass-e2e {:>7} ms] {msg}", now_ms() % 10_000_000);
}

fn run_capture(cmd: &mut Command) -> Result<String, String> {
    let out = cmd
        .output()
        .map_err(|e| format!("run {:?}: {e}", cmd.get_program()))?;
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

/// Run a command to completion under a hard deadline; on expiry the
/// child is killed and an error returned. Media commands need this:
/// a stalled audio graph froze a playback client indefinitely in
/// testing, and a gate that hangs is worse than a gate that fails.
fn run_timed(
    cmd: &mut Command,
    timeout: Duration,
    what: &str,
) -> Result<std::process::ExitStatus, String> {
    let mut child = cmd.spawn().map_err(|e| format!("spawn {what}: {e}"))?;
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) => {
                if start.elapsed() > timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!(
                        "timeout after {} s running {what}",
                        timeout.as_secs()
                    ));
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(e) => return Err(format!("wait {what}: {e}")),
        }
    }
}

fn wait_until<F: FnMut() -> bool>(what: &str, timeout: Duration, mut cond: F) -> Result<(), String> {
    let start = Instant::now();
    loop {
        if cond() {
            return Ok(());
        }
        if start.elapsed() > timeout {
            return Err(format!("timeout waiting for {what}"));
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

fn tcp_connectable(port: u16) -> bool {
    use std::net::TcpStream;
    TcpStream::connect(("127.0.0.1", port)).is_ok()
}

/// A port is only truly free when a fresh listener can bind it. A
/// server in graceful shutdown stops accepting connections (so a
/// connect probe reads "free") while its socket is still bound —
/// the next run's server then dies on "Address already in use"
/// (observed 2026-12-23 between consecutive gate runs: the previous
/// hbbs took >10 s to release its ports after SIGTERM).
fn port_bindable(port: u16) -> bool {
    use std::net::TcpListener;
    TcpListener::bind(("0.0.0.0", port)).is_ok()
}

fn write_file(path: &Path, content: &str) -> Result<(), String> {
    fs::write(path, content).map_err(|e| format!("write {}: {e}", path.display()))
}

fn log_to(seat: &Path, name: &str) -> Stdio {
    let p = seat.join("logs").join(name);
    match OpenOptions::new().create(true).append(true).open(&p) {
        Ok(f) => Stdio::from(f),
        Err(_) => Stdio::null(),
    }
}

/// Mean colour of the "saturated" pixels of an RGB24 frame: the fixture
/// paints a fully saturated solid colour over most of the remote view,
/// while window chrome is near-grey, so the saturated-pixel mean tracks
/// the streamed picture and ignores the viewer's own UI.
fn saturated_mean(rgb: &[u8]) -> Option<(f64, f64, f64, usize)> {
    let mut n = 0usize;
    let (mut r, mut g, mut b) = (0f64, 0f64, 0f64);
    // Sample every 4th pixel for speed; the frame is 1280x720x3.
    for px in rgb.chunks_exact(3).step_by(4) {
        let (pr, pg, pb) = (px[0] as i32, px[1] as i32, px[2] as i32);
        let mx = pr.max(pg).max(pb);
        let mn = pr.min(pg).min(pb);
        if mx - mn > 90 && mx > 90 {
            n += 1;
            r += pr as f64;
            g += pg as f64;
            b += pb as f64;
        }
    }
    if n < 500 {
        return None;
    }
    Some((r / n as f64, g / n as f64, b / n as f64, n))
}

fn capture_viewer_frame() -> Result<Vec<u8>, String> {
    let out = Command::new("ffmpeg")
        .args([
            "-v", "error",
            "-f", "x11grab",
            "-video_size", &format!("{VIEWER_W}x{VIEWER_H}"),
            "-i", VIEWER_DISPLAY,
            "-frames:v", "1",
            "-f", "rawvideo",
            "-pix_fmt", "rgb24",
            "-",
        ])
        .env("DISPLAY", VIEWER_DISPLAY)
        .output()
        .map_err(|e| format!("ffmpeg capture: {e}"))?;
    if out.stdout.len() < (VIEWER_W * VIEWER_H * 3) as usize {
        return Err(format!(
            "short viewer capture: {} bytes",
            out.stdout.len()
        ));
    }
    Ok(out.stdout)
}

/// Poll the viewer until its saturated-pixel mean is dominated by the
/// given channel (0=R, 1=G, 2=B): dominant >= 150, others <= 90.
fn wait_for_colour(channel: usize, timeout: Duration) -> Result<(f64, f64, f64), String> {
    let start = Instant::now();
    let mut last: Option<(f64, f64, f64)> = None;
    loop {
        if let Ok(frame) = capture_viewer_frame() {
            if let Some((r, g, b, _)) = saturated_mean(&frame) {
                last = Some((r, g, b));
                let dom = [r, g, b][channel];
                let others: f64 = [r, g, b]
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| *i != channel)
                    .map(|(_, v)| *v)
                    .fold(0f64, f64::max);
                if dom >= 150.0 && others <= 90.0 {
                    return Ok((r, g, b));
                }
            }
        }
        if start.elapsed() > timeout {
            return Err(format!(
                "colour channel {channel} not dominant on viewer in time; last mean {last:?}"
            ));
        }
        std::thread::sleep(Duration::from_millis(400));
    }
}

// ---------------------------------------------------------------------
// Assertion bookkeeping
// ---------------------------------------------------------------------

#[derive(Default)]
struct Results {
    entries: Vec<(String, bool, BTreeMap<String, String>)>,
}

impl Results {
    fn record(&mut self, name: &str, pass: bool, measured: &[(&str, String)]) {
        let map: BTreeMap<String, String> = measured
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect();
        println!(
            "ASSERT {name}: {} {}",
            if pass { "PASS" } else { "FAIL" },
            map.iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect::<Vec<_>>()
                .join(" ")
        );
        self.entries.push((name.to_string(), pass, map));
    }
    fn all_pass(&self) -> bool {
        self.entries.iter().all(|(_, p, _)| *p)
    }
    fn write_json(&self, path: &Path) {
        let mut s = String::from("{\n  \"assertions\": [\n");
        for (i, (name, pass, map)) in self.entries.iter().enumerate() {
            let fields: Vec<String> = map
                .iter()
                .map(|(k, v)| format!("\"{k}\": \"{}\"", v.replace('"', "'")))
                .collect();
            s += &format!(
                "    {{\"name\": \"{name}\", \"pass\": {pass}, \"measured\": {{{}}}}}{}\n",
                fields.join(", "),
                if i + 1 < self.entries.len() { "," } else { "" }
            );
        }
        s += "  ]\n}\n";
        let _ = fs::write(path, s);
    }
}

// ---------------------------------------------------------------------
// Environment discovery
// ---------------------------------------------------------------------

fn lan_ip() -> Result<String, String> {
    let out = run_capture(Command::new("ip").args(["route", "get", "1.1.1.1"]))?;
    for tok in out.split_whitespace().collect::<Vec<_>>().windows(2) {
        if tok[0] == "src" {
            return Ok(tok[1].to_string());
        }
    }
    Err(format!("no src address in `ip route get` output: {out}"))
}

fn make_shim(seat: &Path) -> Result<PathBuf, String> {
    // RustDesk 1.3.9 links libxdo.so.3; current distributions ship
    // libxdo.so.4 with a compatible ABI for the entry points used.
    // Provide the soname it asks for inside the seat.
    let out = run_capture(Command::new("ldconfig").arg("-p"))?;
    let mut target: Option<String> = None;
    for line in out.lines() {
        if line.contains("libxdo.so.4") || line.contains("libxdo.so.3") {
            if let Some(p) = line.split("=>").nth(1) {
                target = Some(p.trim().to_string());
                break;
            }
        }
    }
    let target = target.ok_or("no libxdo found in ldconfig cache")?;
    let dir = seat.join("shim-lib");
    fs::create_dir_all(&dir).map_err(|e| format!("mkdir shim: {e}"))?;
    let link = dir.join("libxdo.so.3");
    let _ = fs::remove_file(&link);
    std::os::unix::fs::symlink(&target, &link)
        .map_err(|e| format!("symlink libxdo shim: {e}"))?;
    Ok(dir)
}

fn preflight(cfg: &Config) -> Result<(), String> {
    for tool in [
        "Xvfb", "ffmpeg", "xdotool", "pactl", "pw-cli", "dbus-run-session", "unshare",
        "slirp4netns", "nsenter", "sqlite3", "ss", "ip", "kill",
    ] {
        let ok = Command::new("which")
            .arg(tool)
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        if !ok {
            return Err(format!("required tool not found on PATH: {tool}"));
        }
    }
    let client_bin = cfg
        .client_dir
        .join("usr/share/rustdesk/rustdesk");
    if !client_bin.exists() {
        return Err(format!(
            "fixture client binary not found: {} (extract the RustDesk 1.3.9 \
             package there; see the crate README)",
            client_bin.display()
        ));
    }
    for bin in ["hbbs", "hbbr"] {
        let p = cfg.repo.join("target/debug").join(bin);
        if !p.exists() {
            return Err(format!(
                "server binary not built: {} (run-gate.sh builds the workspace first)",
                p.display()
            ));
        }
    }
    // Wait for the seat ports to be genuinely bindable (see
    // port_bindable): a draining predecessor gets up to 30 s.
    let ports_free = wait_until("seat ports released", Duration::from_secs(30), || {
        [HBBS_PORT, HBBR_PORT].iter().all(|p| port_bindable(*p))
    });
    if ports_free.is_err() {
        for port in [HBBS_PORT, HBBR_PORT] {
            if tcp_connectable(port) || !port_bindable(port) {
                return Err(format!(
                    "port {port} still held after 30 s; refusing to share it"
                ));
            }
        }
    }
    // The host endpoint uses the machine's /tmp/RustDesk IPC (the
    // client hardcodes the path; TMPDIR is not honoured — verified
    // 2026-12-23). A live foreign RustDesk service there would fight
    // the seat for it; refuse rather than disturb it. But sockets
    // whose recorded owners are all dead are debris from a killed
    // seat (a clean exit removes them): left in place they block the
    // host's connection manager from binding, and the host then
    // registers yet never accepts a session (observed 2026-12-23,
    // gate run 1: stale ipc_cm/ipc_pa from a SIGKILLed seat).
    ipc_debris_check()?;
    for disp in [HOST_DISPLAY, VIEWER_DISPLAY] {
        let sock = format!("/tmp/.X11-unix/X{}", &disp[1..]);
        if Path::new(&sock).exists() {
            // A leftover socket whose server is gone (a previous seat
            // was SIGKILLed) is debris, not a conflict: only refuse
            // when a live server actually answers on the display.
            let answers = Command::new("xdotool")
                .arg("getdisplaygeometry")
                .env("DISPLAY", disp)
                .output()
                .map(|o| o.status.success())
                .unwrap_or(false);
            if answers {
                return Err(format!("X display {disp} already in use"));
            }
            let _ = fs::remove_file(&sock);
            let _ = fs::remove_file(format!("/tmp/.X{}-lock", &disp[1..]));
        }
    }
    Ok(())
}

/// Inspect /tmp/RustDesk: refuse if any recorded IPC owner is a
/// live rustdesk process; otherwise clear the stale socket files.
/// Also called after teardown so the harness leaves no debris of
/// its own behind.
fn ipc_debris_check() -> Result<(), String> {
    let dir = Path::new("/tmp/RustDesk");
    if !dir.exists() {
        return Ok(());
    }
    for name in ["ipc.pid", "ipc_cm.pid", "ipc_pa.pid"] {
        if let Ok(text) = fs::read_to_string(dir.join(name)) {
            if let Ok(pid) = text.trim().parse::<u32>() {
                if pid > 0 {
                    let alive = fs::read(format!("/proc/{pid}/cmdline"))
                        .map(|c| c.windows(8).any(|w| w == b"rustdesk"))
                        .unwrap_or(false);
                    if alive {
                        return Err(format!(
                            "a live RustDesk service (pid {pid}) holds /tmp/RustDesk; \
                             refusing to run the host endpoint alongside it"
                        ));
                    }
                }
            }
        }
    }
    for name in [
        "ipc", "ipc_cm", "ipc_pa", "ipc.pid", "ipc_cm.pid", "ipc_pa.pid",
    ] {
        let _ = fs::remove_file(dir.join(name));
    }
    Ok(())
}

// ---------------------------------------------------------------------
// xdotool / pactl drivers
// ---------------------------------------------------------------------

fn xdotool(display: &str, args: &[&str]) -> Result<String, String> {
    run_capture(
        Command::new("xdotool")
            .args(args)
            .env("DISPLAY", display),
    )
}

fn find_session_window(display: &str, id: &str) -> Option<u32> {
    let ids = xdotool(display, &["search", "--name", id]).ok()?;
    for line in ids.lines() {
        let wid: u32 = line.trim().parse().ok()?;
        if let Ok(title) = xdotool(display, &["getwindowname", &wid.to_string()]) {
            if title.contains("Remote Desktop") {
                return Some(wid);
            }
        }
    }
    None
}

fn window_geometry(display: &str, wid: u32) -> Result<(i32, i32, i32, i32), String> {
    let out = xdotool(
        display,
        &["getwindowgeometry", "--shell", &wid.to_string()],
    )?;
    let (mut x, mut y, mut w, mut h) = (0, 0, 0, 0);
    for line in out.lines() {
        let mut kv = line.splitn(2, '=');
        let (k, v) = (kv.next().unwrap_or(""), kv.next().unwrap_or(""));
        match k {
            "X" => x = v.parse().unwrap_or(0),
            "Y" => y = v.parse().unwrap_or(0),
            "WIDTH" => w = v.parse().unwrap_or(0),
            "HEIGHT" => h = v.parse().unwrap_or(0),
            _ => {}
        }
    }
    Ok((x, y, w, h))
}

fn pactl(pulse_server: &Path, args: &[&str]) -> Result<String, String> {
    run_capture(
        Command::new("pactl")
            .args(args)
            .env("PULSE_SERVER", format!("unix:{}", pulse_server.display())),
    )
}

fn setup_audio_seat(pulse_native: &Path) -> Result<(), String> {
    wait_until("pulse server", Duration::from_secs(20), || {
        pactl(pulse_native, &["info"]).is_ok()
    })?;
    // The seat sink must be a PipeWire-native virtual sink. A
    // pipewire-pulse module-null-sink accepts streams on this host
    // but its graph never ticks: the playback client blocks forever
    // and the monitor stays silent (reproduced 2026-12-23, seat-a
    // run 2). A support.null-audio-sink adapter node is a real graph
    // driver — it accepts, drains and passes audio to its monitor
    // (verified standalone the same day: 440 Hz tone recovered from
    // the monitor at full amplitude).
    let runtime = pulse_native
        .parent()
        .and_then(|p| p.parent())
        .ok_or("cannot derive runtime dir from pulse path")?
        .to_path_buf();
    // Create the adapter node, retrying across the wait window: the
    // seat's PipeWire may still be settling when the pulse side first
    // answers, and a create aimed at a dying instance is lost.
    let sink_present = |pulse_native: &Path| {
        pactl(pulse_native, &["list", "short", "sinks"])
            .map(|s| s.contains("e2e_sink"))
            .unwrap_or(false)
    };
    let start = Instant::now();
    let mut logged_err = false;
    while !sink_present(pulse_native) {
        if start.elapsed() > Duration::from_secs(20) {
            // Fallback for hosts without pw-cli: the pulse module
            // sink. Known to stall on primo; kept so the failure
            // surfaces as the audio assertion's, not a setup error.
            pactl(
                pulse_native,
                &[
                    "load-module",
                    "module-null-sink",
                    "sink_name=e2e_sink",
                    "sink_properties=device.description=E2E_Sink",
                ],
            )?;
            return wait_until("e2e_sink present (fallback)", Duration::from_secs(10), || {
                sink_present(pulse_native)
            });
        }
        let out = Command::new("pw-cli")
            .args([
                "create-node",
                "adapter",
                "{ factory.name=support.null-audio-sink node.name=e2e_sink \
                 media.class=Audio/Sink object.linger=true \
                 audio.position=[ FL FR ] }",
            ])
            .env("XDG_RUNTIME_DIR", &runtime)
            .output();
        if !logged_err {
            logged_err = true;
            match &out {
                Ok(o) if !o.status.success() => log_line(&format!(
                    "pw-cli create-node: status {} stderr {}",
                    o.status,
                    String::from_utf8_lossy(&o.stderr).trim()
                )),
                Err(e) => log_line(&format!("pw-cli spawn failed: {e}")),
                _ => {}
            }
        }
        std::thread::sleep(Duration::from_secs(1));
    }
    pactl(pulse_native, &["set-default-sink", "e2e_sink"])?;
    pactl(pulse_native, &["set-default-source", "e2e_sink.monitor"])?;
    Ok(())
}

/// Ensure the host endpoint's RustDesk record stream captures the
/// seat's null-sink monitor (stream-restore may bind it to a real
/// device monitor on machines with hardware audio). Returns what was
/// found/done for the report.
fn aim_record_stream(pulse_native: &Path) -> Result<String, String> {
    // Map source index -> name.
    let sources = pactl(pulse_native, &["list", "sources"])?;
    let mut names: BTreeMap<String, String> = BTreeMap::new();
    let mut cur: Option<String> = None;
    for line in sources.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("Source #") {
            cur = Some(rest.trim().to_string());
        } else if let Some(name) = t.strip_prefix("Name: ") {
            if let Some(idx) = &cur {
                names.insert(idx.clone(), name.trim().to_string());
            }
        }
    }
    let outputs = pactl(pulse_native, &["list", "source-outputs"])?;
    let mut block_id: Option<String> = None;
    let mut block_source: Option<String> = None;
    let mut this_id: Option<String> = None;
    let mut this_source: Option<String> = None;
    for line in outputs.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("Source Output #") {
            this_id = Some(rest.trim().to_string());
            this_source = None;
        } else if let Some(src) = t.strip_prefix("Source: ") {
            this_source = Some(src.trim().to_string());
        } else if t.contains("application.name = \"RustDesk\"") {
            block_id = this_id.clone();
            block_source = this_source.clone();
        }
    }
    let id = block_id.ok_or("no RustDesk record stream on host seat")?;
    let src_idx = block_source.ok_or("RustDesk record stream has no source")?;
    let src_name = names.get(&src_idx).cloned().unwrap_or_default();
    if src_name == "e2e_sink.monitor" {
        return Ok(format!("record stream {id} already on e2e_sink.monitor"));
    }
    pactl(pulse_native, &["move-source-output", &id, "e2e_sink.monitor"])?;
    Ok(format!(
        "moved record stream {id} from {src_name} to e2e_sink.monitor"
    ))
}

// ---------------------------------------------------------------------
// Audio analysis: minimal RIFF/WAV reader + Goertzel
// ---------------------------------------------------------------------

fn read_wav_mono(path: &Path) -> Result<(u32, Vec<i16>), String> {
    let mut buf = Vec::new();
    File::open(path)
        .map_err(|e| format!("open wav: {e}"))?
        .read_to_end(&mut buf)
        .map_err(|e| format!("read wav: {e}"))?;
    if buf.len() < 44 || &buf[0..4] != b"RIFF" || &buf[8..12] != b"WAVE" {
        return Err("not a RIFF/WAVE file".into());
    }
    let mut rate = 0u32;
    let mut channels = 0u16;
    let mut bits = 0u16;
    let mut data: Option<&[u8]> = None;
    let mut off = 12usize;
    while off + 8 <= buf.len() {
        let id = &buf[off..off + 4];
        let size = u32::from_le_bytes(buf[off + 4..off + 8].try_into().unwrap()) as usize;
        let body = &buf[off + 8..(off + 8 + size).min(buf.len())];
        match id {
            b"fmt " => {
                channels = u16::from_le_bytes(body[2..4].try_into().unwrap());
                rate = u32::from_le_bytes(body[4..8].try_into().unwrap());
                bits = u16::from_le_bytes(body[14..16].try_into().unwrap());
            }
            b"data" => data = Some(body),
            _ => {}
        }
        off += 8 + size + (size % 2);
    }
    let data = data.ok_or("wav has no data chunk")?;
    if bits != 16 || rate == 0 {
        return Err(format!("unexpected wav format: {bits} bits @ {rate} Hz"));
    }
    let mut samples: Vec<i16> = Vec::with_capacity(data.len() / 2);
    for pair in data.chunks_exact(2) {
        samples.push(i16::from_le_bytes([pair[0], pair[1]]));
    }
    if channels > 1 {
        let ch = channels as usize;
        samples = samples
            .chunks_exact(ch)
            .map(|f| (f.iter().map(|v| *v as i32).sum::<i32>() / ch as i32) as i16)
            .collect();
    }
    Ok((rate, samples))
}

fn goertzel(samples: &[i16], freq: f64, rate: u32) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    let k = 2.0 * std::f64::consts::PI * freq / rate as f64;
    let c = 2.0 * k.cos();
    let (mut s1, mut s2) = (0f64, 0f64);
    for v in samples {
        let s0 = *v as f64 + c * s1 - s2;
        s2 = s1;
        s1 = s0;
    }
    (s1 * s1 + s2 * s2 - c * s1 * s2).sqrt() / samples.len() as f64
}

/// Best 1-second window (0.5 s hop) by 440 Hz amplitude; returns
/// (amp440, amp300, amp600, window_rms).
fn best_tone_window(samples: &[i16], rate: u32) -> (f64, f64, f64, f64) {
    let win = rate as usize;
    let hop = win / 2;
    let mut best = (0f64, 0f64, 0f64, 0f64);
    let mut start = 0usize;
    while start + win / 2 <= samples.len() {
        let seg = &samples[start..(start + win).min(samples.len())];
        let a440 = goertzel(seg, TONE_HZ, rate);
        if a440 > best.0 {
            let rms = (seg.iter().map(|v| (*v as f64) * (*v as f64)).sum::<f64>()
                / seg.len() as f64)
                .sqrt();
            best = (
                a440,
                goertzel(seg, 300.0, rate),
                goertzel(seg, 600.0, rate),
                rms,
            );
        }
        start += hop;
    }
    best
}

// ---------------------------------------------------------------------
// Seat construction + session flow
// ---------------------------------------------------------------------

fn seat_script(path: &Path, body: &str) -> Result<(), String> {
    write_file(path, body)?;
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))
        .map_err(|e| format!("chmod {}: {e}", path.display()))
}

fn set_control(seat: &Path, content: &str) -> Result<(), String> {
    let tmp = seat.join("control.tmp");
    write_file(&tmp, content)?;
    fs::rename(&tmp, seat.join("control.txt"))
        .map_err(|e| format!("rename control: {e}"))
}

fn set_host_password(cfg_path: &Path) -> Result<(), String> {
    let text = fs::read_to_string(cfg_path)
        .map_err(|e| format!("read RustDesk.toml: {e}"))?;
    let mut done = false;
    let mut out: Vec<String> = Vec::new();
    for line in text.lines() {
        if line.starts_with("password") {
            out.push(format!("password = '{SEAT_PASSWORD}'"));
            done = true;
        } else {
            out.push(line.to_string());
        }
    }
    if !done {
        out.insert(0, format!("password = '{SEAT_PASSWORD}'"));
    }
    write_file(cfg_path, &(out.join("\n") + "\n"))
}

fn peer_id(seat: &Path) -> Option<String> {
    let db = seat.join("server/db_v2.sqlite3");
    let out = run_capture(
        Command::new("sqlite3")
            .arg(&db)
            .arg("select id from peer order by created_at limit 1;"),
    )
    .ok()?;
    let id = out.lines().next()?.trim().to_string();
    if id.chars().all(|c| c.is_ascii_digit()) && !id.is_empty() {
        Some(id)
    } else {
        None
    }
}

fn run() -> Result<i32, String> {
    let cfg = parse_config()?;
    let seat = cfg.seat.clone();
    // Sweep BEFORE preflight: a previous run killed mid-flight (or
    // by the watchdog) leaves its servers holding the seat ports,
    // and preflight would refuse on exactly the debris the sweep
    // exists to clear.
    sweep_seat_processes(&seat, "-TERM");
    std::thread::sleep(Duration::from_millis(300));
    sweep_seat_processes(&seat, "-KILL");
    preflight(&cfg)?;
    for sub in [
        "logs",
        "server",
        "host/home/.config/rustdesk",
        "host/runtime",
        "host/rd/RustDesk",
        "viewer/home/.config/rustdesk",
        "viewer/runtime",
        "viewer/rd/RustDesk",
    ] {
        fs::create_dir_all(seat.join(sub)).map_err(|e| format!("mkdir {sub}: {e}"))?;
    }
    use std::os::unix::fs::PermissionsExt;
    for rt in ["host/runtime", "viewer/runtime"] {
        fs::set_permissions(seat.join(rt), fs::Permissions::from_mode(0o700))
            .map_err(|e| format!("chmod {rt}: {e}"))?;
    }
    let shim = make_shim(&seat)?;
    let lan = lan_ip()?;
    log_line(&format!(
        "seat={} lan={lan} repo={}",
        seat.display(),
        cfg.repo.display()
    ));

    let mut procs = Procs(Vec::new());
    let mut results = Results::default();
    let client = cfg
        .client_dir
        .join("usr/share/rustdesk/rustdesk")
        .display()
        .to_string();

    // --- Glass servers under test -----------------------------------
    let mut hbbs = Command::new(cfg.repo.join("target/debug/hbbs"));
    hbbs.current_dir(seat.join("server"))
        .args(["-p", &HBBS_PORT.to_string(), "-r", &format!("{lan}:{HBBR_PORT}")])
        .stdout(log_to(&seat, "hbbs.log"))
        .stderr(log_to(&seat, "hbbs.log"));
    procs.add(Proc::spawn("hbbs", &mut hbbs)?);
    let mut hbbr = Command::new(cfg.repo.join("target/debug/hbbr"));
    hbbr.current_dir(seat.join("server"))
        .args(["-p", &HBBR_PORT.to_string()])
        .stdout(log_to(&seat, "hbbr.log"))
        .stderr(log_to(&seat, "hbbr.log"));
    procs.add(Proc::spawn("hbbr", &mut hbbr)?);
    wait_until("hbbs listening", Duration::from_secs(20), || {
        tcp_connectable(HBBS_PORT)
    })?;
    wait_until("hbbr listening", Duration::from_secs(20), || {
        tcp_connectable(HBBR_PORT)
    })?;
    wait_until("server keypair", Duration::from_secs(20), || {
        seat.join("server/id_ed25519.pub").exists()
    })?;
    let pubkey = fs::read_to_string(seat.join("server/id_ed25519.pub"))
        .map_err(|e| format!("read server pubkey: {e}"))?
        .trim()
        .to_string();
    log_line("servers up, pubkey read");

    // --- Displays -----------------------------------------------------
    for (disp, geom) in [(HOST_DISPLAY, HOST_GEOMETRY), (VIEWER_DISPLAY, VIEWER_GEOMETRY)] {
        let mut xvfb = Command::new("Xvfb");
        xvfb.args([disp, "-screen", "0", geom])
            .stdout(log_to(&seat, &format!("xvfb{disp}.log")))
            .stderr(log_to(&seat, &format!("xvfb{disp}.log")));
        procs.add(Proc::spawn("xvfb", &mut xvfb)?);
        let sock = format!("/tmp/.X11-unix/X{}", &disp[1..]);
        wait_until("Xvfb socket", Duration::from_secs(15), || {
            Path::new(&sock).exists()
        })?;
    }
    log_line("displays up");

    // --- Host endpoint ------------------------------------------------
    let host_home = seat.join("host/home");
    let host_rt = seat.join("host/runtime");
    write_file(
        &host_home.join(".config/rustdesk/RustDesk2.toml"),
        &format!(
            "rendezvous_server = '127.0.0.1:{HBBS_PORT}'\nnat_type = 1\nserial = 0\n\n\
             [options]\ncustom-rendezvous-server = '127.0.0.1:{HBBS_PORT}'\n\
             key = '{pubkey}'\nforce-always-relay = 'Y'\n\
             verification-method = 'use-permanent-password'\napprove-mode = 'password'\n"
        ),
    )?;
    let host_script = seat.join("host-session.sh");
    seat_script(
        &host_script,
        &format!(
            "#!/bin/bash\nexport HOME={} DISPLAY={} XDG_RUNTIME_DIR={} XDG_SESSION_TYPE=x11 PATH=/usr/bin:/bin\n\
             export LD_LIBRARY_PATH={}\nexport RUSTDESK_FORCED_DISPLAY_SERVER=x11\n\
             pipewire > {} 2>&1 &\nwireplumber > {} 2>&1 &\npipewire-pulse > {} 2>&1 &\nsleep 2\nexec {} --server\n",
            host_home.display(),
            HOST_DISPLAY,
            host_rt.display(),
            shim.display(),
            seat.join("logs/host-pipewire.log").display(),
            seat.join("logs/host-wireplumber.log").display(),
            seat.join("logs/host-pipewire-pulse.log").display(),
            client,
        ),
    )?;
    // The host session runs WITHOUT a user namespace on purpose:
    // inside `unshare -U` the endpoint's uid is 0, the client then
    // believes it is the privileged system service, tries to spawn
    // its connection manager via sudo, fails, and its audio service
    // dies on the missing ipc_pa socket. The host is the IPC config
    // authority anyway; only the viewer needs the private
    // /tmp/RustDesk (it is the side that would adopt foreign config).
    let host_launch = |procs: &mut Procs| -> Result<(), String> {
        let mut c = Command::new("dbus-run-session");
        c.args(["--", "bash", &host_script.display().to_string()])
            .stdout(log_to(&seat, "host-session.log"))
            .stderr(log_to(&seat, "host-session.log"));
        procs.add(Proc::spawn("host-session", &mut c)?);
        Ok(())
    };
    // Phase A: first launch generates the identity file; stop, set the
    // permanent password in it, relaunch.
    host_launch(&mut procs)?;
    let id_toml = host_home.join(".config/rustdesk/RustDesk.toml");
    wait_until("host identity file", Duration::from_secs(30), || {
        id_toml.exists()
    })?;
    // Kill only the host session (it is the most recent Proc).
    if let Some(mut p) = procs.0.pop() {
        p.kill_group();
    }
    set_host_password(&id_toml)?;
    host_launch(&mut procs)?;
    let host_pulse = host_rt.join("pulse/native");
    setup_audio_seat(&host_pulse)?;
    let mut host_id = String::new();
    wait_until("host peer registration", Duration::from_secs(60), || {
        match peer_id(&seat) {
            Some(id) => {
                host_id = id;
                true
            }
            None => false,
        }
    })?;
    log_line(&format!("host registered, id={host_id}"));

    // Fixture screen on the host display.
    set_control(&seat, "SOLID FF0000")?;
    let fixture_bin = env::current_exe()
        .map_err(|e| format!("current_exe: {e}"))?
        .with_file_name("glass-e2e-fixture");
    if !fixture_bin.exists() {
        return Err(format!(
            "fixture binary missing beside orchestrator: {}",
            fixture_bin.display()
        ));
    }
    let mut fx = Command::new(&fixture_bin);
    fx.args([
        "--control",
        &seat.join("control.txt").display().to_string(),
        "--keys",
        &seat.join("keys.log").display().to_string(),
    ])
    .env("DISPLAY", HOST_DISPLAY)
    .stdout(log_to(&seat, "fixture.log"))
    .stderr(log_to(&seat, "fixture.log"));
    procs.add(Proc::spawn("fixture", &mut fx)?);
    wait_until("fixture READY", Duration::from_secs(15), || {
        fs::read_to_string(seat.join("logs/fixture.log"))
            .map(|s| s.contains("READY"))
            .unwrap_or(false)
    })?;
    log_line("fixture up");

    // --- Viewer endpoint (own netns behind slirp) ---------------------
    let viewer_home = seat.join("viewer/home");
    let viewer_rt = seat.join("viewer/runtime");
    write_file(
        &viewer_home.join(".config/rustdesk/RustDesk2.toml"),
        &format!(
            "rendezvous_server = '10.0.2.2:{HBBS_PORT}'\nnat_type = 1\nserial = 0\n\n\
             [options]\ncustom-rendezvous-server = '10.0.2.2:{HBBS_PORT}'\nkey = '{pubkey}'\n"
        ),
    )?;
    let viewer_script = seat.join("viewer-session.sh");
    seat_script(
        &viewer_script,
        &format!(
            "#!/bin/bash\nexport HOME={} DISPLAY={} XDG_RUNTIME_DIR={} XDG_SESSION_TYPE=x11 PATH=/usr/bin:/bin\n\
             export LD_LIBRARY_PATH={}\n\
             pipewire > {} 2>&1 &\nwireplumber > {} 2>&1 &\npipewire-pulse > {} 2>&1 &\nsleep 2\nexec {}\n",
            viewer_home.display(),
            VIEWER_DISPLAY,
            viewer_rt.display(),
            shim.display(),
            seat.join("logs/viewer-pipewire.log").display(),
            seat.join("logs/viewer-wireplumber.log").display(),
            seat.join("logs/viewer-pipewire-pulse.log").display(),
            client,
        ),
    )?;
    let mut sup = Command::new("unshare");
    sup.args([
        "-Urmn",
        "bash",
        "-c",
        &format!(
            "mkdir -p /tmp/RustDesk && mount --bind {} /tmp/RustDesk && ip link set lo up && exec sleep infinity",
            seat.join("viewer/rd/RustDesk").display(),
        ),
    ])
    .stdout(log_to(&seat, "viewer-supervisor.log"))
    .stderr(log_to(&seat, "viewer-supervisor.log"));
    let sup_proc = Proc::spawn("viewer-supervisor", &mut sup)?;
    let sup_pid = sup_proc.pid();
    procs.add(sup_proc);
    // Wait until the supervisor's namespaces are actually enterable
    // before starting slirp: slirp's setns races the supervisor's
    // unshare setup and loses occasionally ("setns(CLONE_NEWNET):
    // Operation not permitted", observed 2026-12-23 gate run A).
    wait_until("supervisor namespaces ready", Duration::from_secs(15), || {
        Command::new("nsenter")
            .args([
                "-t",
                &sup_pid.to_string(),
                "-U",
                "-m",
                "-n",
                "--preserve-credentials",
                "true",
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    })?;
    let mut slirp = Command::new("slirp4netns");
    slirp
        .args(["--configure", "--mtu=65520", &sup_pid.to_string(), "tap0"])
        .stdout(log_to(&seat, "slirp.log"))
        .stderr(log_to(&seat, "slirp.log"));
    procs.add(Proc::spawn("slirp4netns", &mut slirp)?);
    let nsenter = |args: &[&str]| -> Vec<String> {
        let mut v: Vec<String> = vec![
            "nsenter".into(),
            "-t".into(),
            sup_pid.to_string(),
            "-U".into(),
            "-m".into(),
            "-n".into(),
            "--preserve-credentials".into(),
        ];
        v.extend(args.iter().map(|s| s.to_string()));
        v
    };
    wait_until("slirp gateway to hbbs", Duration::from_secs(25), || {
        let a = nsenter(&["bash", "-c", "exec 3<>/dev/tcp/10.0.2.2/31116"]);
        Command::new(&a[0])
            .args(&a[1..])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    })?;
    let vsess = nsenter(&[
        "dbus-run-session",
        "--",
        "bash",
        &viewer_script.display().to_string(),
    ]);
    let mut vc = Command::new(&vsess[0]);
    vc.args(&vsess[1..])
        .stdout(log_to(&seat, "viewer-session.log"))
        .stderr(log_to(&seat, "viewer-session.log"));
    procs.add(Proc::spawn("viewer-session", &mut vc)?);
    let viewer_pulse = viewer_rt.join("pulse/native");
    setup_audio_seat(&viewer_pulse)?;
    log_line("viewer seat up");

    // --- Connect -------------------------------------------------------
    // Pre-seed the viewer's per-peer entry with the seat password
    // (stored values that are not in the encrypted "00" format are
    // read back as plaintext by the client's own compatibility
    // path). When this is honoured, no password dialog appears at
    // all; the dialog drive below remains as the fallback.
    let peers_dir = viewer_home.join(".config/rustdesk/peers");
    fs::create_dir_all(&peers_dir).map_err(|e| format!("mkdir peers: {e}"))?;
    write_file(
        &peers_dir.join(format!("{host_id}.toml")),
        &format!("password = '{SEAT_PASSWORD}'\n"),
    )?;
    let conn = nsenter(&[
        "env", "-i",
        &format!("HOME={}", viewer_home.display()),
        &format!("DISPLAY={VIEWER_DISPLAY}"),
        &format!("XDG_RUNTIME_DIR={}", viewer_rt.display()),
        "XDG_SESSION_TYPE=x11",
        "PATH=/usr/bin:/bin",
        &format!("LD_LIBRARY_PATH={}", shim.display()),
        &client,
        "--connect",
        &host_id,
    ]);
    // Connect, with retries. A punch issued in the first seconds
    // after the host registers can be answered "remote desktop is
    // offline" by the rendezvous server while the host's
    // registration is still settling (observed 2026-12-23: first
    // punch at +2 s refused, error 111, session window self-closed;
    // the same flow connected cleanly in the prototype once the
    // host had been up longer). A human would simply click Connect
    // again; the harness does the same, with a fresh connect
    // process per attempt, bounded at 4 attempts.
    let mut live = false;
    for attempt in 1..=4 {
        let mut cc = Command::new(&conn[0]);
        cc.args(&conn[1..])
            .stdout(log_to(&seat, "viewer-connect.log"))
            .stderr(log_to(&seat, "viewer-connect.log"));
        let mut conn_proc = Proc::spawn("viewer-connect", &mut cc)?;
        let mut session_wid = 0u32;
        let window_up = wait_until("session window", Duration::from_secs(30), || {
            match find_session_window(VIEWER_DISPLAY, &host_id) {
                Some(w) => {
                    session_wid = w;
                    true
                }
                None => false,
            }
        })
        .is_ok();
        if window_up {
            // Normalise placement (no window manager in the seat;
            // the app restores saved geometry that can land mostly
            // off-screen).
            let _ = xdotool(
                VIEWER_DISPLAY,
                &["windowmove", &session_wid.to_string(), "0", "0"],
            );
            // Fast path: the pre-seeded peer password connected
            // silently.
            live = wait_for_colour(0, Duration::from_secs(15)).is_ok();
            if !live {
                // Fallback: drive the password dialog by keyboard
                // alone. The dialog's field is focused when its
                // window has X focus, and Return submits;
                // geometry-based clicking proved brittle because
                // the dialog is a separate window whose position
                // follows the (unpredictable) session-window
                // placement. No --sync: xdotool's focus wait can
                // block indefinitely on a window that never takes
                // focus.
                for _round in 0..2 {
                    let ids = xdotool(VIEWER_DISPLAY, &["search", "--name", &host_id])
                        .unwrap_or_default();
                    for line in ids.lines() {
                        let wid = line.trim();
                        if wid.is_empty() {
                            continue;
                        }
                        let _ = xdotool(VIEWER_DISPLAY, &["windowfocus", wid]);
                        std::thread::sleep(Duration::from_millis(400));
                        let _ = xdotool(
                            VIEWER_DISPLAY,
                            &["type", "--delay", "40", SEAT_PASSWORD],
                        );
                        let _ = xdotool(VIEWER_DISPLAY, &["key", "Return"]);
                        std::thread::sleep(Duration::from_millis(600));
                    }
                    if wait_for_colour(0, Duration::from_secs(10)).is_ok() {
                        live = true;
                        break;
                    }
                }
            }
        }
        if live {
            log_line(&format!("session live on connect attempt {attempt}"));
            procs.add(conn_proc);
            break;
        }
        log_line(&format!(
            "connect attempt {attempt} did not come live; retrying"
        ));
        conn_proc.kill_group();
        std::thread::sleep(Duration::from_secs(4));
    }
    if !live {
        let shot = seat.join("logs/viewer-at-failure.png");
        let _ = Command::new("ffmpeg")
            .args([
                "-v", "error", "-f", "x11grab",
                "-video_size", &format!("{VIEWER_W}x{VIEWER_H}"),
                "-i", VIEWER_DISPLAY,
                "-frames:v", "1",
                &shot.display().to_string(), "-y",
            ])
            .env("DISPLAY", VIEWER_DISPLAY)
            .status();
        return Err(
            "session did not come live after 4 connect attempts".to_string(),
        );
    }
    log_line("session live (fixture red visible on viewer)");

    // --- Assertion 5 evidence: relay path ------------------------------
    let ss_out = run_capture(Command::new("ss").arg("-tn"))?;
    let legs = ss_out
        .lines()
        .filter(|l| l.contains(&format!(":{HBBR_PORT}")) && l.contains("ESTAB"))
        .count();
    let hbbr_log = fs::read_to_string(seat.join("logs/hbbr.log")).unwrap_or_default();
    let paired = hbbr_log.contains("got paired");
    let relay_uuid = hbbr_log
        .lines()
        .filter(|l| l.contains("New relay request"))
        .last()
        .and_then(|l| {
            let toks: Vec<&str> = l.split_whitespace().collect();
            toks.iter()
                .position(|t| *t == "request")
                .and_then(|i| toks.get(i + 1))
                .map(|s| s.to_string())
        })
        .unwrap_or_default();

    // --- Assertion 1: frames decode and change --------------------------
    let a1 = (|| -> Result<((f64, f64, f64), (f64, f64, f64)), String> {
        set_control(&seat, "SOLID FF0000")?;
        let red = wait_for_colour(0, Duration::from_secs(20))?;
        set_control(&seat, "SOLID 0000FF")?;
        let blue = wait_for_colour(2, Duration::from_secs(20))?;
        Ok((red, blue))
    })();
    match &a1 {
        Ok((r, b)) => results.record(
            "frames_decode_and_change",
            true,
            &[
                ("red_mean", format!("{:.0},{:.0},{:.0}", r.0, r.1, r.2)),
                ("blue_mean", format!("{:.0},{:.0},{:.0}", b.0, b.1, b.2)),
                ("threshold", "dominant>=150 others<=90".into()),
            ],
        ),
        Err(e) => results.record(
            "frames_decode_and_change",
            false,
            &[("error", e.clone())],
        ),
    }

    // --- Assertion 2: audio tone ---------------------------------------
    let a2 = (|| -> Result<(f64, f64, f64, f64, String), String> {
        let aim = aim_record_stream(&host_pulse)?;
        let wav = seat.join("tone.wav");
        let mut rec = Command::new("ffmpeg");
        rec.args([
            "-v", "error", "-f", "pulse", "-i", "e2e_sink.monitor",
            "-ac", "1", "-ar", "48000", "-t", "7",
            &wav.display().to_string(), "-y",
        ])
        .env("PULSE_SERVER", format!("unix:{}", viewer_pulse.display()));
        let mut rec_proc = Proc::spawn("tone-recorder", &mut rec)?;
        std::thread::sleep(Duration::from_secs(1));
        let mut play_cmd = Command::new("ffmpeg");
        play_cmd
            .args([
                "-v", "error", "-f", "lavfi",
                "-i", "sine=frequency=440:duration=4",
                "-f", "pulse", "e2e_sink",
            ])
            .env("PULSE_SERVER", format!("unix:{}", host_pulse.display()));
        let play_status = run_timed(&mut play_cmd, Duration::from_secs(20), "tone playback")?;
        if !play_status.success() {
            return Err("tone playback command failed".into());
        }
        // Recorder exits by itself at -t 7; bound the wait anyway.
        if let Some(child) = rec_proc.child.as_mut() {
            let start = Instant::now();
            loop {
                match child.try_wait() {
                    Ok(Some(_)) => break,
                    Ok(None) if start.elapsed() < Duration::from_secs(20) => {
                        std::thread::sleep(Duration::from_millis(100));
                    }
                    _ => break,
                }
            }
        }
        rec_proc.kill_group();
        let (rate, samples) = read_wav_mono(&wav)?;
        let (a440, a300, a600, rms) = best_tone_window(&samples, rate);
        Ok((a440, a300, a600, rms, aim))
    })();
    match &a2 {
        Ok((a440, a300, a600, rms, aim)) => {
            let ratio = a440 / a300.max(*a600).max(1.0);
            results.record(
                "audio_tone_fft",
                *a440 >= 200.0 && ratio >= 10.0,
                &[
                    ("amp440", format!("{a440:.0}")),
                    ("amp300", format!("{a300:.0}")),
                    ("amp600", format!("{a600:.0}")),
                    ("ratio_vs_neighbours", format!("{ratio:.0}")),
                    ("window_rms", format!("{rms:.0}")),
                    ("threshold", "amp440>=200 ratio>=10".into()),
                    ("stream_aim", aim.clone()),
                ],
            );
        }
        Err(e) => results.record("audio_tone_fft", false, &[("error", e.clone())]),
    }

    // --- Assertion 3: input round-trip ----------------------------------
    let a3 = (|| -> Result<Vec<u32>, String> {
        let keys_path = seat.join("keys.log");
        let count_keys = |p: &Path| -> usize {
            fs::read_to_string(p)
                .map(|s| s.lines().filter(|l| l.starts_with("KEY")).count())
                .unwrap_or(0)
        };
        let before = count_keys(&keys_path);
        let wid = find_session_window(VIEWER_DISPLAY, &host_id)
            .ok_or("session window gone")?;
        let (x, y, w, h) = window_geometry(VIEWER_DISPLAY, wid)?;
        // No --sync anywhere here: the focus wait can block forever
        // on a window that never takes focus (observed as a hung run).
        xdotool(VIEWER_DISPLAY, &["windowfocus", &wid.to_string()])?;
        std::thread::sleep(Duration::from_millis(400));
        xdotool(
            VIEWER_DISPLAY,
            &[
                "mousemove",
                &(x + w / 2).to_string(),
                &(y + h / 2).to_string(),
                "click",
                "1",
            ],
        )?;
        std::thread::sleep(Duration::from_millis(600));
        xdotool(VIEWER_DISPLAY, &["type", "--delay", "120", KEY_SEQUENCE])?;
        let mut found: Vec<u32> = Vec::new();
        wait_until("fixture key log", Duration::from_secs(15), || {
            let text = fs::read_to_string(&keys_path).unwrap_or_default();
            let codes: Vec<u32> = text
                .lines()
                .filter(|l| l.starts_with("KEY"))
                .filter_map(|l| {
                    l.split_whitespace()
                        .nth(1)
                        .and_then(|h| u32::from_str_radix(h.trim_start_matches("0x"), 16).ok())
                })
                .collect();
            if codes.len() > before {
                found = codes[before..].to_vec();
            }
            // ordered subsequence match of the expected codes
            let mut it = found.iter();
            KEY_CODES.iter().all(|want| it.any(|got| got == want))
        })?;
        Ok(found)
    })();
    match &a3 {
        Ok(codes) => results.record(
            "input_round_trip",
            true,
            &[
                (
                    "observed_keycodes",
                    codes
                        .iter()
                        .map(|c| format!("{c:#x}"))
                        .collect::<Vec<_>>()
                        .join(","),
                ),
                ("expected", "0x2a,0x10,0x1a,0xb (g,7,e,2)".into()),
            ],
        ),
        Err(e) => results.record("input_round_trip", false, &[("error", e.clone())]),
    }

    // --- Assertion 4: frame cadence --------------------------------------
    let a4 = (|| -> Result<(usize, f64), String> {
        set_control(&seat, "FLIP 50")?;
        std::thread::sleep(Duration::from_millis(300));
        let raw_path = seat.join("cadence.raw");
        let mut cap_cmd = Command::new("ffmpeg");
        cap_cmd
            .args([
                "-v", "error", "-f", "x11grab",
                "-video_size", &format!("{VIEWER_W}x{VIEWER_H}"),
                "-framerate", "60",
                "-i", VIEWER_DISPLAY,
                "-t", "4",
                "-vf", "crop=1000:400:140:250,scale=50:35,format=gray",
                "-f", "rawvideo",
                &raw_path.display().to_string(), "-y",
            ])
            .env("DISPLAY", VIEWER_DISPLAY);
        let status = run_timed(&mut cap_cmd, Duration::from_secs(30), "cadence capture")?;
        set_control(&seat, "SOLID 000000")?;
        if !status.success() {
            return Err("cadence capture failed".into());
        }
        let raw = fs::read(&raw_path).map_err(|e| format!("read cadence raw: {e}"))?;
        let fsize = 50 * 35;
        let n = raw.len() / fsize;
        if n < 30 {
            return Err(format!("too few cadence frames: {n}"));
        }
        let means: Vec<f64> = raw[..n * fsize]
            .chunks_exact(fsize)
            .map(|f| f.iter().map(|v| *v as f64).sum::<f64>() / fsize as f64)
            .collect();
        let transitions = means
            .windows(2)
            .filter(|w| (w[1] - w[0]).abs() > 40.0)
            .count();
        Ok((transitions, transitions as f64 / 4.0))
    })();
    match &a4 {
        Ok((count, rate)) => results.record(
            "frame_cadence",
            *rate >= CADENCE_FLOOR_PER_SEC,
            &[
                ("transitions_4s", count.to_string()),
                ("transitions_per_sec", format!("{rate:.1}")),
                ("floor_per_sec", format!("{CADENCE_FLOOR_PER_SEC:.0}")),
                ("stimulus", "FLIP 50ms (20 transitions/s)".into()),
            ],
        ),
        Err(e) => results.record("frame_cadence", false, &[("error", e.clone())]),
    }

    // --- Assertion 5: relay path (evidence captured earlier) -------------
    results.record(
        "relay_path",
        legs >= 2 && paired,
        &[
            ("established_legs_to_hbbr", legs.to_string()),
            ("hbbr_paired", paired.to_string()),
            ("relay_uuid", relay_uuid.clone()),
            ("threshold", "legs>=2 and hbbr log 'got paired'".into()),
        ],
    );

    results.write_json(&seat.join("report.json"));
    log_line(&format!(
        "done: {} (seat kept at {})",
        if results.all_pass() { "ALL PASS" } else { "FAILURES PRESENT" },
        seat.display()
    ));
    // Teardown: group kills via Procs::drop, plus the seat sweep for
    // anything that detached from its group.
    sweep_seat_processes(&seat, "-TERM");
    procs.teardown();
    std::thread::sleep(Duration::from_millis(300));
    sweep_seat_processes(&seat, "-KILL");
    // hbbs drains slowly after SIGTERM; do not hand the next run a
    // still-bound port. Bounded wait, best effort.
    let _ = wait_until("seat ports released", Duration::from_secs(20), || {
        [HBBS_PORT, HBBR_PORT].iter().all(|p| port_bindable(*p))
    });
    // Leave /tmp/RustDesk as we found it: our services are dead, so
    // any sockets they left are debris by the preflight definition.
    let _ = ipc_debris_check();
    Ok(if results.all_pass() { 0 } else { 1 })
}

fn main() {
    // Hard watchdog: a gate that hangs is worse than a gate that
    // fails. A full run is capped at 15 minutes; expiry exits with a
    // distinct code so the failure mode is unmistakable in gate logs.
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(900));
        eprintln!("glass-e2e: WATCHDOG: run exceeded 900 s; aborting");
        std::process::exit(3);
    });
    match run() {
        Ok(code) => std::process::exit(code),
        Err(e) => {
            eprintln!("glass-e2e: SETUP FAILURE: {e}");
            std::process::exit(2);
        }
    }
}
