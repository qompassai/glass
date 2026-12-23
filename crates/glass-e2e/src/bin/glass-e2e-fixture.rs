// Copyright 2026 The Glass Authors
// SPDX-License-Identifier: AGPL-3.0-only OR Apache-2.0
//
// glass-e2e-fixture: the host-screen fixture for the Glass black-box E2E
// harness. A small X11 application that paints a fullscreen window whose
// content is commanded through a control file, and appends every key press
// it receives to a key log. The orchestrator (glass-e2e) drives the screen
// content through the control file and reads the key log to prove that
// input injected at the viewer arrived at the host.
//
// Control file grammar (rewritten atomically by the orchestrator):
//   SOLID <rrggbb>        paint one solid colour
//   FLIP  <period_ms>     alternate black/white every period_ms
// The fixture polls the control file every 20 ms and repaints on change
// (FLIP repaints on its own schedule). Key presses are appended to the key
// log as: KEY <keysym-hex> <unix-ms>
//
// Bounded work: the process runs until killed by the orchestrator; every
// loop iteration is a bounded poll, never a blocking wait without timeout.

use std::env;
use std::fs::OpenOptions;
use std::io::Write;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use x11rb::connection::Connection;
use x11rb::protocol::xproto::{
    AtomEnum, ChangeWindowAttributesAux, ConnectionExt as _, CreateGCAux, CreateWindowAux,
    EventMask, Gcontext, PropMode, Window, WindowClass,
};
use x11rb::wrapper::ConnectionExt as _;
use x11rb::COPY_DEPTH_FROM_PARENT;

const POLL: Duration = Duration::from_millis(20);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Paint {
    Solid(u32),
    Flip(u32), // period in ms
}

fn parse_control(text: &str) -> Option<Paint> {
    let mut it = text.split_whitespace();
    match it.next()? {
        "SOLID" => {
            let hex = it.next()?;
            u32::from_str_radix(hex, 16).ok().map(Paint::Solid)
        }
        "FLIP" => it.next()?.parse::<u32>().ok().map(Paint::Flip),
        _ => None,
    }
}

fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

fn main() {
    let args: Vec<String> = env::args().collect();
    let mut control_path: Option<String> = None;
    let mut keys_path: Option<String> = None;
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--control" => {
                i += 1;
                control_path = args.get(i).cloned();
            }
            "--keys" => {
                i += 1;
                keys_path = args.get(i).cloned();
            }
            other => {
                eprintln!("glass-e2e-fixture: unknown argument {other}");
                std::process::exit(2);
            }
        }
        i += 1;
    }
    let control_path = control_path.expect("--control is required");
    let keys_path = keys_path.expect("--keys is required");

    let (conn, screen_num) = x11rb::connect(None).expect("fixture: cannot connect to X server");
    let screen = &conn.setup().roots[screen_num];
    let (width, height) = (screen.width_in_pixels, screen.height_in_pixels);
    let root = screen.root;

    let win: Window = conn.generate_id().expect("generate window id");
    let aux = CreateWindowAux::new()
        .background_pixel(0)
        .event_mask(EventMask::KEY_PRESS | EventMask::STRUCTURE_NOTIFY);
    conn.create_window(
        COPY_DEPTH_FROM_PARENT,
        win,
        root,
        0,
        0,
        width,
        height,
        0,
        WindowClass::INPUT_OUTPUT,
        0,
        &aux,
    )
    .expect("create window");
    // Override-redirect so no window manager (there is none in the seat, but
    // the fixture must not depend on one) can interpose on placement.
    let cwa = ChangeWindowAttributesAux::new().override_redirect(1);
    conn.change_window_attributes(win, &cwa)
        .expect("set override-redirect");
    conn.map_window(win).expect("map window");
    let _ = conn.set_input_focus(
        x11rb::protocol::xproto::InputFocus::PARENT,
        win,
        x11rb::CURRENT_TIME,
    );
    // Also select key presses on the root window: injected input follows
    // the X input focus, which other seat processes (the endpoint's
    // connection manager) may move; between the root selection, the
    // fullscreen window under the pointer, and the periodic focus
    // re-assertion in the main loop, delivery to this log is robust.
    let root_aux = ChangeWindowAttributesAux::new().event_mask(EventMask::KEY_PRESS);
    let _ = conn.change_window_attributes(root, &root_aux);
    // Advertise the fixture window id to the orchestrator through a property
    // on the root window: GLASS_E2E_FIXTURE (window id as u32).
    if let Ok(cookie) = conn.intern_atom(false, b"GLASS_E2E_FIXTURE") {
        if let Ok(reply) = cookie.reply() {
            let _ = conn.change_property32(
                PropMode::REPLACE,
                root,
                reply.atom,
                AtomEnum::WINDOW,
                &[win],
            );
        }
    }
    conn.flush().expect("flush");

    let gc: Gcontext = conn.generate_id().expect("generate gc id");
    conn.create_gc(gc, win, &CreateGCAux::new())
        .expect("create gc");

    let paint = |colour: u32| {
        let _ = conn.change_gc(gc, &x11rb::protocol::xproto::ChangeGCAux::new().foreground(colour));
        let _ = conn.poly_fill_rectangle(win, gc, &[x11rb::protocol::xproto::Rectangle {
            x: 0,
            y: 0,
            width,
            height,
        }]);
        let _ = conn.flush();
    };

    let mut current: Option<Paint> = None;
    let mut flip_black = true;
    let mut last_flip = Instant::now();
    let mut key_log = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&keys_path)
        .expect("open key log");
    println!("READY window={win}");
    let _ = std::io::stdout().flush();
    let mut tick: u64 = 0;

    loop {
        // Drain pending key events without blocking.
        while let Ok(Some(event)) = conn.poll_for_event() {
            if let x11rb::protocol::Event::KeyPress(ev) = event {
                let _ = writeln!(key_log, "KEY {:#x} {}", ev.detail, now_ms());
                let _ = key_log.flush();
            }
        }
        // Re-read the control file; repaint on change.
        if let Ok(text) = std::fs::read_to_string(&control_path) {
            if let Some(want) = parse_control(&text) {
                if Some(want) != current {
                    current = Some(want);
                    match want {
                        Paint::Solid(c) => paint(c),
                        Paint::Flip(_) => {
                            flip_black = true;
                            last_flip = Instant::now();
                            paint(0x000000);
                        }
                    }
                }
            }
        }
        if let Some(Paint::Flip(period)) = current {
            if last_flip.elapsed() >= Duration::from_millis(u64::from(period.max(10))) {
                flip_black = !flip_black;
                last_flip = Instant::now();
                paint(if flip_black { 0x000000 } else { 0xFFFFFF });
            }
        }
        // Re-assert input focus roughly twice a second: in the harness
        // seat this window is the designated input sink, and other seat
        // processes may move the focus after connection events.
        tick += 1;
        if tick % 25 == 0 {
            let _ = conn.set_input_focus(
                x11rb::protocol::xproto::InputFocus::PARENT,
                win,
                x11rb::CURRENT_TIME,
            );
            let _ = conn.flush();
        }
        std::thread::sleep(POLL);
    }
}
