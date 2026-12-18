//! v2 acceptance test T57 — forward-only schema v1 → v2 migration
//! (TK-DESIGN-002 §5.1, §5.4 table).
//!
//! A **genuine v1 database** is built by hand (SCHEMA_V1 DDL + rows), then
//! opened through `Store::open`, which must migrate it in place and preserve
//! every row while retiring `recurring_check` into `periodic_alert` (R1).

mod common;

use common::Harness;
use serde_json::json;
use timekeeper_engine::store::{Store, SCHEMA_V1};

fn test_db_path(tag: &str) -> std::path::PathBuf {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../target/test-dbs");
    std::fs::create_dir_all(dir).expect("mkdir test-dbs");
    std::path::Path::new(dir).join(format!("{tag}.db"))
}

/// Build a populated v1 database exactly as the v1 engine would have left
/// it: an OPEN day, an ACTIVE block mid-heartbeat, a FLOATING obligation,
/// events, settings rows and an enabled recurring_check.
fn build_v1_db(path: &std::path::Path) {
    let conn = rusqlite::Connection::open(path).expect("open v1 db");
    // `meta` predates SCHEMA_V1 (the store creates it before running any
    // migration step) — a genuine v1 database always has it.
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS meta (
           key   TEXT PRIMARY KEY,
           value TEXT NOT NULL
         );",
    )
    .expect("v1 meta table");
    conn.execute_batch(SCHEMA_V1).expect("v1 schema");
    conn.execute_batch(
        "INSERT INTO meta(key,value) VALUES('schema_version','1');
         INSERT INTO settings(key,value) VALUES('max_floating','5');
         INSERT INTO settings(key,value) VALUES('quiet_mode','false');
         INSERT INTO day(id, started_at, ended_at, status, triage_completed_at,
                         triage_deferred_at, triage_deferred)
           VALUES('day-1','2023-11-14T22:13:20+00:00',NULL,'OPEN',NULL,NULL,0);
         INSERT INTO block(id, day_id, title, planned_seconds, elapsed_seconds,
                 ping_interval_seconds, prewarn_seconds, next_ping_at,
                 next_ping_boottime, remaining_ping_seconds, ping_outstanding,
                 ping_emitted_at, prewarn_emitted_for_ping_boottime, ping_attempts,
                 auto_paused, pending_idle_span_seconds, idle_since, idle_since_boottime,
                 overtime_started, last_heartbeat_ts, last_heartbeat_boottime,
                 last_heartbeat_boot_id, elapsed_at_heartbeat, state, created_at,
                 started_at, ended_at, postpone_count, source_obligation_id)
           VALUES('blk-1','day-1','Legacy work',3600,300,1500,120,
                  '2023-11-14T22:38:20+00:00',150,120,0,NULL,NULL,0,0,NULL,
                  NULL,NULL,0,'2023-11-14T22:18:20+00:00',120,'boot-A',300,
                  'ACTIVE','2023-11-14T22:13:20+00:00',
                  '2023-11-14T22:13:20+00:00',NULL,0,NULL);
         INSERT INTO obligation(id, title, remaining_seconds, postpone_count,
                state, triaged_day_id, created_at, resolved_at)
           VALUES('obl-1','Chores',1800,1,'FLOATING',NULL,
                  '2023-11-13T10:00:00+00:00',NULL);
         INSERT INTO event(ts, type, entity_id, payload)
           VALUES('2023-11-14T22:13:20+00:00','DAY_STARTED','day-1','{}');
         INSERT INTO recurring_check(id, label, interval_seconds, next_due_at,
                enabled, last_ack_at)
           VALUES('singleton','Water',1800,'2023-11-14T22:40:00+00:00',1,NULL);",
    )
    .expect("seed v1 rows");
}

#[test]
fn t57_schema_v2_migration_preserves_and_migrates() {
    let path = test_db_path("t57-migration");
    let _ = std::fs::remove_file(&path);
    build_v1_db(&path);

    // Open through the engine store: runs the forward-only migration.
    let store = Store::open(&path).expect("open + migrate");
    let conn_check = rusqlite::Connection::open(&path).expect("reopen raw");

    // schema_version bumped to 2.
    let v: String = conn_check
        .query_row(
            "SELECT value FROM meta WHERE key='schema_version'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(v, "2");

    // Every v1 row survived the block/obligation table rebuilds.
    let (day_status, block_title, block_planned, obl_remaining): (String, String, i64, i64) =
        conn_check
            .query_row(
                "SELECT d.status, b.title, b.planned_seconds, o.remaining_seconds
                 FROM day d JOIN block b ON b.day_id=d.id
                 JOIN obligation o ON o.id='obl-1' WHERE d.id='day-1'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap();
    assert_eq!(day_status, "OPEN");
    assert_eq!(block_title, "Legacy work");
    assert_eq!(block_planned, 3600);
    assert_eq!(obl_remaining, 1800);

    // Rebuilt block gained the v2 columns with v1-compatible defaults.
    let (on_unfinished, preset_tag): (String, Option<String>) = conn_check
        .query_row(
            "SELECT on_unfinished, preset_tag FROM block WHERE id='blk-1'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(on_unfinished, "QUEUE_DEBT");
    assert!(preset_tag.is_none());

    // Nullability is live: an untimed block satisfies the new CHECK.
    conn_check
        .execute(
            "INSERT INTO block(id, day_id, title, planned_seconds, on_unfinished,
                    elapsed_seconds, ping_interval_seconds, prewarn_seconds, state,
                    created_at) VALUES('blk-untimed','day-1','Open',NULL,'SKIP_CLEAN',
                    0,1500,120,'PENDING','2023-11-14T23:00:00+00:00')",
            [],
        )
        .expect("untimed block insert");

    // recurring_check retired cleanly; its row lives in periodic_alert under
    // the same id, recorded in meta.legacy_alert_id (R1).
    let legacy: i64 = conn_check
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table'
             AND name='recurring_check'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(legacy, 0, "recurring_check table retired");
    let (label, interval, enabled, next_due): (String, i64, i64, String) = conn_check
        .query_row(
            "SELECT label, interval_seconds, enabled, next_due_at
             FROM periodic_alert WHERE id='singleton'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .unwrap();
    assert_eq!(label, "Water");
    assert_eq!(interval, 1800);
    assert_eq!(enabled, 1);
    assert_eq!(next_due, "2023-11-14T22:40:00+00:00");
    let meta_legacy: String = conn_check
        .query_row(
            "SELECT value FROM meta WHERE key='legacy_alert_id'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(meta_legacy, "singleton");

    // The four v2 tables exist.
    for table in ["routine_template", "routine_instance", "periodic_alert", "checklist_item"] {
        let n: i64 = conn_check
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name=?1",
                [table],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 1, "{table} must exist");
    }

    // Engine opens over the migrated DB and sees the legacy alert row.
    let clocks = std::sync::Arc::new(timekeeper_engine::SimClocks::new(
        timekeeper_engine::clocks::test_epoch(),
    ));
    let engine = timekeeper_engine::Engine::open(store, clocks.clone())
        .expect("engine over migrated db");
    let snap = engine.snapshot();
    assert_eq!(snap.alerts.len(), 1);
    assert!(snap.alerts[0].legacy, "migrated row flagged legacy");
    assert!(snap.alerts[0].enabled);
    let rc = snap.recurring_check.expect("legacy view present (R1)");
    assert_eq!(rc.label, "Water");
    assert_eq!(rc.interval_seconds, 1800);
    assert!(rc.enabled);
    assert!(!rc.notice_pending);

    // The deprecated v1 shim still works over the migrated row (R1 contract):
    // v1 bounds (900–43200) are enforced with E_PRECONDITION_FAILED. No WAKE
    // here — the recovered day-1 is already OPEN, exactly as a v1 user
    // resuming their day.
    let reopened_clocks = clocks.clone();
    let engine = timekeeper_engine::Engine::open(
        timekeeper_engine::Store::open(&path).unwrap(),
        reopened_clocks,
    )
    .unwrap();
    let mut h = Harness {
        engine,
        clocks,
        last_input: 0,
        file: None,
    };
    let e = h.err("SET_RECURRING_CHECK", json!({"enabled": true, "interval_seconds": 100}));
    common::assert_code(&e, "E_PRECONDITION_FAILED");
    h.ok("ACK_RECURRING_CHECK", json!({}));
    assert!(h.has_logged("RECURRING_CHECK_ACKED"));
}
