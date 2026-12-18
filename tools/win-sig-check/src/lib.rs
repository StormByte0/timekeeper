//! Windows signature-check harness (see ../gen-win-sig.py).
//!
//! The modules under `gen/` are auto-generated copies of the REAL engine
//! and shell sources with their `cfg(windows)` gates widened to
//! `any(windows, feature = "wincheck")`. With the `wincheck` feature on,
//! cargo check on Linux compiles those blocks against the actual
//! windows-sys 0.62 crate (whose `link!` macros expand to
//! signature-identical extern declarations on non-Windows hosts).
//!
//! This catches the exact bug class of the review (wrong struct names,
//! wrong pointer types, wrong constants) without a Windows toolchain.
//! It does NOT catch link errors (there is nothing to link under check) or
//! runtime behavior — those remain O1 spike items on real hardware.

pub mod mock_win;

#[path = "gen/clocks.rs"]
pub mod clocks;

#[path = "gen/idle.rs"]
pub mod idle;

#[path = "gen/session.rs"]
pub mod session;

#[path = "gen/platform.rs"]
pub mod platform;

/// Compile-time proof that the widened Windows blocks are live under the
/// `wincheck` feature (if a cfg were accidentally off, these paths would not
/// resolve).
#[cfg(feature = "wincheck")]
pub fn windows_paths_are_compiled() {
    let _ = platform::focus_non_activating;
    let _ = platform::apply_non_activating;
    let _ = platform::restore_non_activating;
    let _ = session::is_locked;
    let _ = idle::observed_idle;
    // Trait-method proof: resolves only if the Windows `impl Clocks for
    // RealClocks` was compiled.
    fn _assert_clocks_impl(c: &clocks::RealClocks) -> String {
        use clocks::Clocks;
        c.boot_id()
    }
    let _ = clocks::SimClocks::new;
}
