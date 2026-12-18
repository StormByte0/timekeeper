#![allow(dead_code)] // shared test harness: helpers used by some suites only

//! Shared test harness — every spec test (T1–T56) and the §14.2 matrix runs
//! through this driver on simulated clocks + in-memory (or file) SQLite.

use serde_json::{json, Value};
use std::sync::Arc;
use timekeeper_engine::clocks::SimClocks;
use timekeeper_engine::error::EngineError;
use timekeeper_engine::store::Store;
use timekeeper_engine::{Engine, IntentEnvelope, StateSnapshot, SurfaceEvent};

/// In-memory-backed harness with simulated clocks.
pub struct Harness {
    pub engine: Engine,
    pub clocks: Arc<SimClocks>,
    /// Uptime seconds of the last synthetic user input (drives
    /// `observed_idle` in the tick helpers).
    pub last_input: u64,
    pub file: Option<std::path::PathBuf>,
}

impl Harness {
    pub fn new() -> Harness {
        let clocks = Arc::new(SimClocks::new(timekeeper_engine::clocks::test_epoch()));
        let store = Store::open_in_memory().expect("in-memory store");
        let engine = Engine::open(store, clocks.clone()).expect("engine open");
        Harness {
            engine,
            clocks,
            last_input: 0,
            file: None,
        }
    }

    /// v2: harness starting at an arbitrary wall instant (local-anchor tests
    /// pick known weekdays/morning times; R7). Optional fixed UTC offset in
    /// seconds east (0 = UTC).
    pub fn new_at(start: chrono::DateTime<chrono::Utc>, tzo_offset: i32) -> Harness {
        let clocks = Arc::new(SimClocks::new(start));
        clocks.set_tzo_offset(tzo_offset);
        let store = Store::open_in_memory().expect("in-memory store");
        let engine = Engine::open(store, clocks.clone()).expect("engine open");
        Harness {
            engine,
            clocks,
            last_input: 0,
            file: None,
        }
    }

    /// File-backed harness (crash/restart tests). DB lives under
    /// `target/test-dbs/` so it stays inside the project tree.
    pub fn new_file(tag: &str) -> Harness {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../target/test-dbs");
        std::fs::create_dir_all(dir).expect("mkdir test-dbs");
        let path = std::path::Path::new(dir).join(format!("{tag}.db"));
        let _ = std::fs::remove_file(&path);
        let clocks = Arc::new(SimClocks::new(timekeeper_engine::clocks::test_epoch()));
        let store = Store::open(&path).expect("file store");
        let engine = Engine::open(store, clocks.clone()).expect("engine open");
        Harness {
            engine,
            clocks,
            last_input: 0,
            file: Some(path),
        }
    }

    /// Drop the engine (closing the store) and reopen on the same file with
    /// the same clocks — the crash/restart seam.
    pub fn reopen(&mut self) {
        let clocks = self.clocks.clone();
        let store = Store::open(self.file.as_ref().unwrap()).expect("reopen store");
        self.engine = Engine::open(store, clocks).expect("reopen engine");
    }

    // -- intent helpers -----------------------------------------------------

    pub fn dispatch(&mut self, name: &str, payload: Value) -> Result<Value, EngineError> {
        self.engine.dispatch(IntentEnvelope::new(name, payload))
    }

    pub fn dispatch_with_id(
        &mut self,
        id: &str,
        name: &str,
        payload: Value,
    ) -> Result<Value, EngineError> {
        self.engine
            .dispatch(IntentEnvelope::with_id(id, name, payload))
    }

    /// Dispatch expecting success; panics with the error otherwise.
    pub fn ok(&mut self, name: &str, payload: Value) -> Value {
        match self.dispatch(name, payload) {
            Ok(v) => v,
            Err(e) => panic!("{name} failed: {e}"),
        }
    }

    /// Dispatch expecting failure; returns the error.
    pub fn err(&mut self, name: &str, payload: Value) -> EngineError {
        match self.dispatch(name, payload) {
            Ok(v) => panic!("{name} unexpectedly succeeded: {v}"),
            Err(e) => e,
        }
    }

    /// Dispatch and swallow outcomes (driver noise / matrix probes).
    pub fn attempt(&mut self, name: &str, payload: Value) {
        let _ = self.dispatch(name, payload);
    }

    // -- flow helpers -------------------------------------------------------

    pub fn wake(&mut self) {
        self.ok("WAKE", json!({}));
    }

    pub fn sleep(&mut self) {
        self.ok("SLEEP", json!({}));
    }

    /// Create + start a block with explicit timings.
    pub fn start_block(
        &mut self,
        title: &str,
        planned: i64,
        interval: i64,
        prewarn: i64,
    ) -> String {
        let ack = self.ok(
            "CREATE_BLOCK",
            json!({"title": title, "planned_seconds": planned,
                   "ping_interval_seconds": interval, "prewarn_seconds": prewarn}),
        );
        let id = ack["block_id"].as_str().unwrap().to_string();
        self.ok("START_BLOCK", json!({"block_id": id}));
        self.last_input = self.clocks.uptime();
        id
    }

    /// Create + start a block with default timings (interval 1500, prewarn 120).
    pub fn seed_block(&mut self, title: &str, planned: i64) -> String {
        self.start_block(title, planned, 1500, 120)
    }

    /// Create a PENDING block without starting it.
    pub fn create_block(&mut self, title: &str, planned: i64) -> String {
        let ack = self.ok(
            "CREATE_BLOCK",
            json!({"title": title, "planned_seconds": planned}),
        );
        ack["block_id"].as_str().unwrap().to_string()
    }

    // -- time helpers -------------------------------------------------------

    /// Advance `secs` while the user is present (input keeps flowing):
    /// ticks in 10 s chunks with observed idle 0.
    pub fn advance_present(&mut self, secs: u64) {
        let mut remaining = secs;
        while remaining > 0 {
            let step = remaining.min(10);
            self.clocks.advance(step as i64);
            self.last_input = self.clocks.uptime();
            self.tick_observed(0);
            remaining -= step;
        }
    }

    /// Advance `secs` while the user is absent (no input): observed idle
    /// grows continuously. Ticks in 10 s chunks.
    pub fn advance_absent(&mut self, secs: u64) {
        let mut remaining = secs;
        while remaining > 0 {
            let step = remaining.min(10);
            self.clocks.advance(step as i64);
            let obs = self.clocks.uptime().saturating_sub(self.last_input);
            self.tick_observed(obs);
            remaining -= step;
        }
    }

    /// One explicit tick with the given observed idle seconds.
    pub fn tick_observed(&mut self, observed_idle: u64) {
        self.engine.tick(Some(observed_idle));
    }

    /// One tick with no idle information (Wayland degraded mode).
    pub fn tick_none(&mut self) {
        self.engine.tick(None);
    }

    /// Single 1-second ticks with the user present (fine-grained timing).
    pub fn step_present(&mut self, secs: u64) {
        for _ in 0..secs {
            self.clocks.advance(1);
            self.last_input = self.clocks.uptime();
            self.tick_observed(0);
        }
    }

    // -- inspection helpers --------------------------------------------------

    pub fn events(&mut self) -> Vec<SurfaceEvent> {
        self.engine.drain_outbox()
    }

    /// All event names since the last drain, in order.
    pub fn event_names(&mut self) -> Vec<String> {
        self.events().into_iter().map(|e| e.name).collect()
    }

    /// True if the given event type has EVER been logged.
    pub fn has_logged(&mut self, event_type: &str) -> bool {
        let page = self
            .engine
            .history(&timekeeper_engine::HistoryQuery {
                event_type: Some(event_type.to_string()),
                limit: 1,
                offset: 0,
            })
            .expect("history");
        !page.rows.is_empty()
    }

    pub fn logged_count(&mut self, event_type: &str) -> i64 {
        self.engine
            .history(&timekeeper_engine::HistoryQuery {
                event_type: Some(event_type.to_string()),
                limit: 1_000_000,
                offset: 0,
            })
            .unwrap()
            .total
    }

    pub fn snapshot(&mut self) -> StateSnapshot {
        self.engine.snapshot()
    }

    pub fn block_view(&mut self) -> timekeeper_engine::api::BlockView {
        self.snapshot().block.expect("expected a slot block")
    }

    pub fn elapsed_live(&mut self) -> i64 {
        self.engine.elapsed_live()
    }

    /// Update one setting (validated path).
    pub fn set(&mut self, key: &str, value: Value) {
        self.ok("SET_SETTING", json!({"key": key, "value": value}));
    }
}

/// Assert an error is the expected code.
pub fn assert_code(err: &EngineError, code: &str) {
    assert_eq!(
        err.code(),
        code,
        "expected {code}, got {} ({err})",
        err.code()
    );
}
