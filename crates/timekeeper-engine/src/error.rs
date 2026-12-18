//! Engine error model — TK-DESIGN-001 §10.4.
//!
//! Every user-visible failure mode maps to one of the spec's error codes.
//! `E_IDEMPOTENT_REPLAY` is *success-equivalent* (a confirmed no-op) and must
//! never be surfaced to the user as an error (§10.4).
//!
//! `E_INVALID_PAYLOAD` and `E_STORAGE` are engine extensions (the spec's
//! list covers product-level failures only) — recorded in
//! `docs/DEVIATIONS.md`.

use serde::Serialize;
use thiserror::Error;

/// All errors the engine can return to a surface.
#[derive(Debug, Clone, Error, Serialize)]
pub enum EngineError {
    /// `E_IDEMPOTENT_REPLAY` — the intent was already applied within the
    /// dedup window. Surfaces MUST treat this as success-equivalent.
    #[error("E_IDEMPOTENT_REPLAY: intent already applied within the dedup window")]
    IdempotentReplay,

    /// `E_INVALID_STATE` — the intent is invalid for the current block state
    /// (see the exhaustive state × intent matrix in spec §14.2).
    #[error("E_INVALID_STATE: {detail}")]
    InvalidState { detail: String },

    /// `E_PRECONDITION_FAILED` — a structural precondition failed (day not
    /// open, a block already occupies the single slot, value out of range, …).
    #[error("E_PRECONDITION_FAILED: {detail}")]
    PreconditionFailed { detail: String },

    /// `E_NOT_FOUND` — referenced entity does not exist.
    #[error("E_NOT_FOUND: {detail}")]
    NotFound { detail: String },

    /// `E_TRIAGE_REQUIRED` — day-start triage is open and must be completed
    /// (or deferred once) before this intent (§6.8).
    #[error("E_TRIAGE_REQUIRED: {detail}")]
    TriageRequired { detail: String },

    /// `E_TRIAGE_DEFERRED_LIMIT` — the single daily triage deferral is spent.
    #[error("E_TRIAGE_DEFERRED_LIMIT: triage was already deferred once this day")]
    TriageDeferredLimit,

    /// `E_CAP_REACHED` — the floating obligation queue is at `max_floating`.
    #[error("E_CAP_REACHED: {detail}")]
    CapReached { detail: String },

    /// `E_IDLE_NOT_CLAIMABLE` — the recorded idle span exceeds
    /// `idle_autopause`, or no return prompt is pending.
    #[error("E_IDLE_NOT_CLAIMABLE: {detail}")]
    IdleNotClaimable { detail: String },

    /// `E_INVALID_SETTING` — a settings value failed range or
    /// cross-validation (§3.5).
    #[error("E_INVALID_SETTING: {detail}")]
    InvalidSetting { detail: String },

    /// `E_HOTKEY_CONFLICT` — hotkey bindings collide with each other.
    #[error("E_HOTKEY_CONFLICT: {detail}")]
    HotkeyConflict { detail: String },

    /// `E_INVALID_PAYLOAD` *(engine extension)* — the intent payload could
    /// not be parsed into the expected shape.
    #[error("E_INVALID_PAYLOAD: {detail}")]
    InvalidPayload { detail: String },

    /// `E_STORAGE` *(engine extension)* — SQLite write/read failure. The
    /// engine surfaces these as `ERROR` events too (spec §13.11) rather than
    /// silently losing data.
    #[error("E_STORAGE: {detail}")]
    Storage { detail: String },

    /// `E_INTERNAL` *(engine extension)* — invariant violation; a bug, not a
    /// user condition.
    #[error("E_INTERNAL: {detail}")]
    Internal { detail: String },
}

impl EngineError {
    /// Stable error code string (the `E_*` token).
    pub fn code(&self) -> &'static str {
        match self {
            EngineError::IdempotentReplay => "E_IDEMPOTENT_REPLAY",
            EngineError::InvalidState { .. } => "E_INVALID_STATE",
            EngineError::PreconditionFailed { .. } => "E_PRECONDITION_FAILED",
            EngineError::NotFound { .. } => "E_NOT_FOUND",
            EngineError::TriageRequired { .. } => "E_TRIAGE_REQUIRED",
            EngineError::TriageDeferredLimit => "E_TRIAGE_DEFERRED_LIMIT",
            EngineError::CapReached { .. } => "E_CAP_REACHED",
            EngineError::IdleNotClaimable { .. } => "E_IDLE_NOT_CLAIMABLE",
            EngineError::InvalidSetting { .. } => "E_INVALID_SETTING",
            EngineError::HotkeyConflict { .. } => "E_HOTKEY_CONFLICT",
            EngineError::InvalidPayload { .. } => "E_INVALID_PAYLOAD",
            EngineError::Storage { .. } => "E_STORAGE",
            EngineError::Internal { .. } => "E_INTERNAL",
        }
    }

    /// True when the error is success-equivalent for surfaces (§10.4).
    pub fn is_success_equivalent(&self) -> bool {
        matches!(self, EngineError::IdempotentReplay)
    }
}

/// Convenience constructors keep call sites terse and consistent.
pub fn invalid_state(detail: impl Into<String>) -> EngineError {
    EngineError::InvalidState {
        detail: detail.into(),
    }
}

pub fn precondition_failed(detail: impl Into<String>) -> EngineError {
    EngineError::PreconditionFailed {
        detail: detail.into(),
    }
}

pub fn not_found(detail: impl Into<String>) -> EngineError {
    EngineError::NotFound {
        detail: detail.into(),
    }
}

pub fn triage_required(detail: impl Into<String>) -> EngineError {
    EngineError::TriageRequired {
        detail: detail.into(),
    }
}

pub fn cap_reached(detail: impl Into<String>) -> EngineError {
    EngineError::CapReached {
        detail: detail.into(),
    }
}

pub fn idle_not_claimable(detail: impl Into<String>) -> EngineError {
    EngineError::IdleNotClaimable {
        detail: detail.into(),
    }
}

pub fn invalid_setting(detail: impl Into<String>) -> EngineError {
    EngineError::InvalidSetting {
        detail: detail.into(),
    }
}

pub fn hotkey_conflict(detail: impl Into<String>) -> EngineError {
    EngineError::HotkeyConflict {
        detail: detail.into(),
    }
}

pub fn invalid_payload(detail: impl Into<String>) -> EngineError {
    EngineError::InvalidPayload {
        detail: detail.into(),
    }
}

pub fn storage(detail: impl Into<String>) -> EngineError {
    EngineError::Storage {
        detail: detail.into(),
    }
}

pub fn internal(detail: impl Into<String>) -> EngineError {
    EngineError::Internal {
        detail: detail.into(),
    }
}

/// Convert `rusqlite::Error` into the engine's storage error.
pub fn from_rusqlite(e: rusqlite::Error) -> EngineError {
    storage(format!("sqlite: {e}"))
}

impl From<rusqlite::Error> for EngineError {
    fn from(e: rusqlite::Error) -> Self {
        from_rusqlite(e)
    }
}

pub type EngineResult<T> = Result<T, EngineError>;
