//! # timekeeper-cli
//!
//! Headless week-1 driver for the Timekeeper engine (ADR-003 / decisions
//! §4.4: "a legitimate week-1 prototyping shape"). JSON-lines in, JSON-lines
//! out — no GUI, no OS integration. This exists to dogfood the engine, drive
//! the acceptance tests from a real process boundary, and to give any future
//! UI (or script) a concrete transport contract to imitate.
//!
//! ## Usage
//!
//! ```text
//! timekeeper-cli --db timekeeper.db run
//! ```
//!
//! Then write intent envelopes to stdin, one JSON object per line:
//!
//! ```json
//! {"intent_id": "…uuid…", "name": "WAKE", "payload": {}}
//! {"intent_id": "…uuid…", "name": "CREATE_BLOCK",
//!  "payload": {"title": "Deep work", "planned_seconds": 1500}}
//! {"intent_id": "…uuid…", "name": "START_BLOCK", "payload": {"block_id": "…"}}
//! ```
//!
//! Control commands (not intents):
//! * `{"cmd": "snapshot"}` — print the full `STATE_SNAPSHOT`.
//! * `{"cmd": "history", "event_type": null, "limit": 200}` — event log.
//! * `{"cmd": "main_window_open"}` — §6.8 main-window-open hook.
//! * `{"cmd": "tick", "observed_idle": 42}` — one manual tick (testing).
//! * `{"cmd": "quit"}` — `QUIT` intent (case-2 heartbeat) then exit.
//!
//! Every line produces one response object; engine → surface events are
//! streamed on stdout as they happen (1 Hz background tick; observed OS idle
//! is unavailable headlessly unless `--idle-file` is provided).
//!
//! ## Idle input (optional, for scripting)
//!
//! `--idle-file PATH` — a file the CLI re-reads every tick that contains the
//! current observed OS idle seconds (an integer). Use it to drive the §8
//! idle machinery from scripts or other tools.

use serde_json::{json, Value};
use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use timekeeper_engine::{Clocks, Engine, HistoryQuery, IntentEnvelope, RealClocks, Store};

fn main() {
    let mut db: Option<PathBuf> = None;
    let mut idle_file: Option<PathBuf> = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--db" => db = args.next().map(PathBuf::from),
            "--idle-file" => idle_file = args.next().map(PathBuf::from),
            "--help" | "-h" => {
                print_help();
                std::process::exit(0);
            }
            other => {
                eprintln!("unknown argument: {other}");
                print_help();
                std::process::exit(2);
            }
        }
    }
    let db_path = db.unwrap_or_else(|| {
        let mut p = std::env::temp_dir();
        p.push("timekeeper-cli.db");
        p
    });
    // Keep everything inside the project tree per environment conventions;
    // a --db argument overrides for dogfooding elsewhere.
    let store = match Store::open(&db_path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("E_STORAGE: cannot open {}: {e}", db_path.display());
            std::process::exit(1);
        }
    };
    let clocks: Arc<dyn Clocks> = Arc::new(RealClocks);
    let engine = match Engine::open(store, clocks) {
        Ok(e) => e,
        Err(e) => {
            eprintln!("E_STORAGE: recovery failed: {e}");
            std::process::exit(1);
        }
    };
    let engine = Arc::new(Mutex::new(engine));

    // Background tick thread: 1 Hz engine tick + outbox drain.
    {
        let engine = Arc::clone(&engine);
        let idle_file = idle_file.clone();
        std::thread::spawn(move || loop {
            std::thread::sleep(Duration::from_secs(1));
            let observed = read_idle_file(idle_file.as_ref());
            let mut eng = engine.lock().unwrap();
            eng.tick(observed);
            for ev in eng.drain_outbox() {
                print_json(&json!({
                    "event": ev.name,
                    "ts": ev.ts,
                    "payload": ev.payload,
                }));
            }
        });
    }

    // Stdin loop: one JSON object per line.
    let stdin = std::io::stdin();
    let mut out = std::io::stdout();
    let mut lines = stdin.lock().lines();
    while let Some(Ok(line)) = lines.next() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let parsed: Result<Value, _> = serde_json::from_str(trimmed);
        let input = match parsed {
            Ok(v) => v,
            Err(e) => {
                print_json(&json!({"ok": false, "error": {
                    "code": "E_INVALID_PAYLOAD", "message": format!("{e}")
                }}));
                continue;
            }
        };
        if input.get("cmd").is_some() {
            let quit = handle_command(&engine, input);
            let _ = out.flush();
            if quit {
                break;
            }
            continue;
        }
        // Intent envelope dispatch.
        let mut eng = engine.lock().unwrap();
        let envelope: Result<IntentEnvelope, _> = serde_json::from_value(input);
        match envelope {
            Err(e) => {
                print_json(&json!({"ok": false, "error": {
                    "code": "E_INVALID_PAYLOAD", "message": format!("{e}")
                }}));
            }
            Ok(env) => match eng.dispatch(env) {
                Ok(ack) => print_json(&json!({"ok": true, "ack": ack})),
                Err(err) => {
                    print_json(&json!({"ok": false, "error": {
                        "code": err.code(),
                        "message": err.to_string(),
                        "success_equivalent": err.is_success_equivalent(),
                    }}));
                }
            },
        }
        let _ = out.flush();
    }
    let _ = out.flush();
}

fn handle_command(engine: &Arc<Mutex<Engine>>, input: Value) -> bool {
    let mut eng = engine.lock().unwrap();
    let cmd = input["cmd"].as_str().unwrap_or_default();
    match cmd {
        "snapshot" => {
            let snap = eng.snapshot();
            print_json(&json!({"ok": true, "snapshot": snap}));
        }
        "history" => {
            let q = HistoryQuery {
                event_type: input["event_type"].as_str().map(str::to_string),
                limit: input["limit"].as_i64().unwrap_or(200),
                offset: input["offset"].as_i64().unwrap_or(0),
            };
            match eng.history(&q) {
                Ok(page) => print_json(&json!({"ok": true, "history": page})),
                Err(e) => print_json(
                    &json!({"ok": false, "error": {"code": e.code(), "message": e.to_string()}}),
                ),
            }
        }
        "main_window_open" => {
            eng.note_main_window_open();
            print_json(&json!({"ok": true}));
        }
        "tick" => {
            let observed = input["observed_idle"].as_u64();
            eng.tick(observed);
            for ev in eng.drain_outbox() {
                print_json(&json!({"event": ev.name, "ts": ev.ts, "payload": ev.payload}));
            }
            print_json(&json!({"ok": true}));
        }
        "quit" => {
            let env = IntentEnvelope::new("QUIT", json!({}));
            match eng.dispatch(env) {
                Ok(_) => print_json(&json!({"ok": true, "quit": true})),
                Err(e) => print_json(
                    &json!({"ok": false, "error": {"code": e.code(), "message": e.to_string()}}),
                ),
            }
            return true;
        }
        other => {
            print_json(&json!({"ok": false, "error": {
                "code": "E_INVALID_PAYLOAD",
                "message": format!("unknown cmd: {other}")
            }}));
        }
    }
    false
}

fn read_idle_file(path: Option<&PathBuf>) -> Option<u64> {
    let path = path?;
    std::fs::read_to_string(path)
        .ok()?
        .trim()
        .parse::<u64>()
        .ok()
}

fn print_json(v: &Value) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{v}");
    let _ = out.flush();
}

fn print_help() {
    println!("timekeeper-cli — headless Timekeeper engine driver");
    println!();
    println!("USAGE:");
    println!("  timekeeper-cli [--db PATH] [--idle-file PATH] run");
    println!();
    println!("Reads JSON intent envelopes / control commands from stdin (one");
    println!("per line); writes acks, errors and engine events as JSON lines.");
    println!("See crates/timekeeper-cli/README.md for the full protocol.");
}
