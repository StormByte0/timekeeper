//! SQLite persistence — TK-DESIGN-001 §3, §11.
//!
//! * WAL journal mode; `synchronous=FULL` for event/state-transition
//!   commits, `NORMAL` for periodic heartbeats and idle-onset anchor writes
//!   (§11). Durability is switched by the engine around its write batches.
//! * Append-only `event` table — no update/delete code paths exist.
//! * Forward-only migrations keyed by `schema_version` in `meta`.
//! * Persisted `intent_dedup` (§11) so a crash between commit and IPC ack
//!   cannot double-apply a retried intent.
//!
//! The engine is the *sole writer* (ADR-004); this module is private to the
//! engine crate by design — surfaces never see a database handle.

use crate::error::{from_rusqlite, storage, EngineResult};
use crate::model::*;
use crate::settings::Settings;
use rusqlite::{params, Connection, OptionalExtension, Row};
use std::path::Path;

pub const SCHEMA_VERSION: i64 = 2;

/// Wrapper over the single SQLite connection owned by the engine thread.
pub struct Store {
    conn: Connection,
}

impl Store {
    /// Open (or create) the database at `path`, run migrations, apply
    /// baseline pragmas (WAL, busy timeout, foreign keys).
    pub fn open(path: impl AsRef<Path>) -> EngineResult<Store> {
        let conn = Connection::open(path).map_err(from_rusqlite)?;
        Self::init(conn)
    }

    /// In-memory database (tests, `timekeeper-cli --db :memory:`).
    pub fn open_in_memory() -> EngineResult<Store> {
        let conn = Connection::open_in_memory().map_err(from_rusqlite)?;
        Self::init(conn)
    }

    fn init(conn: Connection) -> EngineResult<Store> {
        conn.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA busy_timeout=5000;
             PRAGMA foreign_keys=ON;
             PRAGMA synchronous=NORMAL;",
        )
        .map_err(from_rusqlite)?;
        let store = Store { conn };
        store.migrate()?;
        Ok(store)
    }

    // -- Durability / transactions ------------------------------------------

    /// Switch WAL durability: `full` → `synchronous=FULL` (events and state
    /// transitions), else `NORMAL` (heartbeats, idle onset anchors) — §11.
    pub fn durability(&self, full: bool) {
        let sql = if full {
            "PRAGMA synchronous=FULL;"
        } else {
            "PRAGMA synchronous=NORMAL;"
        };
        // Best-effort: pragma switches on a live WAL database are cheap and
        // cannot fail in practice; ignore errors rather than aborting a tick.
        let _ = self.conn.execute_batch(sql);
    }

    pub fn begin(&self) -> EngineResult<()> {
        self.conn
            .execute_batch("BEGIN IMMEDIATE")
            .map_err(from_rusqlite)
    }

    pub fn commit(&self) -> EngineResult<()> {
        self.conn.execute_batch("COMMIT").map_err(from_rusqlite)
    }

    pub fn rollback(&self) {
        // ROLLBACK may fail if the transaction already closed; ignore.
        let _ = self.conn.execute_batch("ROLLBACK");
    }

    /// Best-effort `wal_checkpoint(TRUNCATE)` on day transitions (§11).
    /// Non-fatal on `SQLITE_BUSY`.
    pub fn wal_checkpoint(&self) {
        let _ = self.conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
    }

    // -- Migrations -----------------------------------------------------------

    fn migrate(&self) -> EngineResult<()> {
        self.conn
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS meta (
                   key   TEXT PRIMARY KEY,
                   value TEXT NOT NULL
                 );",
            )
            .map_err(from_rusqlite)?;
        let current: Option<String> = self
            .conn
            .query_row(
                "SELECT value FROM meta WHERE key='schema_version'",
                [],
                |r| r.get(0),
            )
            .optional()
            .map_err(from_rusqlite)?;
        let current: i64 = current.as_deref().and_then(|v| v.parse().ok()).unwrap_or(0);
        if current > SCHEMA_VERSION {
            return Err(storage(format!(
                "database schema v{current} is newer than this engine (v{SCHEMA_VERSION})"
            )));
        }
        for step in (current + 1)..=SCHEMA_VERSION {
            let sql = match step {
                1 => SCHEMA_V1,
                // v2 (TK-DESIGN-002 §5.1): forward-only migration — nullable
                // block.planned_seconds / obligation.remaining_seconds (via
                // table rebuild: SQLite cannot ALTER a CHECK constraint),
                // on_unfinished/preset_tag columns, the four new tables, and
                // the recurring_check → periodic_alert data migration (R1).
                2 => SCHEMA_V2,
                _ => unreachable!("forward-only migrations"),
            };
            self.conn.execute_batch(sql).map_err(from_rusqlite)?;
            self.conn
                .execute(
                    "INSERT INTO meta(key,value) VALUES('schema_version',?1)
                     ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                    params![step.to_string()],
                )
                .map_err(from_rusqlite)?;
        }
        Ok(())
    }

    // -- Settings --------------------------------------------------------------

    /// Load all settings, writing any missing key with its default (§3.5).
    pub fn load_settings(&self) -> EngineResult<Settings> {
        let mut s = Settings::default();
        let all: Vec<(String, String)> = {
            let mut stmt = self
                .conn
                .prepare("SELECT key, value FROM settings")
                .map_err(from_rusqlite)?;
            let rows = stmt
                .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
                .map_err(from_rusqlite)?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row.map_err(from_rusqlite)?);
            }
            out
        };
        // If the row set is empty entirely, seed every default so the
        // settings UI sees explicit values and `SETTINGS_CHANGED` diffs work.
        if all.is_empty() {
            for (k, v) in Settings::default().to_map() {
                self.save_setting_raw(&k, &v)?;
            }
            return Ok(Settings::default());
        }
        for (k, raw) in all {
            let v: serde_json::Value =
                serde_json::from_str(&raw).map_err(|e| storage(format!("settings {k}: {e}")))?;
            // `quiet_mode` etc. all flow through the validated setter.
            s = s.set_key(&k, v)?;
        }
        Ok(s)
    }

    /// Persist one settings key/value.
    pub fn save_setting(&self, key: &str, value: &serde_json::Value) -> EngineResult<()> {
        self.save_setting_raw(key, value)
    }

    fn save_setting_raw(&self, key: &str, value: &serde_json::Value) -> EngineResult<()> {
        self.conn
            .execute(
                "INSERT INTO settings(key,value) VALUES(?1,?2)
                 ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                params![key, value.to_string()],
            )
            .map_err(from_rusqlite)?;
        Ok(())
    }

    // -- Day -------------------------------------------------------------------

    /// The at-most-one OPEN day (§3.1 invariant).
    pub fn open_day(&self) -> EngineResult<Option<Day>> {
        self.conn
            .query_row(
                "SELECT id, started_at, ended_at, status, triage_completed_at,
                        triage_deferred_at, triage_deferred
                 FROM day WHERE status='OPEN' LIMIT 1",
                [],
                Self::row_day,
            )
            .optional()
            .map_err(from_rusqlite)
    }

    fn row_day(r: &Row<'_>) -> rusqlite::Result<Day> {
        Ok(Day {
            id: r.get(0)?,
            started_at: ts_decode(&r.get::<_, String>(1)?).ok_or(rusqlite::Error::InvalidQuery)?,
            ended_at: opt_ts(&r.get::<_, Option<String>>(2)?),
            status: DayStatus::parse(&r.get::<_, String>(3)?)
                .ok_or(rusqlite::Error::InvalidQuery)?,
            triage_completed_at: opt_ts(&r.get::<_, Option<String>>(4)?),
            triage_deferred_at: opt_ts(&r.get::<_, Option<String>>(5)?),
            triage_deferred: r.get::<_, i64>(6)? != 0,
        })
    }

    pub fn insert_day(&self, d: &Day) -> EngineResult<()> {
        self.conn
            .execute(
                "INSERT INTO day(id, started_at, ended_at, status, triage_completed_at,
                                 triage_deferred_at, triage_deferred)
                 VALUES(?1,?2,?3,?4,?5,?6,?7)",
                params![
                    d.id,
                    ts_encode(d.started_at),
                    opt_ts_enc(d.ended_at),
                    d.status.as_str(),
                    opt_ts_enc(d.triage_completed_at),
                    opt_ts_enc(d.triage_deferred_at),
                    d.triage_deferred as i64
                ],
            )
            .map_err(from_rusqlite)?;
        Ok(())
    }

    pub fn update_day(&self, d: &Day) -> EngineResult<()> {
        self.conn
            .execute(
                "UPDATE day SET ended_at=?2, status=?3, triage_completed_at=?4,
                                triage_deferred_at=?5, triage_deferred=?6
                 WHERE id=?1",
                params![
                    d.id,
                    opt_ts_enc(d.ended_at),
                    d.status.as_str(),
                    opt_ts_enc(d.triage_completed_at),
                    opt_ts_enc(d.triage_deferred_at),
                    d.triage_deferred as i64
                ],
            )
            .map_err(from_rusqlite)?;
        Ok(())
    }

    // -- Block -----------------------------------------------------------------

    /// The single non-terminal ("slot") block of a day, if any (§3.2).
    pub fn slot_block(&self, day_id: &str) -> EngineResult<Option<Block>> {
        self.conn
            .query_row(
                &format!("{} WHERE day_id=?1 AND state IN ('PENDING','ACTIVE','PAUSED','PENDING_REENTRY') LIMIT 1", BLOCK_COLS),
                params![day_id],
                Self::row_block,
            )
            .optional()
            .map_err(from_rusqlite)
    }

    /// Load a block by id (any state).
    pub fn block_by_id(&self, id: &str) -> EngineResult<Option<Block>> {
        self.conn
            .query_row(
                &format!("{BLOCK_COLS} WHERE id=?1"),
                params![id],
                Self::row_block,
            )
            .optional()
            .map_err(from_rusqlite)
    }

    fn row_block(r: &Row<'_>) -> rusqlite::Result<Block> {
        let state =
            BlockState::parse(&r.get::<_, String>(25)?).ok_or(rusqlite::Error::InvalidQuery)?;
        let on_unfinished = OnUnfinished::parse(&r.get::<_, String>(4)?)
            .ok_or(rusqlite::Error::InvalidQuery)?;
        Ok(Block {
            id: r.get(0)?,
            day_id: r.get(1)?,
            title: r.get(2)?,
            planned_seconds: r.get(3)?,
            on_unfinished,
            preset_tag: r.get(5)?,
            elapsed_seconds: r.get(6)?,
            ping_interval_seconds: r.get(7)?,
            prewarn_seconds: r.get(8)?,
            next_ping_at: opt_ts(&r.get::<_, Option<String>>(9)?),
            next_ping_boottime: r.get(10)?,
            remaining_ping_seconds: r.get(11)?,
            ping_outstanding: r.get::<_, i64>(12)? != 0,
            ping_emitted_at: opt_ts(&r.get::<_, Option<String>>(13)?),
            prewarn_emitted_for_ping_boottime: r.get(14)?,
            ping_attempts: r.get(15)?,
            auto_paused: r.get::<_, i64>(16)? != 0,
            pending_idle_span_seconds: r.get(17)?,
            idle_since: opt_ts(&r.get::<_, Option<String>>(18)?),
            idle_since_boottime: r.get(19)?,
            overtime_started: r.get::<_, i64>(20)? != 0,
            last_heartbeat_ts: opt_ts(&r.get::<_, Option<String>>(21)?),
            last_heartbeat_boottime: r.get(22)?,
            last_heartbeat_boot_id: r.get(23)?,
            elapsed_at_heartbeat: r.get(24)?,
            state,
            created_at: ts_decode(&r.get::<_, String>(26)?).ok_or(rusqlite::Error::InvalidQuery)?,
            started_at: opt_ts(&r.get::<_, Option<String>>(27)?),
            ended_at: opt_ts(&r.get::<_, Option<String>>(28)?),
            postpone_count: r.get(29)?,
            source_obligation_id: r.get(30)?,
        })
    }

    pub fn insert_block(&self, b: &Block) -> EngineResult<()> {
        self.conn
            .execute(
                "INSERT INTO block(id, day_id, title, planned_seconds, on_unfinished,
                        preset_tag, elapsed_seconds, ping_interval_seconds, prewarn_seconds,
                        next_ping_at, next_ping_boottime, remaining_ping_seconds,
                        ping_outstanding, ping_emitted_at,
                        prewarn_emitted_for_ping_boottime, ping_attempts,
                        auto_paused, pending_idle_span_seconds, idle_since, idle_since_boottime,
                        overtime_started, last_heartbeat_ts, last_heartbeat_boottime,
                        last_heartbeat_boot_id, elapsed_at_heartbeat, state, created_at,
                        started_at, ended_at, postpone_count, source_obligation_id)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,
                        ?20,?21,?22,?23,?24,?25,?26,?27,?28,?29,?30,?31)",
                params![
                    b.id,
                    b.day_id,
                    b.title,
                    b.planned_seconds,
                    b.on_unfinished.as_str(),
                    b.preset_tag,
                    b.elapsed_seconds,
                    b.ping_interval_seconds,
                    b.prewarn_seconds,
                    opt_ts_enc(b.next_ping_at),
                    b.next_ping_boottime,
                    b.remaining_ping_seconds,
                    b.ping_outstanding as i64,
                    opt_ts_enc(b.ping_emitted_at),
                    b.prewarn_emitted_for_ping_boottime,
                    b.ping_attempts,
                    b.auto_paused as i64,
                    b.pending_idle_span_seconds,
                    opt_ts_enc(b.idle_since),
                    b.idle_since_boottime,
                    b.overtime_started as i64,
                    opt_ts_enc(b.last_heartbeat_ts),
                    b.last_heartbeat_boottime,
                    b.last_heartbeat_boot_id,
                    b.elapsed_at_heartbeat,
                    b.state.as_str(),
                    ts_encode(b.created_at),
                    opt_ts_enc(b.started_at),
                    opt_ts_enc(b.ended_at),
                    b.postpone_count,
                    b.source_obligation_id
                ],
            )
            .map_err(from_rusqlite)?;
        Ok(())
    }

    pub fn update_block(&self, b: &Block) -> EngineResult<()> {
        self.conn
            .execute(
                "UPDATE block SET title=?2, planned_seconds=?3, on_unfinished=?4,
                        preset_tag=?5, elapsed_seconds=?6,
                        ping_interval_seconds=?7, prewarn_seconds=?8, next_ping_at=?9,
                        next_ping_boottime=?10, remaining_ping_seconds=?11,
                        ping_outstanding=?12,
                        ping_emitted_at=?13, prewarn_emitted_for_ping_boottime=?14,
                        ping_attempts=?15, auto_paused=?16, pending_idle_span_seconds=?17,
                        idle_since=?18, idle_since_boottime=?19, overtime_started=?20,
                        last_heartbeat_ts=?21, last_heartbeat_boottime=?22,
                        last_heartbeat_boot_id=?23, elapsed_at_heartbeat=?24, state=?25,
                        started_at=?26, ended_at=?27, postpone_count=?28,
                        source_obligation_id=?29
                 WHERE id=?1",
                params![
                    b.id,
                    b.title,
                    b.planned_seconds,
                    b.on_unfinished.as_str(),
                    b.preset_tag,
                    b.elapsed_seconds,
                    b.ping_interval_seconds,
                    b.prewarn_seconds,
                    opt_ts_enc(b.next_ping_at),
                    b.next_ping_boottime,
                    b.remaining_ping_seconds,
                    b.ping_outstanding as i64,
                    opt_ts_enc(b.ping_emitted_at),
                    b.prewarn_emitted_for_ping_boottime,
                    b.ping_attempts,
                    b.auto_paused as i64,
                    b.pending_idle_span_seconds,
                    opt_ts_enc(b.idle_since),
                    b.idle_since_boottime,
                    b.overtime_started as i64,
                    opt_ts_enc(b.last_heartbeat_ts),
                    b.last_heartbeat_boottime,
                    b.last_heartbeat_boot_id,
                    b.elapsed_at_heartbeat,
                    b.state.as_str(),
                    opt_ts_enc(b.started_at),
                    opt_ts_enc(b.ended_at),
                    b.postpone_count,
                    b.source_obligation_id
                ],
            )
            .map_err(from_rusqlite)?;
        Ok(())
    }

    /// Count blocks of a day in a given state (§7.3 stats).
    pub fn count_day_blocks(&self, day_id: &str, state: BlockState) -> EngineResult<i64> {
        self.conn
            .query_row(
                "SELECT COUNT(*) FROM block WHERE day_id=?1 AND state=?2",
                params![day_id, state.as_str()],
                |r| r.get(0),
            )
            .map_err(from_rusqlite)
    }

    // -- Obligation --------------------------------------------------------------

    pub fn obligation_by_id(&self, id: &str) -> EngineResult<Option<Obligation>> {
        self.conn
            .query_row(
                &format!("{OBLIGATION_COLS} WHERE id=?1"),
                params![id],
                Self::row_obligation,
            )
            .optional()
            .map_err(from_rusqlite)
    }

    fn row_obligation(r: &Row<'_>) -> rusqlite::Result<Obligation> {
        let state =
            ObligationState::parse(&r.get::<_, String>(5)?).ok_or(rusqlite::Error::InvalidQuery)?;
        Ok(Obligation {
            id: r.get(0)?,
            title: r.get(1)?,
            remaining_seconds: r.get(2)?,
            preset_tag: r.get(3)?,
            postpone_count: r.get(4)?,
            state,
            triaged_day_id: r.get(6)?,
            created_at: ts_decode(&r.get::<_, String>(7)?).ok_or(rusqlite::Error::InvalidQuery)?,
            resolved_at: opt_ts(&r.get::<_, Option<String>>(8)?),
        })
    }

    pub fn insert_obligation(&self, o: &Obligation) -> EngineResult<()> {
        self.conn
            .execute(
                "INSERT INTO obligation(id, title, remaining_seconds, preset_tag,
                                       postpone_count, state, triaged_day_id,
                                       created_at, resolved_at)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",
                params![
                    o.id,
                    o.title,
                    o.remaining_seconds,
                    o.preset_tag,
                    o.postpone_count,
                    o.state.as_str(),
                    o.triaged_day_id,
                    ts_encode(o.created_at),
                    opt_ts_enc(o.resolved_at)
                ],
            )
            .map_err(from_rusqlite)?;
        Ok(())
    }

    pub fn update_obligation(&self, o: &Obligation) -> EngineResult<()> {
        self.conn
            .execute(
                "UPDATE obligation SET title=?2, remaining_seconds=?3, preset_tag=?4,
                                       postpone_count=?5, state=?6, triaged_day_id=?7,
                                       resolved_at=?8
                 WHERE id=?1",
                params![
                    o.id,
                    o.title,
                    o.remaining_seconds,
                    o.preset_tag,
                    o.postpone_count,
                    o.state.as_str(),
                    o.triaged_day_id,
                    opt_ts_enc(o.resolved_at)
                ],
            )
            .map_err(from_rusqlite)?;
        Ok(())
    }

    /// All obligations in the given states, oldest first.
    pub fn obligations_in_states(
        &self,
        states: &[ObligationState],
    ) -> EngineResult<Vec<Obligation>> {
        let list: Vec<&str> = states.iter().map(|s| s.as_str()).collect();
        let sql = format!(
            "{OBLIGATION_COLS} WHERE state IN ({}) ORDER BY created_at ASC, id ASC",
            placeholders(states.len())
        );
        let mut stmt = self.conn.prepare(&sql).map_err(from_rusqlite)?;
        let rows = stmt
            .query_map(rusqlite::params_from_iter(list), Self::row_obligation)
            .map_err(from_rusqlite)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(from_rusqlite)?);
        }
        Ok(out)
    }

    pub fn count_obligations(&self, state: ObligationState) -> EngineResult<i64> {
        self.conn
            .query_row(
                "SELECT COUNT(*) FROM obligation WHERE state=?1",
                params![state.as_str()],
                |r| r.get(0),
            )
            .map_err(from_rusqlite)
    }

    /// §3.3 "natural drain" support: sum of remaining seconds of FLOATING.
    pub fn floating_remaining_total(&self) -> EngineResult<i64> {
        self.conn
            .query_row(
                "SELECT COALESCE(SUM(remaining_seconds),0) FROM obligation WHERE state='FLOATING'",
                [],
                |r| r.get(0),
            )
            .map_err(from_rusqlite)
    }

    // -- Event log (append-only) ---------------------------------------------------

    pub fn append_event(
        &self,
        ts: &chrono::DateTime<chrono::Utc>,
        event_type: &str,
        entity_id: Option<&str>,
        payload: &serde_json::Value,
    ) -> EngineResult<i64> {
        self.conn
            .execute(
                "INSERT INTO event(ts, type, entity_id, payload) VALUES(?1,?2,?3,?4)",
                params![ts_encode(*ts), event_type, entity_id, payload.to_string()],
            )
            .map_err(from_rusqlite)?;
        Ok(self.conn.last_insert_rowid())
    }

    /// Chronological (newest-first) event query with optional type filter.
    pub fn events(&self, q: &crate::api::HistoryQuery) -> EngineResult<crate::api::HistoryPage> {
        let total: i64 = if let Some(t) = &q.event_type {
            self.conn
                .query_row(
                    "SELECT COUNT(*) FROM event WHERE type=?1",
                    params![t],
                    |r| r.get(0),
                )
                .map_err(from_rusqlite)?
        } else {
            self.conn
                .query_row("SELECT COUNT(*) FROM event", [], |r| r.get(0))
                .map_err(from_rusqlite)?
        };
        let mut rows_out = Vec::new();
        {
            let base = "SELECT id, ts, type, entity_id, payload FROM event";
            let order = " ORDER BY id DESC LIMIT ? OFFSET ?";
            let (sql, binds): (String, Vec<Box<dyn rusqlite::types::ToSql>>) =
                if let Some(t) = &q.event_type {
                    (
                        format!("{base} WHERE type=?1{order}"),
                        vec![Box::new(t.clone()), Box::new(q.limit), Box::new(q.offset)],
                    )
                } else {
                    (
                        format!("{base}{order}"),
                        vec![Box::new(q.limit), Box::new(q.offset)],
                    )
                };
            let mut stmt = self.conn.prepare(&sql).map_err(from_rusqlite)?;
            let params_ref: Vec<&dyn rusqlite::types::ToSql> =
                binds.iter().map(|b| b.as_ref()).collect();
            let mut rows = stmt.query(params_ref.as_slice()).map_err(from_rusqlite)?;
            while let Some(r) = rows.next().map_err(from_rusqlite)? {
                let payload_str: String = r.get(4)?;
                let payload: serde_json::Value = serde_json::from_str(&payload_str)
                    .unwrap_or_else(|_| serde_json::json!({"_corrupt": payload_str}));
                rows_out.push(EventRow {
                    id: r.get(0)?,
                    ts: ts_decode(&r.get::<_, String>(1)?).ok_or(rusqlite::Error::InvalidQuery)?,
                    event_type: r.get(2)?,
                    entity_id: r.get(3)?,
                    payload,
                });
            }
        }
        Ok(crate::api::HistoryPage {
            rows: rows_out,
            total,
        })
    }

    // -- Meta (v2: `legacy_alert_id` per R1, schema bookkeeping) -------------

    pub fn meta_get(&self, key: &str) -> EngineResult<Option<String>> {
        self.conn
            .query_row(
                "SELECT value FROM meta WHERE key=?1",
                params![key],
                |r| r.get(0),
            )
            .optional()
            .map_err(from_rusqlite)
    }

    pub fn meta_set(&self, key: &str, value: &str) -> EngineResult<()> {
        self.conn
            .execute(
                "INSERT INTO meta(key,value) VALUES(?1,?2)
                 ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                params![key, value],
            )
            .map_err(from_rusqlite)?;
        Ok(())
    }

    // -- Routine templates (v2 §1.2) --------------------------------------------

    pub fn insert_routine_template(&self, t: &RoutineTemplate) -> EngineResult<()> {
        self.conn
            .execute(
                "INSERT INTO routine_template(id, title, kind, days_mask, interval_days,
                        cadence_mode, next_due_date, anchor_basis, start_time_local,
                        end_time_local, wake_offset_seconds, duration_mode, planned_seconds,
                        ping_interval_seconds, prewarn_seconds, window_remind_minutes,
                        on_unfinished, preset_tag, enabled, created_at)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20)",
                params![
                    t.id,
                    t.title,
                    t.kind.as_str(),
                    t.days_mask,
                    t.interval_days,
                    t.cadence_mode.as_str(),
                    t.next_due_date,
                    t.anchor_basis.as_str(),
                    t.start_time_local,
                    t.end_time_local,
                    t.wake_offset_seconds,
                    t.duration_mode.as_str(),
                    t.planned_seconds,
                    t.ping_interval_seconds,
                    t.prewarn_seconds,
                    t.window_remind_minutes,
                    t.on_unfinished.as_str(),
                    t.preset_tag,
                    t.enabled as i64,
                    ts_encode(t.created_at)
                ],
            )
            .map_err(from_rusqlite)?;
        Ok(())
    }

    pub fn update_routine_template(&self, t: &RoutineTemplate) -> EngineResult<()> {
        self.conn
            .execute(
                "UPDATE routine_template SET title=?2, kind=?3, days_mask=?4,
                        interval_days=?5, cadence_mode=?6, next_due_date=?7,
                        anchor_basis=?8, start_time_local=?9, end_time_local=?10,
                        wake_offset_seconds=?11, duration_mode=?12, planned_seconds=?13,
                        ping_interval_seconds=?14, prewarn_seconds=?15,
                        window_remind_minutes=?16, on_unfinished=?17, preset_tag=?18,
                        enabled=?19
                 WHERE id=?1",
                params![
                    t.id,
                    t.title,
                    t.kind.as_str(),
                    t.days_mask,
                    t.interval_days,
                    t.cadence_mode.as_str(),
                    t.next_due_date,
                    t.anchor_basis.as_str(),
                    t.start_time_local,
                    t.end_time_local,
                    t.wake_offset_seconds,
                    t.duration_mode.as_str(),
                    t.planned_seconds,
                    t.ping_interval_seconds,
                    t.prewarn_seconds,
                    t.window_remind_minutes,
                    t.on_unfinished.as_str(),
                    t.preset_tag,
                    t.enabled as i64
                ],
            )
            .map_err(from_rusqlite)?;
        Ok(())
    }

    pub fn routine_template_by_id(&self, id: &str) -> EngineResult<Option<RoutineTemplate>> {
        self.conn
            .query_row(
                &format!("{ROUTINE_TEMPLATE_COLS} WHERE id=?1"),
                params![id],
                Self::row_routine_template,
            )
            .optional()
            .map_err(from_rusqlite)
    }

    /// All templates, oldest first (snapshot `routine_templates`, §5.2).
    pub fn routine_templates(&self) -> EngineResult<Vec<RoutineTemplate>> {
        let mut stmt = self
            .conn
            .prepare(&format!(
                "{ROUTINE_TEMPLATE_COLS} ORDER BY created_at ASC, id ASC"
            ))
            .map_err(from_rusqlite)?;
        let rows = stmt
            .query_map([], Self::row_routine_template)
            .map_err(from_rusqlite)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(from_rusqlite)?);
        }
        Ok(out)
    }

    fn row_routine_template(r: &Row<'_>) -> rusqlite::Result<RoutineTemplate> {
        let kind =
            RoutineKind::parse(&r.get::<_, String>(2)?).ok_or(rusqlite::Error::InvalidQuery)?;
        let cadence =
            CadenceMode::parse(&r.get::<_, String>(5)?).ok_or(rusqlite::Error::InvalidQuery)?;
        let anchor =
            AnchorBasis::parse(&r.get::<_, String>(7)?).ok_or(rusqlite::Error::InvalidQuery)?;
        let duration =
            DurationMode::parse(&r.get::<_, String>(11)?).ok_or(rusqlite::Error::InvalidQuery)?;
        let on_unfinished =
            OnUnfinished::parse(&r.get::<_, String>(16)?).ok_or(rusqlite::Error::InvalidQuery)?;
        Ok(RoutineTemplate {
            id: r.get(0)?,
            title: r.get(1)?,
            kind,
            days_mask: r.get(3)?,
            interval_days: r.get(4)?,
            cadence_mode: cadence,
            next_due_date: r.get(6)?,
            anchor_basis: anchor,
            start_time_local: r.get(8)?,
            end_time_local: r.get(9)?,
            wake_offset_seconds: r.get(10)?,
            duration_mode: duration,
            planned_seconds: r.get(12)?,
            ping_interval_seconds: r.get(13)?,
            prewarn_seconds: r.get(14)?,
            window_remind_minutes: r.get(15)?,
            on_unfinished,
            preset_tag: r.get(17)?,
            enabled: r.get::<_, i64>(18)? != 0,
            created_at: ts_decode(&r.get::<_, String>(19)?).ok_or(rusqlite::Error::InvalidQuery)?,
        })
    }

    pub fn delete_routine_template(&self, id: &str) -> EngineResult<()> {
        self.conn
            .execute("DELETE FROM routine_template WHERE id=?1", params![id])
            .map_err(from_rusqlite)?;
        Ok(())
    }

    // -- Routine instances (v2 §1.2) ---------------------------------------------

    pub fn insert_routine_instance(&self, i: &RoutineInstance) -> EngineResult<()> {
        self.conn
            .execute(
                "INSERT INTO routine_instance(id, template_id, day_id, title, anchor_basis,
                        target_start_at, start_time_local, end_time_local, duration_mode,
                        planned_seconds, ping_interval_seconds, prewarn_seconds,
                        window_remind_minutes, on_unfinished, preset_tag, state, block_id,
                        window_notified_at, created_at)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19)",
                params![
                    i.id,
                    i.template_id,
                    i.day_id,
                    i.title,
                    i.anchor_basis.as_str(),
                    opt_ts_enc(i.target_start_at),
                    i.start_time_local,
                    i.end_time_local,
                    i.duration_mode.as_str(),
                    i.planned_seconds,
                    i.ping_interval_seconds,
                    i.prewarn_seconds,
                    i.window_remind_minutes,
                    i.on_unfinished.as_str(),
                    i.preset_tag,
                    i.state.as_str(),
                    i.block_id,
                    opt_ts_enc(i.window_notified_at),
                    ts_encode(i.created_at)
                ],
            )
            .map_err(from_rusqlite)?;
        Ok(())
    }

    pub fn update_routine_instance(&self, i: &RoutineInstance) -> EngineResult<()> {
        self.conn
            .execute(
                "UPDATE routine_instance SET template_id=?2, title=?3, anchor_basis=?4,
                        target_start_at=?5, start_time_local=?6, end_time_local=?7,
                        duration_mode=?8, planned_seconds=?9, ping_interval_seconds=?10,
                        prewarn_seconds=?11, window_remind_minutes=?12, on_unfinished=?13,
                        preset_tag=?14, state=?15, block_id=?16, window_notified_at=?17
                 WHERE id=?1",
                params![
                    i.id,
                    i.template_id,
                    i.title,
                    i.anchor_basis.as_str(),
                    opt_ts_enc(i.target_start_at),
                    i.start_time_local,
                    i.end_time_local,
                    i.duration_mode.as_str(),
                    i.planned_seconds,
                    i.ping_interval_seconds,
                    i.prewarn_seconds,
                    i.window_remind_minutes,
                    i.on_unfinished.as_str(),
                    i.preset_tag,
                    i.state.as_str(),
                    i.block_id,
                    opt_ts_enc(i.window_notified_at)
                ],
            )
            .map_err(from_rusqlite)?;
        Ok(())
    }

    pub fn routine_instance_by_id(&self, id: &str) -> EngineResult<Option<RoutineInstance>> {
        self.conn
            .query_row(
                &format!("{ROUTINE_INSTANCE_COLS} WHERE id=?1"),
                params![id],
                Self::row_routine_instance,
            )
            .optional()
            .map_err(from_rusqlite)
    }

    /// The instance linked to a slot block, if any (v2 §1.3 linked-block
    /// resolution).
    pub fn routine_instance_by_block(&self, block_id: &str) -> EngineResult<Option<RoutineInstance>> {
        self.conn
            .query_row(
                &format!("{ROUTINE_INSTANCE_COLS} WHERE block_id=?1 LIMIT 1"),
                params![block_id],
                Self::row_routine_instance,
            )
            .optional()
            .map_err(from_rusqlite)
    }

    /// Today's instances: windowed chronological first, then unwindowed,
    /// stable by creation (§4.2 / §5.2 `routines_today` ordering).
    pub fn routine_instances_for_day(&self, day_id: &str) -> EngineResult<Vec<RoutineInstance>> {
        let mut stmt = self
            .conn
            .prepare(&format!(
                "{ROUTINE_INSTANCE_COLS} WHERE day_id=?1
                 ORDER BY (target_start_at IS NULL) ASC, target_start_at ASC,
                          created_at ASC, id ASC"
            ))
            .map_err(from_rusqlite)?;
        let rows = stmt
            .query_map(params![day_id], Self::row_routine_instance)
            .map_err(from_rusqlite)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(from_rusqlite)?);
        }
        Ok(out)
    }

    fn row_routine_instance(r: &Row<'_>) -> rusqlite::Result<RoutineInstance> {
        let anchor =
            AnchorBasis::parse(&r.get::<_, String>(4)?).ok_or(rusqlite::Error::InvalidQuery)?;
        let duration =
            DurationMode::parse(&r.get::<_, String>(8)?).ok_or(rusqlite::Error::InvalidQuery)?;
        let on_unfinished =
            OnUnfinished::parse(&r.get::<_, String>(13)?).ok_or(rusqlite::Error::InvalidQuery)?;
        let state =
            InstanceState::parse(&r.get::<_, String>(15)?).ok_or(rusqlite::Error::InvalidQuery)?;
        Ok(RoutineInstance {
            id: r.get(0)?,
            template_id: r.get(1)?,
            day_id: r.get(2)?,
            title: r.get(3)?,
            anchor_basis: anchor,
            target_start_at: opt_ts(&r.get::<_, Option<String>>(5)?),
            start_time_local: r.get(6)?,
            end_time_local: r.get(7)?,
            duration_mode: duration,
            planned_seconds: r.get(9)?,
            ping_interval_seconds: r.get(10)?,
            prewarn_seconds: r.get(11)?,
            window_remind_minutes: r.get(12)?,
            on_unfinished,
            preset_tag: r.get(14)?,
            state,
            block_id: r.get(16)?,
            window_notified_at: opt_ts(&r.get::<_, Option<String>>(17)?),
            created_at: ts_decode(&r.get::<_, String>(18)?).ok_or(rusqlite::Error::InvalidQuery)?,
        })
    }

    /// R3: cascade-delete a template's UPCOMING instances on OPEN days (their
    /// checklist items go too). Returns the deleted count.
    pub fn delete_upcoming_routine_instances(&self, template_id: &str) -> EngineResult<usize> {
        let n = self
            .conn
            .execute(
                "DELETE FROM routine_instance WHERE template_id=?1 AND state='UPCOMING'
                 AND day_id IN (SELECT id FROM day WHERE status='OPEN')",
                params![template_id],
            )
            .map_err(from_rusqlite)?;
        self.prune_orphan_checklist_items()?;
        Ok(n)
    }

    /// R3: retain resolved/resolved-state instances for history after a
    /// template delete (`ON DELETE SET NULL` equivalent, belt-and-braces
    /// since we also do the FK in the schema).
    pub fn orphan_routine_instances(&self, template_id: &str) -> EngineResult<()> {
        self.conn
            .execute(
                "UPDATE routine_instance SET template_id=NULL WHERE template_id=?1",
                params![template_id],
            )
            .map_err(from_rusqlite)?;
        Ok(())
    }

    // -- Periodic alerts (v2 §2.2) -----------------------------------------------

    pub fn insert_periodic_alert(&self, a: &PeriodicAlert) -> EngineResult<()> {
        self.conn
            .execute(
                "INSERT INTO periodic_alert(id, label, interval_seconds, active_start_local,
                        active_end_local, next_due_at, pending_since, enabled, last_ack_at,
                        created_at)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
                params![
                    a.id,
                    a.label,
                    a.interval_seconds,
                    a.active_start_local,
                    a.active_end_local,
                    opt_ts_enc(a.next_due_at),
                    opt_ts_enc(a.pending_since),
                    a.enabled as i64,
                    opt_ts_enc(a.last_ack_at),
                    ts_encode(a.created_at)
                ],
            )
            .map_err(from_rusqlite)?;
        Ok(())
    }

    pub fn update_periodic_alert(&self, a: &PeriodicAlert) -> EngineResult<()> {
        self.conn
            .execute(
                "UPDATE periodic_alert SET label=?2, interval_seconds=?3,
                        active_start_local=?4, active_end_local=?5, next_due_at=?6,
                        pending_since=?7, enabled=?8, last_ack_at=?9
                 WHERE id=?1",
                params![
                    a.id,
                    a.label,
                    a.interval_seconds,
                    a.active_start_local,
                    a.active_end_local,
                    opt_ts_enc(a.next_due_at),
                    opt_ts_enc(a.pending_since),
                    a.enabled as i64,
                    opt_ts_enc(a.last_ack_at)
                ],
            )
            .map_err(from_rusqlite)?;
        Ok(())
    }

    pub fn periodic_alert_by_id(&self, id: &str) -> EngineResult<Option<PeriodicAlert>> {
        self.conn
            .query_row(
                &format!("{PERIODIC_ALERT_COLS} WHERE id=?1"),
                params![id],
                Self::row_periodic_alert,
            )
            .optional()
            .map_err(from_rusqlite)
    }

    /// All alerts, oldest first (snapshot `alerts`, §5.2).
    pub fn periodic_alerts(&self) -> EngineResult<Vec<PeriodicAlert>> {
        let mut stmt = self
            .conn
            .prepare(&format!(
                "{PERIODIC_ALERT_COLS} ORDER BY created_at ASC, id ASC"
            ))
            .map_err(from_rusqlite)?;
        let rows = stmt
            .query_map([], Self::row_periodic_alert)
            .map_err(from_rusqlite)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(from_rusqlite)?);
        }
        Ok(out)
    }

    fn row_periodic_alert(r: &Row<'_>) -> rusqlite::Result<PeriodicAlert> {
        Ok(PeriodicAlert {
            id: r.get(0)?,
            label: r.get(1)?,
            interval_seconds: r.get(2)?,
            active_start_local: r.get(3)?,
            active_end_local: r.get(4)?,
            next_due_at: opt_ts(&r.get::<_, Option<String>>(5)?),
            pending_since: opt_ts(&r.get::<_, Option<String>>(6)?),
            enabled: r.get::<_, i64>(7)? != 0,
            last_ack_at: opt_ts(&r.get::<_, Option<String>>(8)?),
            created_at: ts_decode(&r.get::<_, String>(9)?).ok_or(rusqlite::Error::InvalidQuery)?,
        })
    }

    pub fn delete_periodic_alert(&self, id: &str) -> EngineResult<()> {
        self.conn
            .execute("DELETE FROM periodic_alert WHERE id=?1", params![id])
            .map_err(from_rusqlite)?;
        Ok(())
    }

    // -- Checklist items (v2 §3.2) ------------------------------------------------

    pub fn insert_checklist_item(&self, i: &ChecklistItem) -> EngineResult<()> {
        self.conn
            .execute(
                "INSERT INTO checklist_item(id, parent_kind, parent_id, label, scope,
                        checked, sort_order, created_at)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
                params![
                    i.id,
                    i.parent_kind.as_str(),
                    i.parent_id,
                    i.label,
                    i.scope.as_str(),
                    i.checked as i64,
                    i.sort_order,
                    ts_encode(i.created_at)
                ],
            )
            .map_err(from_rusqlite)?;
        Ok(())
    }

    pub fn checklist_item_by_id(&self, id: &str) -> EngineResult<Option<ChecklistItem>> {
        self.conn
            .query_row(
                &format!("{CHECKLIST_COLS} WHERE id=?1"),
                params![id],
                Self::row_checklist_item,
            )
            .optional()
            .map_err(from_rusqlite)
    }

    /// Ordered items for one parent (snapshot embedding + lineage copies).
    pub fn checklist_items(
        &self,
        parent_kind: ChecklistParent,
        parent_id: &str,
    ) -> EngineResult<Vec<ChecklistItem>> {
        let mut stmt = self
            .conn
            .prepare(&format!(
                "{CHECKLIST_COLS} WHERE parent_kind=?1 AND parent_id=?2
                 ORDER BY sort_order ASC, created_at ASC, id ASC"
            ))
            .map_err(from_rusqlite)?;
        let rows = stmt
            .query_map(
                params![parent_kind.as_str(), parent_id],
                Self::row_checklist_item,
            )
            .map_err(from_rusqlite)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(from_rusqlite)?);
        }
        Ok(out)
    }

    fn row_checklist_item(r: &Row<'_>) -> rusqlite::Result<ChecklistItem> {
        let parent_kind =
            ChecklistParent::parse(&r.get::<_, String>(1)?).ok_or(rusqlite::Error::InvalidQuery)?;
        let scope =
            ChecklistScope::parse(&r.get::<_, String>(4)?).ok_or(rusqlite::Error::InvalidQuery)?;
        Ok(ChecklistItem {
            id: r.get(0)?,
            parent_kind,
            parent_id: r.get(2)?,
            label: r.get(3)?,
            scope,
            checked: r.get::<_, i64>(5)? != 0,
            sort_order: r.get(6)?,
            created_at: ts_decode(&r.get::<_, String>(7)?).ok_or(rusqlite::Error::InvalidQuery)?,
        })
    }

    pub fn update_checklist_item(&self, i: &ChecklistItem) -> EngineResult<()> {
        self.conn
            .execute(
                "UPDATE checklist_item SET label=?2, checked=?3, sort_order=?4 WHERE id=?1",
                params![i.id, i.label, i.checked as i64, i.sort_order],
            )
            .map_err(from_rusqlite)?;
        Ok(())
    }

    pub fn delete_checklist_item(&self, id: &str) -> EngineResult<()> {
        self.conn
            .execute("DELETE FROM checklist_item WHERE id=?1", params![id])
            .map_err(from_rusqlite)?;
        Ok(())
    }

    /// Cascade delete all items of a parent (template/obligation delete, §3.3).
    pub fn delete_checklist_for_parent(
        &self,
        parent_kind: ChecklistParent,
        parent_id: &str,
    ) -> EngineResult<()> {
        self.conn
            .execute(
                "DELETE FROM checklist_item WHERE parent_kind=?1 AND parent_id=?2",
                params![parent_kind.as_str(), parent_id],
            )
            .map_err(from_rusqlite)?;
        Ok(())
    }

    /// §3.3 materialization: MOVE queued `ONE_OFF` items from one parent to
    /// another (template → next instance), preserving ids and order.
    pub fn move_checklist_one_offs(
        &self,
        from_kind: ChecklistParent,
        from_id: &str,
        to_kind: ChecklistParent,
        to_id: &str,
    ) -> EngineResult<usize> {
        let n = self
            .conn
            .execute(
                "UPDATE checklist_item SET parent_kind=?3, parent_id=?4
                 WHERE parent_kind=?1 AND parent_id=?2 AND scope='ONE_OFF'",
                params![from_kind.as_str(), from_id, to_kind.as_str(), to_id],
            )
            .map_err(from_rusqlite)?;
        Ok(n)
    }

    /// Remove checklist rows whose parent no longer exists (defensive —
    /// called after instance cascade deletes).
    fn prune_orphan_checklist_items(&self) -> EngineResult<()> {
        self.conn
            .execute_batch(
                "DELETE FROM checklist_item WHERE parent_kind='ROUTINE_INSTANCE'
                 AND parent_id NOT IN (SELECT id FROM routine_instance);
                 DELETE FROM checklist_item WHERE parent_kind='ROUTINE_TEMPLATE'
                 AND parent_id NOT IN (SELECT id FROM routine_template);",
            )
            .map_err(from_rusqlite)?;
        Ok(())
    }

    // -- Intent dedup (§11) -----------------------------------------------------------

    /// True when `intent_id` was applied within the dedup window (≥ 60 s).
    pub fn dedup_seen(
        &self,
        intent_id: &str,
        now: &chrono::DateTime<chrono::Utc>,
    ) -> EngineResult<bool> {
        let row: Option<String> = self
            .conn
            .query_row(
                "SELECT received_at FROM intent_dedup WHERE intent_id=?1",
                params![intent_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(from_rusqlite)?;
        if let Some(ts) = row {
            if let Some(t) = ts_decode(&ts) {
                return Ok((now.signed_duration_since(t)).num_seconds().abs() < 3_600);
            }
            return Ok(true);
        }
        Ok(false)
    }

    pub fn insert_dedup(
        &self,
        intent_id: &str,
        now: &chrono::DateTime<chrono::Utc>,
    ) -> EngineResult<()> {
        self.conn
            .execute(
                "INSERT OR REPLACE INTO intent_dedup(intent_id, received_at) VALUES(?1,?2)",
                params![intent_id, ts_encode(*now)],
            )
            .map_err(from_rusqlite)?;
        Ok(())
    }

    /// Prune dedup rows older than `before` (§11 "pruned periodically").
    pub fn prune_dedup(&self, before: &chrono::DateTime<chrono::Utc>) -> EngineResult<usize> {
        let n = self
            .conn
            .execute(
                "DELETE FROM intent_dedup WHERE received_at < ?1",
                params![ts_encode(*before)],
            )
            .map_err(from_rusqlite)?;
        Ok(n)
    }
}

/// v1 baseline DDL — `pub` so the T57 migration test can build a
/// genuine v1 database before opening the store.
pub const SCHEMA_V1: &str = "
CREATE TABLE IF NOT EXISTS settings (
  key   TEXT PRIMARY KEY,
  value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS day (
  id                 TEXT PRIMARY KEY,
  started_at         TEXT NOT NULL,
  ended_at           TEXT,
  status             TEXT NOT NULL CHECK (status IN ('OPEN','CLOSED')),
  triage_completed_at TEXT,
  triage_deferred_at TEXT,
  triage_deferred    INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS block (
  id                                 TEXT PRIMARY KEY,
  day_id                             TEXT NOT NULL REFERENCES day(id),
  title                              TEXT NOT NULL,
  planned_seconds                    INTEGER NOT NULL CHECK (planned_seconds >= 30),
  elapsed_seconds                    INTEGER NOT NULL DEFAULT 0,
  ping_interval_seconds              INTEGER NOT NULL,
  prewarn_seconds                    INTEGER NOT NULL DEFAULT 120,
  next_ping_at                       TEXT,
  next_ping_boottime                 INTEGER,
  remaining_ping_seconds             INTEGER,
  ping_outstanding                   INTEGER NOT NULL DEFAULT 0,
  ping_emitted_at                    TEXT,
  prewarn_emitted_for_ping_boottime  INTEGER,
  ping_attempts                      INTEGER NOT NULL DEFAULT 0,
  auto_paused                        INTEGER NOT NULL DEFAULT 0,
  pending_idle_span_seconds          INTEGER,
  idle_since                         TEXT,
  idle_since_boottime                INTEGER,
  overtime_started                   INTEGER NOT NULL DEFAULT 0,
  last_heartbeat_ts                  TEXT,
  last_heartbeat_boottime            INTEGER,
  last_heartbeat_boot_id             TEXT,
  elapsed_at_heartbeat               INTEGER,
  state                              TEXT NOT NULL CHECK (state IN
      ('PENDING','ACTIVE','PAUSED','PENDING_REENTRY','COMPLETED','POSTPONED','DROPPED')),
  created_at                         TEXT NOT NULL,
  started_at                         TEXT,
  ended_at                           TEXT,
  postpone_count                     INTEGER NOT NULL DEFAULT 0,
  source_obligation_id                TEXT
);

CREATE TABLE IF NOT EXISTS obligation (
  id                 TEXT PRIMARY KEY,
  title              TEXT NOT NULL,
  remaining_seconds  INTEGER NOT NULL CHECK (remaining_seconds > 0),
  postpone_count     INTEGER NOT NULL DEFAULT 0,
  state              TEXT NOT NULL CHECK (state IN
      ('FLOATING','PARKED','SCHEDULED_BLOCK','SUPERSEDED','DROPPED','COMPLETED')),
  triaged_day_id     TEXT,
  created_at         TEXT NOT NULL,
  resolved_at        TEXT
);

CREATE TABLE IF NOT EXISTS event (
  id        INTEGER PRIMARY KEY AUTOINCREMENT,
  ts        TEXT NOT NULL,
  type      TEXT NOT NULL,
  entity_id TEXT,
  payload   TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_event_type ON event(type, id);
CREATE INDEX IF NOT EXISTS idx_block_day_state ON block(day_id, state);

CREATE TABLE IF NOT EXISTS recurring_check (
  id               TEXT PRIMARY KEY,
  label            TEXT NOT NULL,
  interval_seconds INTEGER NOT NULL,
  next_due_at      TEXT,
  enabled          INTEGER NOT NULL DEFAULT 0,
  last_ack_at      TEXT
);

CREATE TABLE IF NOT EXISTS intent_dedup (
  intent_id   TEXT PRIMARY KEY,
  received_at TEXT NOT NULL
);
";

/// Forward-only v1 → v2 migration (TK-DESIGN-002 §5.1, R9 note 1 in
/// docs/TK-V2-REVIEW.md). Runs as ONE transaction: a failure leaves the
/// database at v1 untouched.
///
/// * `block` / `obligation` are REBUILT (SQLite cannot `ALTER` a `CHECK`
///   constraint) to make `planned_seconds` / `remaining_seconds` nullable
///   and add `on_unfinished` + `preset_tag`;
/// * four new tables are created;
/// * the v1 `recurring_check` row migrates into `periodic_alert`, with its
///   id recorded in `meta.legacy_alert_id` (deprecated-shim seam, R1), and
///   the legacy table is retired cleanly.
const SCHEMA_V2: &str = "
BEGIN;

-- block rebuild: nullable planned_seconds + on_unfinished/preset_tag (§5.1)
CREATE TABLE block_mig (
  id                                 TEXT PRIMARY KEY,
  day_id                             TEXT NOT NULL REFERENCES day(id),
  title                              TEXT NOT NULL,
  planned_seconds                    INTEGER CHECK (planned_seconds IS NULL OR planned_seconds >= 30),
  on_unfinished                      TEXT NOT NULL DEFAULT 'QUEUE_DEBT'
                                     CHECK (on_unfinished IN ('QUEUE_DEBT','SKIP_CLEAN')),
  preset_tag                         TEXT,
  elapsed_seconds                    INTEGER NOT NULL DEFAULT 0,
  ping_interval_seconds              INTEGER NOT NULL,
  prewarn_seconds                    INTEGER NOT NULL DEFAULT 120,
  next_ping_at                       TEXT,
  next_ping_boottime                 INTEGER,
  remaining_ping_seconds             INTEGER,
  ping_outstanding                   INTEGER NOT NULL DEFAULT 0,
  ping_emitted_at                    TEXT,
  prewarn_emitted_for_ping_boottime  INTEGER,
  ping_attempts                      INTEGER NOT NULL DEFAULT 0,
  auto_paused                        INTEGER NOT NULL DEFAULT 0,
  pending_idle_span_seconds          INTEGER,
  idle_since                         TEXT,
  idle_since_boottime                INTEGER,
  overtime_started                   INTEGER NOT NULL DEFAULT 0,
  last_heartbeat_ts                  TEXT,
  last_heartbeat_boottime            INTEGER,
  last_heartbeat_boot_id             TEXT,
  elapsed_at_heartbeat               INTEGER,
  state                              TEXT NOT NULL CHECK (state IN
      ('PENDING','ACTIVE','PAUSED','PENDING_REENTRY','COMPLETED','POSTPONED','DROPPED')),
  created_at                         TEXT NOT NULL,
  started_at                         TEXT,
  ended_at                           TEXT,
  postpone_count                     INTEGER NOT NULL DEFAULT 0,
  source_obligation_id               TEXT
);
INSERT INTO block_mig (id, day_id, title, planned_seconds, on_unfinished, preset_tag,
    elapsed_seconds, ping_interval_seconds, prewarn_seconds, next_ping_at,
    next_ping_boottime, remaining_ping_seconds, ping_outstanding, ping_emitted_at,
    prewarn_emitted_for_ping_boottime, ping_attempts, auto_paused,
    pending_idle_span_seconds, idle_since, idle_since_boottime, overtime_started,
    last_heartbeat_ts, last_heartbeat_boottime, last_heartbeat_boot_id,
    elapsed_at_heartbeat, state, created_at, started_at, ended_at, postpone_count,
    source_obligation_id)
SELECT id, day_id, title, planned_seconds, 'QUEUE_DEBT', NULL,
    elapsed_seconds, ping_interval_seconds, prewarn_seconds, next_ping_at,
    next_ping_boottime, remaining_ping_seconds, ping_outstanding, ping_emitted_at,
    prewarn_emitted_for_ping_boottime, ping_attempts, auto_paused,
    pending_idle_span_seconds, idle_since, idle_since_boottime, overtime_started,
    last_heartbeat_ts, last_heartbeat_boottime, last_heartbeat_boot_id,
    elapsed_at_heartbeat, state, created_at, started_at, ended_at, postpone_count,
    source_obligation_id
FROM block;
DROP TABLE block;
ALTER TABLE block_mig RENAME TO block;
CREATE INDEX IF NOT EXISTS idx_block_day_state ON block(day_id, state);

-- obligation rebuild: nullable remaining_seconds + preset_tag (§5.1)
CREATE TABLE obligation_mig (
  id                 TEXT PRIMARY KEY,
  title              TEXT NOT NULL,
  remaining_seconds  INTEGER CHECK (remaining_seconds IS NULL OR remaining_seconds > 0),
  preset_tag         TEXT,
  postpone_count     INTEGER NOT NULL DEFAULT 0,
  state              TEXT NOT NULL CHECK (state IN
      ('FLOATING','PARKED','SCHEDULED_BLOCK','SUPERSEDED','DROPPED','COMPLETED')),
  triaged_day_id     TEXT,
  created_at         TEXT NOT NULL,
  resolved_at        TEXT
);
INSERT INTO obligation_mig (id, title, remaining_seconds, preset_tag, postpone_count,
    state, triaged_day_id, created_at, resolved_at)
SELECT id, title, remaining_seconds, NULL, postpone_count, state, triaged_day_id,
       created_at, resolved_at
FROM obligation;
DROP TABLE obligation;
ALTER TABLE obligation_mig RENAME TO obligation;

-- §1.2 routine_template
CREATE TABLE IF NOT EXISTS routine_template (
  id                   TEXT PRIMARY KEY,
  title                TEXT NOT NULL,
  kind                 TEXT NOT NULL CHECK (kind IN ('WEEKLY','EVERY_N_DAYS')),
  days_mask            INTEGER,
  interval_days        INTEGER,
  cadence_mode         TEXT NOT NULL DEFAULT 'FROM_COMPLETION'
                       CHECK (cadence_mode IN ('FIXED_CADENCE','FROM_COMPLETION')),
  next_due_date        TEXT,
  anchor_basis         TEXT NOT NULL DEFAULT 'UNANCHORED'
                       CHECK (anchor_basis IN ('UNANCHORED','CLOCK','AFTER_WAKE','WIND_DOWN')),
  start_time_local     TEXT,
  end_time_local       TEXT,
  wake_offset_seconds  INTEGER,
  duration_mode        TEXT NOT NULL DEFAULT 'TIMED'
                       CHECK (duration_mode IN ('TIMED','OPEN_ENDED','INSTANT')),
  planned_seconds      INTEGER,
  ping_interval_seconds INTEGER,
  prewarn_seconds      INTEGER,
  window_remind_minutes INTEGER,
  on_unfinished        TEXT NOT NULL DEFAULT 'SKIP_CLEAN'
                       CHECK (on_unfinished IN ('QUEUE_DEBT','SKIP_CLEAN')),
  preset_tag           TEXT,
  enabled              INTEGER NOT NULL DEFAULT 1,
  created_at           TEXT NOT NULL
);

-- §1.2 routine_instance — self-contained per R2 (resolved cadence columns
-- copied at materialization); UNIQUE(template_id, day_id) is the mid-day
-- creation idempotency guard (R9 note 2; NULLs are distinct in SQLite).
CREATE TABLE IF NOT EXISTS routine_instance (
  id                   TEXT PRIMARY KEY,
  template_id          TEXT REFERENCES routine_template(id) ON DELETE SET NULL,
  day_id               TEXT NOT NULL REFERENCES day(id),
  title                TEXT NOT NULL,
  anchor_basis         TEXT NOT NULL
                       CHECK (anchor_basis IN ('UNANCHORED','CLOCK','AFTER_WAKE','WIND_DOWN')),
  target_start_at      TEXT,
  start_time_local     TEXT,
  end_time_local       TEXT,
  duration_mode        TEXT NOT NULL
                       CHECK (duration_mode IN ('TIMED','OPEN_ENDED','INSTANT')),
  planned_seconds      INTEGER,
  ping_interval_seconds INTEGER,
  prewarn_seconds      INTEGER,
  window_remind_minutes INTEGER,
  on_unfinished        TEXT NOT NULL CHECK (on_unfinished IN ('QUEUE_DEBT','SKIP_CLEAN')),
  preset_tag           TEXT,
  state                TEXT NOT NULL
                       CHECK (state IN ('UPCOMING','STARTED','COMPLETED','SKIPPED')),
  block_id             TEXT REFERENCES block(id),
  window_notified_at   TEXT,
  created_at           TEXT NOT NULL,
  UNIQUE (template_id, day_id)
);
CREATE INDEX IF NOT EXISTS idx_routine_instance_day
  ON routine_instance(day_id, state);
CREATE INDEX IF NOT EXISTS idx_routine_instance_block
  ON routine_instance(block_id);

-- §2.2 periodic_alert (interval CHECK >= 60 is the hard floor; the full
-- 60..86400 range is intent-level; the legacy shim keeps 900..43200)
CREATE TABLE IF NOT EXISTS periodic_alert (
  id                  TEXT PRIMARY KEY,
  label               TEXT NOT NULL,
  interval_seconds    INTEGER NOT NULL CHECK (interval_seconds >= 60),
  active_start_local  TEXT,
  active_end_local    TEXT,
  next_due_at         TEXT,
  pending_since       TEXT,
  enabled             INTEGER NOT NULL DEFAULT 0,
  last_ack_at         TEXT,
  created_at          TEXT NOT NULL
);

-- §3.2 checklist_item
CREATE TABLE IF NOT EXISTS checklist_item (
  id          TEXT PRIMARY KEY,
  parent_kind TEXT NOT NULL
              CHECK (parent_kind IN ('ROUTINE_TEMPLATE','ROUTINE_INSTANCE','BLOCK','OBLIGATION')),
  parent_id   TEXT NOT NULL,
  label       TEXT NOT NULL,
  scope       TEXT NOT NULL DEFAULT 'ONE_OFF' CHECK (scope IN ('RECURRING','ONE_OFF')),
  checked     INTEGER NOT NULL DEFAULT 0,
  sort_order  INTEGER NOT NULL DEFAULT 0,
  created_at  TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_checklist_parent
  ON checklist_item(parent_kind, parent_id, sort_order);

-- §5.1: migrate the v1 recurring_check row into periodic_alert (R1) and
-- record its id as the deprecated-shim seam; retire the legacy table.
INSERT INTO periodic_alert (id, label, interval_seconds, active_start_local,
                            active_end_local, next_due_at, pending_since, enabled,
                            last_ack_at, created_at)
SELECT id, label, interval_seconds, NULL, NULL, next_due_at, NULL, enabled,
       last_ack_at, strftime('%Y-%m-%dT%H:%M:%SZ','now')
FROM recurring_check;
INSERT INTO meta(key, value) SELECT 'legacy_alert_id', id FROM recurring_check LIMIT 1;
DROP TABLE recurring_check;

COMMIT;
";

// Shared column lists — keep in sync with the schema + row mappers above.
const BLOCK_COLS: &str = "SELECT id, day_id, title, planned_seconds, on_unfinished,
        preset_tag, elapsed_seconds, ping_interval_seconds, prewarn_seconds,
        next_ping_at, next_ping_boottime, remaining_ping_seconds, ping_outstanding,
        ping_emitted_at, prewarn_emitted_for_ping_boottime, ping_attempts,
        auto_paused, pending_idle_span_seconds, idle_since, idle_since_boottime,
        overtime_started, last_heartbeat_ts, last_heartbeat_boottime,
        last_heartbeat_boot_id, elapsed_at_heartbeat, state, created_at,
        started_at, ended_at, postpone_count, source_obligation_id FROM block";

const OBLIGATION_COLS: &str = "SELECT id, title, remaining_seconds, preset_tag,
        postpone_count, state, triaged_day_id, created_at, resolved_at FROM obligation";

const ROUTINE_TEMPLATE_COLS: &str = "SELECT id, title, kind, days_mask, interval_days,
        cadence_mode, next_due_date, anchor_basis, start_time_local, end_time_local,
        wake_offset_seconds, duration_mode, planned_seconds, ping_interval_seconds,
        prewarn_seconds, window_remind_minutes, on_unfinished, preset_tag, enabled,
        created_at FROM routine_template";

const ROUTINE_INSTANCE_COLS: &str = "SELECT id, template_id, day_id, title, anchor_basis,
        target_start_at, start_time_local, end_time_local, duration_mode,
        planned_seconds, ping_interval_seconds, prewarn_seconds, window_remind_minutes,
        on_unfinished, preset_tag, state, block_id, window_notified_at, created_at
        FROM routine_instance";

const PERIODIC_ALERT_COLS: &str = "SELECT id, label, interval_seconds, active_start_local,
        active_end_local, next_due_at, pending_since, enabled, last_ack_at, created_at
        FROM periodic_alert";

const CHECKLIST_COLS: &str = "SELECT id, parent_kind, parent_id, label, scope, checked,
        sort_order, created_at FROM checklist_item";

// -- helpers -----------------------------------------------------------------

fn opt_ts(v: &Option<String>) -> Option<chrono::DateTime<chrono::Utc>> {
    v.as_deref().and_then(ts_decode)
}

fn opt_ts_enc(v: Option<chrono::DateTime<chrono::Utc>>) -> Option<String> {
    v.map(ts_encode)
}

fn placeholders(n: usize) -> String {
    (1..=n)
        .map(|i| format!("?{i}"))
        .collect::<Vec<_>>()
        .join(",")
}
