//! # timekeeper-engine
//!
//! Core engine for **Timekeeper**, a local, desktop-resident timekeeper for
//! ADHD-friendly timekeeping, implemented against design spec
//! **TK-DESIGN-001 v1.5.4** + the v2 expansion **TK-DESIGN-002 v2.0** and
//! the rationale record TK-DECISIONS-001 (all under `docs/spec/`).
//!
//! The engine is deliberately **UI-free and shell-free**:
//!
//! * it owns the rolling `day` lifecycle, the single active `block` state
//!   machine (§4), ping/pre-warning scheduling (§5), the capped obligation
//!   queue (§6), idle detection semantics (§8) and crash recovery (§11);
//! * it is the **sole writer** to SQLite (ADR-004): surfaces dispatch
//!   idempotent, versioned intents and consume state events;
//! * it never touches a window, tray, hotkey or OS GUI API — that is the
//!   shell crate (`apps/timekeeper-shell`) and the OS-integration layer.
//!
//! Two clock abstractions (§2.4) are central:
//! * **uptime monotonic** — excludes OS suspend; drives live `elapsed_live`
//!   accumulation and rollback deltas;
//! * **boottime monotonic** — includes OS suspend; drives idle spans, ping
//!   deadlines and crash-recovery downtime.
//!
//! Deviations from the spec (with reasoning) are recorded in
//! `docs/DEVIATIONS.md`; nothing in this crate contradicts the spec silently.
//!
//! ## Feature: `dev-bounds-bypass`
//! §5.3 permits a developer/test build flag that relaxes ping-interval bounds.
//! The feature is refused in release builds by a `compile_error!` below, per
//! the spec's "MUST NOT be enabled in release builds".

pub mod api;
pub mod clocks;
pub mod engine;
pub mod error;
pub mod model;
pub mod settings;
pub mod store;

pub use api::{HistoryPage, HistoryQuery, IntentEnvelope, StateSnapshot, SurfaceEvent};
pub use clocks::{Clocks, RealClocks, SimClocks};
pub use engine::Engine;
pub use error::EngineError;
pub use model::{
    AnchorBasis, Block, BlockState, CadenceMode, ChecklistItem, ChecklistParent, ChecklistScope,
    Day, DayStatus, DurationMode, EventRow, InstanceState, Obligation, ObligationState,
    OnUnfinished, PeriodicAlert, RoutineInstance, RoutineKind, RoutineTemplate,
};
pub use settings::Settings;
pub use store::Store;

/// Compile-time guard: the §5.3 developer/test bounds bypass MUST NOT reach
/// release builds. Kept honest at compile time rather than by convention.
#[cfg(all(feature = "dev-bounds-bypass", not(debug_assertions)))]
compile_error!(
    "feature `dev-bounds-bypass` MUST NOT be enabled in release builds (TK-DESIGN-001 §5.3)"
);
