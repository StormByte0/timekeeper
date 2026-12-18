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

pub const SCHEMA_VERSION: i64 = 1;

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
                "SELECT id, day_id, title, planned_seconds, elapsed_seconds,
                        ping_interval_seconds, prewarn_seconds, next_ping_at,
                        next_ping_boottime, remaining_ping_seconds, ping_outstanding,
                        ping_emitted_at, prewarn_emitted_for_ping_boottime, ping_attempts,
                        auto_paused, pending_idle_span_seconds, idle_since, idle_since_boottime,
                        overtime_started, last_heartbeat_ts, last_heartbeat_boottime,
                        last_heartbeat_boot_id, elapsed_at_heartbeat, state, created_at,
                        started_at, ended_at, postpone_count, source_obligation_id
                 FROM block
                 WHERE day_id=?1 AND state IN ('PENDING','ACTIVE','PAUSED','PENDING_REENTRY')
                 LIMIT 1",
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
                "SELECT id, day_id, title, planned_seconds, elapsed_seconds,
                        ping_interval_seconds, prewarn_seconds, next_ping_at,
                        next_ping_boottime, remaining_ping_seconds, ping_outstanding,
                        ping_emitted_at, prewarn_emitted_for_ping_boottime, ping_attempts,
                        auto_paused, pending_idle_span_seconds, idle_since, idle_since_boottime,
                        overtime_started, last_heartbeat_ts, last_heartbeat_boottime,
                        last_heartbeat_boot_id, elapsed_at_heartbeat, state, created_at,
                        started_at, ended_at, postpone_count, source_obligation_id
                 FROM block WHERE id=?1",
                params![id],
                Self::row_block,
            )
            .optional()
            .map_err(from_rusqlite)
    }

    fn row_block(r: &Row<'_>) -> rusqlite::Result<Block> {
        let state =
            BlockState::parse(&r.get::<_, String>(23)?).ok_or(rusqlite::Error::InvalidQuery)?;
        Ok(Block {
            id: r.get(0)?,
            day_id: r.get(1)?,
            title: r.get(2)?,
            planned_seconds: r.get(3)?,
            elapsed_seconds: r.get(4)?,
            ping_interval_seconds: r.get(5)?,
            prewarn_seconds: r.get(6)?,
            next_ping_at: opt_ts(&r.get::<_, Option<String>>(7)?),
            next_ping_boottime: r.get(8)?,
            remaining_ping_seconds: r.get(9)?,
            ping_outstanding: r.get::<_, i64>(10)? != 0,
            ping_emitted_at: opt_ts(&r.get::<_, Option<String>>(11)?),
            prewarn_emitted_for_ping_boottime: r.get(12)?,
            ping_attempts: r.get(13)?,
            auto_paused: r.get::<_, i64>(14)? != 0,
            pending_idle_span_seconds: r.get(15)?,
            idle_since: opt_ts(&r.get::<_, Option<String>>(16)?),
            idle_since_boottime: r.get(17)?,
            overtime_started: r.get::<_, i64>(18)? != 0,
            last_heartbeat_ts: opt_ts(&r.get::<_, Option<String>>(19)?),
            last_heartbeat_boottime: r.get(20)?,
            last_heartbeat_boot_id: r.get(21)?,
            elapsed_at_heartbeat: r.get(22)?,
            state,
            created_at: ts_decode(&r.get::<_, String>(24)?).ok_or(rusqlite::Error::InvalidQuery)?,
            started_at: opt_ts(&r.get::<_, Option<String>>(25)?),
            ended_at: opt_ts(&r.get::<_, Option<String>>(26)?),
            postpone_count: r.get(27)?,
            source_obligation_id: r.get(28)?,
        })
    }

    pub fn insert_block(&self, b: &Block) -> EngineResult<()> {
        self.conn
            .execute(
                "INSERT INTO block(id, day_id, title, planned_seconds, elapsed_seconds,
                        ping_interval_seconds, prewarn_seconds, next_ping_at,
                        next_ping_boottime, remaining_ping_seconds, ping_outstanding,
                        ping_emitted_at, prewarn_emitted_for_ping_boottime, ping_attempts,
                        auto_paused, pending_idle_span_seconds, idle_since, idle_since_boottime,
                        overtime_started, last_heartbeat_ts, last_heartbeat_boottime,
                        last_heartbeat_boot_id, elapsed_at_heartbeat, state, created_at,
                        started_at, ended_at, postpone_count, source_obligation_id)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,
                        ?19,?20,?21,?22,?23,?24,?25,?26,?27,?28,?29)",
                params![
                    b.id,
                    b.day_id,
                    b.title,
                    b.planned_seconds,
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
                "UPDATE block SET title=?2, planned_seconds=?3, elapsed_seconds=?4,
                        ping_interval_seconds=?5, prewarn_seconds=?6, next_ping_at=?7,
                        next_ping_boottime=?8, remaining_ping_seconds=?9, ping_outstanding=?10,
                        ping_emitted_at=?11, prewarn_emitted_for_ping_boottime=?12,
                        ping_attempts=?13, auto_paused=?14, pending_idle_span_seconds=?15,
                        idle_since=?16, idle_since_boottime=?17, overtime_started=?18,
                        last_heartbeat_ts=?19, last_heartbeat_boottime=?20,
                        last_heartbeat_boot_id=?21, elapsed_at_heartbeat=?22, state=?23,
                        started_at=?24, ended_at=?25, postpone_count=?26,
                        source_obligation_id=?27
                 WHERE id=?1",
                params![
                    b.id,
                    b.title,
                    b.planned_seconds,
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
                "SELECT id, title, remaining_seconds, postpone_count, state,
                        triaged_day_id, created_at, resolved_at
                 FROM obligation WHERE id=?1",
                params![id],
                Self::row_obligation,
            )
            .optional()
            .map_err(from_rusqlite)
    }

    fn row_obligation(r: &Row<'_>) -> rusqlite::Result<Obligation> {
        let state =
            ObligationState::parse(&r.get::<_, String>(4)?).ok_or(rusqlite::Error::InvalidQuery)?;
        Ok(Obligation {
            id: r.get(0)?,
            title: r.get(1)?,
            remaining_seconds: r.get(2)?,
            postpone_count: r.get(3)?,
            state,
            triaged_day_id: r.get(5)?,
            created_at: ts_decode(&r.get::<_, String>(6)?).ok_or(rusqlite::Error::InvalidQuery)?,
            resolved_at: opt_ts(&r.get::<_, Option<String>>(7)?),
        })
    }

    pub fn insert_obligation(&self, o: &Obligation) -> EngineResult<()> {
        self.conn
            .execute(
                "INSERT INTO obligation(id, title, remaining_seconds, postpone_count,
                                       state, triaged_day_id, created_at, resolved_at)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
                params![
                    o.id,
                    o.title,
                    o.remaining_seconds,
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
                "UPDATE obligation SET title=?2, remaining_seconds=?3, postpone_count=?4,
                                       state=?5, triaged_day_id=?6, resolved_at=?7
                 WHERE id=?1",
                params![
                    o.id,
                    o.title,
                    o.remaining_seconds,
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
            "SELECT id, title, remaining_seconds, postpone_count, state,
                    triaged_day_id, created_at, resolved_at
             FROM obligation WHERE state IN ({}) ORDER BY created_at ASC, id ASC",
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

    // -- Recurring check -----------------------------------------------------------

    pub fn load_recurring_check(&self) -> EngineResult<Option<RecurringCheck>> {
        let row = self
            .conn
            .query_row(
                "SELECT id, label, interval_seconds, next_due_at, enabled, last_ack_at
                 FROM recurring_check LIMIT 1",
                [],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(2)?,
                        r.get::<_, Option<String>>(3)?,
                        r.get::<_, i64>(4)?,
                        r.get::<_, Option<String>>(5)?,
                    ))
                },
            )
            .optional()
            .map_err(from_rusqlite)?;
        match row {
            None => Ok(None),
            Some((id, label, interval, next_due, enabled, last_ack)) => Ok(Some(RecurringCheck {
                id,
                label,
                interval_seconds: interval,
                next_due_at: opt_ts(&next_due),
                enabled: enabled != 0,
                last_ack_at: opt_ts(&last_ack),
            })),
        }
    }

    pub fn save_recurring_check(&self, rc: &RecurringCheck) -> EngineResult<()> {
        self.conn
            .execute(
                "INSERT INTO recurring_check(id, label, interval_seconds, next_due_at,
                                             enabled, last_ack_at)
                 VALUES(?1,?2,?3,?4,?5,?6)
                 ON CONFLICT(id) DO UPDATE SET label=excluded.label,
                     interval_seconds=excluded.interval_seconds,
                     next_due_at=excluded.next_due_at, enabled=excluded.enabled,
                     last_ack_at=excluded.last_ack_at",
                params![
                    rc.id,
                    rc.label,
                    rc.interval_seconds,
                    opt_ts_enc(rc.next_due_at),
                    rc.enabled as i64,
                    opt_ts_enc(rc.last_ack_at)
                ],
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

const SCHEMA_V1: &str = "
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
