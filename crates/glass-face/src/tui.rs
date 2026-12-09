//! The TUI face: a full ratatui console over the same operations.
//!
//! Three tabs — Status, Capabilities, Doctor — refreshed from
//! `ops::dispatch` (never re-implemented here). Keys: Tab / 1-3
//! switch, `r` refresh, `q` or Esc quits. `--dump-frame` renders one
//! frame through ratatui's TestBackend and prints it as text: the
//! headless proof shape the fleet uses for TUI faces.

use std::io;
use std::time::{Duration, Instant};

use crossterm::event::{self, Event, KeyCode, KeyEventKind};
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use crossterm::ExecutableCommand;
use ratatui::backend::{CrosstermBackend, TestBackend};
use ratatui::layout::{Constraint, Layout};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph, Tabs, Wrap};
use ratatui::{Frame, Terminal};
use serde_json::{json, Value};

use glass_face::ops;

const TAB_TITLES: [&str; 3] = ["Status", "Capabilities", "Doctor"];
const REFRESH_INTERVAL: Duration = Duration::from_secs(5);

/// Mutable console state: the selected tab and the last payloads.
struct App {
    tab: usize,
    status: Value,
    capabilities: Value,
    doctor: Value,
    last_refresh: Instant,
}

impl App {
    fn new() -> Self {
        let mut app = App {
            tab: 0,
            status: Value::Null,
            capabilities: Value::Null,
            doctor: Value::Null,
            last_refresh: Instant::now() - REFRESH_INTERVAL,
        };
        app.refresh();
        app
    }

    fn refresh(&mut self) {
        let args = json!({});
        self.status = ops::dispatch("glass_server_status", &args).unwrap_or(Value::Null);
        self.capabilities = ops::dispatch("glass_capabilities", &args).unwrap_or(Value::Null);
        self.doctor = ops::dispatch("glass_doctor", &args).unwrap_or(Value::Null);
        self.last_refresh = Instant::now();
    }
}

fn status_lines(value: &Value) -> Vec<Line<'static>> {
    let mut lines = vec![Line::from(vec![
        Span::styled(
            "Glass pair: ",
            Style::default().add_modifier(Modifier::BOLD),
        ),
        Span::raw(if value["serving"].as_bool().unwrap_or(false) {
            "SERVING"
        } else {
            "NOT SERVING (probed on 127.0.0.1)"
        }),
    ])];
    if let Some(ports) = value["ports"].as_array() {
        for port in ports {
            let open = port["open"].as_bool().unwrap_or(false);
            lines.push(Line::from(vec![
                Span::styled(
                    format!("  {:>5} ", port["port"]),
                    Style::default().fg(if open { Color::Green } else { Color::Red }),
                ),
                Span::raw(format!(
                    "{} — {}",
                    port["role"].as_str().unwrap_or(""),
                    if open { "open" } else { "closed" }
                )),
            ]));
        }
    }
    lines.push(Line::from(format!(
        "workdir {} — public key {}, peer db {}",
        value["workdir"]["dir"].as_str().unwrap_or(""),
        if value["workdir"]["public_key_present"]
            .as_bool()
            .unwrap_or(false)
        {
            "present"
        } else {
            "absent"
        },
        match value["workdir"]["peer_db_bytes"].as_u64() {
            Some(n) => format!("{n} bytes"),
            None => "absent".to_string(),
        },
    )));
    lines
}

fn capability_lines(value: &Value) -> Vec<Line<'static>> {
    let mut lines = vec![Line::from(format!(
        "Platform: {}",
        value["platform"].as_str().unwrap_or("unknown")
    ))];
    if let Some(backends) = value["backends"].as_array() {
        for backend in backends {
            let detected = backend["detected"].as_bool().unwrap_or(false);
            lines.push(Line::from(vec![
                Span::styled(
                    format!("  {:<10}", backend["backend"].as_str().unwrap_or("")),
                    Style::default().fg(if detected {
                        Color::Green
                    } else {
                        Color::DarkGray
                    }),
                ),
                Span::raw(format!(
                    "{} — {}",
                    if detected { "detected" } else { "absent  " },
                    backend["evidence"].as_str().unwrap_or("")
                )),
            ]));
        }
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "Per-platform preference matrix:",
        Style::default().add_modifier(Modifier::BOLD),
    )));
    if let Some(matrix) = value["matrix"].as_array() {
        for plan in matrix {
            let preferred: Vec<&str> = plan["preferred"]
                .as_array()
                .map(|a| a.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            lines.push(Line::from(format!(
                "  {:<16} {}",
                plan["platform"].as_str().unwrap_or(""),
                preferred.join(" > ")
            )));
        }
    }
    lines
}

fn doctor_lines(value: &Value) -> Vec<Line<'static>> {
    match value["lines"].as_array() {
        Some(rows) => rows
            .iter()
            .filter_map(|row| row.as_str().map(|s| Line::from(format!("  {s}"))))
            .collect(),
        None => vec![Line::from("doctor unavailable")],
    }
}

fn draw(frame: &mut Frame, app: &App) {
    let chunks = Layout::vertical([Constraint::Length(3), Constraint::Min(1)]).split(frame.area());
    let tabs = Tabs::new(TAB_TITLES)
        .select(app.tab)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title("glass-face — q / Esc quits, Tab switches, r refreshes"),
        )
        .highlight_style(
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        );
    frame.render_widget(tabs, chunks[0]);
    let lines = match app.tab {
        0 => status_lines(&app.status),
        1 => capability_lines(&app.capabilities),
        _ => doctor_lines(&app.doctor),
    };
    let body = Paragraph::new(lines)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(TAB_TITLES[app.tab]),
        )
        .wrap(Wrap { trim: false });
    frame.render_widget(body, chunks[1]);
}

/// Render one frame headlessly and return it as text (the proof
/// shape): 110x32 through the TestBackend.
pub fn dump_frame(tab: usize) -> String {
    let backend = TestBackend::new(110, 32);
    let mut terminal = Terminal::new(backend).expect("test backend builds");
    let mut app = App::new();
    app.tab = tab.min(2);
    terminal.draw(|f| draw(f, &app)).expect("frame draws");
    terminal.backend().to_string()
}

/// Run the interactive console until `q` / Esc.
pub fn run() -> i32 {
    let mut stdout = io::stdout();
    if enable_raw_mode().is_err() || stdout.execute(EnterAlternateScreen).is_err() {
        eprintln!("glass-face tui: terminal setup failed");
        return 1;
    }
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend).expect("terminal builds");
    let mut app = App::new();
    let mut exit_code = 0;
    loop {
        if terminal.draw(|f| draw(f, &app)).is_err() {
            exit_code = 1;
            break;
        }
        let timeout = REFRESH_INTERVAL.saturating_sub(app.last_refresh.elapsed());
        match event::poll(timeout) {
            Ok(true) => {
                if let Ok(Event::Key(key)) = event::read() {
                    if key.kind != KeyEventKind::Press {
                        continue;
                    }
                    match key.code {
                        KeyCode::Char('q') | KeyCode::Esc => break,
                        KeyCode::Tab => app.tab = (app.tab + 1) % TAB_TITLES.len(),
                        KeyCode::Char('1') => app.tab = 0,
                        KeyCode::Char('2') => app.tab = 1,
                        KeyCode::Char('3') => app.tab = 2,
                        KeyCode::Char('r') => app.refresh(),
                        _ => {}
                    }
                }
            }
            Ok(false) => app.refresh(),
            Err(_) => {
                exit_code = 1;
                break;
            }
        }
    }
    let _ = disable_raw_mode();
    let _ = terminal.backend_mut().execute(LeaveAlternateScreen);
    exit_code
}
