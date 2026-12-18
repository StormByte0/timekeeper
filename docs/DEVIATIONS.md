# Deviations & Interpretations

Every place this implementation reads TK-DESIGN-001 differently from a
literal reading, with reasoning. Nothing here is silent: if it isn't in this
list, the code follows the spec text. The spec itself invites this (the
brief allows alternative solutions where reasoning is flimsy); each entry
carries a **revisit trigger** like the ADRs do.

Legend: **DEV** = deliberate deviation, **INF** = interpretation of an
underspecified or self-contradictory spec point, **EXT** = extension beyond
the spec's fixed lists.

---

## 1. Heartbeat persists are suppressed while an idle onset is detected (INF)

**Spec reading.** §3.2 says the periodic heartbeat MUST run "while state =
ACTIVE", but the rollback formula
`min(mono_delta_uptime(idle_since), mono_delta_uptime(heartbeat_uptime_mono))`
only rolls back the full pre-threshold idle span (T50: `420 − 300 = 120`;
T56: clamp to "heartbeat delta ~0") **if the heartbeat anchor is at least as
old as the idle onset**. If heartbeats continued during idle, the anchor
would be ≤ 15 s old at the crossing and the formula would roll back almost
nothing — T50's arithmetic becomes impossible.

**Implementation.** `tick_active` skips periodic heartbeat stamps whenever
the idle-anchor quadruple is set (i.e., observed idle ≥ the 5 s debounce).
The heartbeat resumes immediately on sub-threshold return.

**Consequence.** A crash *during* a pre-threshold idle restores
`elapsed_at_heartbeat` from up to `heartbeat_interval + poll_interval`
before the onset; the §11 recovery path (`idle_since = last_heartbeat_ts`)
then measures the claimable span from that slightly earlier anchor. Worst
case is a double-count of ≤ ~20 s *only if* a crash and a subsequent
`CLAIM_IDLE` both occur inside one idle episode — inside the spec's own
"within one heartbeat interval" crash tolerance (T14/T48).

**Revisit trigger.** If dogfooding shows crash-during-idle phantom seconds
matter, stamp a heartbeat *at onset detection* (rolling the ≤ 10 s
detection lag into elapsed) and re-derive the rollback clamp.

---

## 2. Exit heartbeats: every departure from ACTIVE stamps elapsed (DEV)

**Spec reading.** §3.7 lists heartbeat writers as "entry, periodic/QUIT,
rollback" — no stamp on `PAUSE` / `POSTPONE` / `COMPLETE` / `DROP` / `SLEEP`
exits. Literally followed, the persisted `elapsed_seconds` after such a
transition can be up to one heartbeat interval stale, and (worse) the
in-memory `hb_uptime_anchor` re-anchored by an exit stamp while
`elapsed_live()` still reads the *old* checkpoint — undercounting to zero.

**Implementation.** Every transition out of `ACTIVE` stamps a case-2 (Live)
heartbeat first, so persisted elapsed is exact at exit and later reads
(`create_obligation_from_block`, snapshots) cannot under-count. This is a
strict *improvement* on the invariant the spec cares about ("elapsed_live
is a claim about attention") at the cost of one extra write per exit.

**Revisit trigger.** None expected; if write amplification ever shows up in
profiles, batch the stamp with the terminal write (they already share one
transaction).

---

## 3. Postpone/exit order: capture `elapsed_live` before stamping (INF)

**Spec reading.** §6.1 says the postpone computation uses `elapsed_live`;
the ordering relative to the exit stamp is unspecified.

**Implementation.** `postpone()` / `sleep_day()` snapshot `elapsed_live()`
into a local **before** the exit stamp and pass it explicitly to obligation
creation. This is what makes T45 exact (obligation remaining = planned −
elapsed_live at the moment of dispatch, not a stale or zeroed checkpoint).

---

## 4. OS suspend detection via clock divergence instead of OS power events (DEV)

**Spec reading.** §13.2 mandates explicit OS suspend/resume events
(`WM_POWERBROADCAST`, IOKit, logind) rather than "monotonic-clock
assumptions". §2.4/§11 also mandate the uptime/boottime clock *split* —
`QueryUnbiasedInterruptTime` vs `QueryInterruptTime`, `CLOCK_MONOTONIC` vs
`CLOCK_BOOTTIME`, `mach_absolute_time` vs `mach_continuous_time`.

**Implementation.** The engine detects suspend by watching
`boottime − uptime`, which grows by *exactly* the suspended duration on
every one of those platforms — the same clock identity the spec itself
relies on for recovery. When the divergence grows mid-run, the engine runs
the full §4.2 suspend rows (rollback-or-fresh-anchor, `SYSTEM_SUSPENDED` +
`SYSTEM_RESUMED` events, `PENDING_REENTRY` routing, pending-prompt
auto-dispose first). Rationale: the clock pair is *already* trusted for the
hardest suspend case (crash recovery, §11); an event bus (logind via D-Bus,
Windows message subclassing) adds three platform integrations and a
latency/classification surface to gain information the clocks provide
exactly. The shell *may* still forward real power events later — the seam
is `Engine::tick`'s divergence check, which is idempotent.

**Consequence.** Suspend is observed at the first tick *after* resume rather
than at suspend time; the suspend start is reconstructed as
`resume − divergence`, which is exact. Multiple suspends between ticks
collapse into one absence of the summed duration (bounded by the 1 s tick).

**Revisit trigger.** O1: if `QueryUnbiasedInterruptTime`/`QueryInterruptTime`
divergence misbehaves across S3/Modern Standby on real hardware, switch to
power events per the spec's preference (the §4.2 rows stay identical).

---

## 5. `E_INVALID_PAYLOAD` and `E_STORAGE` error codes (EXT)

The spec's §10.4 list covers product-level failures. The engine adds:

* `E_INVALID_PAYLOAD` — intent payload not parseable into its typed shape;
* `E_STORAGE` — SQLite failures, surfaced as `ERROR` events per §13.11.

Both are stable codes documented in docs/IPC.md. Malformed *values* that
have a spec'd code keep their spec'd code (e.g. out-of-range snooze is
`E_PRECONDITION_FAILED`).

---

## 6. Recovery clears an outstanding ping without `PING_RESPONDED` (INF)

**Spec reading.** §11 routes recovered `ACTIVE` blocks into
`PENDING_REENTRY`/`PAUSED`; §3.2 requires `ping_outstanding` false unless
state = ACTIVE. §11 does not define an event for the implied ping
cancellation.

**Implementation.** Recovery sets the flag false silently (no
`PING_RESPONDED` — nothing responded) and keeps the log honest: no
double-ping (T13-adjacent), no fabricated dispositions. The retained
deadline survives and is honored by the §4.3 rescheduling rules after the
user claims/keeps.

**Revisit trigger.** If the history view ever wants to distinguish
"cleared by recovery" pings, emit `PING_RESPONDED(auto = true,
disposition = "recovery")` here.

---

## 7. Dedup window is 1 hour, not exactly 60 s (INF)

§10 requires a window of "at least 60 seconds". The persisted `intent_dedup`
table prunes rows older than 1 h; replays inside that window return
`E_IDEMPOTENT_REPLAY` (success-equivalent). Longer windows only make
retried intents safer; pruning bounds growth.

---

## 8. `SCHEDULE_OBLIGATION` checks slot occupancy before existence (INF)

§13.9 wants "schedule while another block is active" rejected with
`E_PRECONDITION_FAILED`; the §14.2 matrix repeats this for every
block-occupied column regardless of the referenced obligation's validity.
The handler therefore checks slot occupancy first, then existence
(`E_NOT_FOUND`), then state, then the triage gate.

---

## 9. Triage deferral state is persisted on the `day` row (EXT)

§3.1's `day` table lists five fields; the §6.8 deferral semantics ("once per
Day", reopen on timer/window-open) require deferral state to survive
restarts. Added columns: `triage_deferred_at`, `triage_deferred` (schema
v1). This is a data-model extension, not a behavior change.

---

## 10. `SET_SETTING(quiet_mode)` emits `QUIET_MODE_CHANGED` too (INF)

The spec exposes both `SET_QUIET_MODE` (§10.1) and the `quiet_mode` settings
key (§3.5). Writing the key through `SET_SETTING` runs the full §5.5 side
effects (ping cleanup / grace re-anchor) and emits `QUIET_MODE_CHANGED`
*plus* `SETTINGS_CHANGED`, so surfaces cannot observe a difference between
the two paths.

---

## 11. Planned-seconds lower bound in the schema is 30, not 60 (INF)

§3.2 says `planned_seconds ≥ 60` for blocks, but `SCHEDULE_OBLIGATION`
legitimately creates blocks from obligations shrunk to
`min(min_chunk, current)` where `min_chunk` may be as low as 30 (§3.5).
The SQLite CHECK uses ≥ 30; `CREATE_BLOCK` enforces ≥ 60 at the intent
layer. Same reasoning as §6.5's shrink floor.

---

## 12. Recurring-check notice is an in-memory flag (INF)

`RECURRING_CHECK_DUE` fires at most once per due period ("no stacking",
§3.6); the pending-notice state lives in memory. A crash forgets it and the
next tick re-emits — still one pending notice, so the observable contract
holds. `ACK_RECURRING_CHECK` advances `next_due_at` in the store.

---

## 13. Ping-timeout `PING_RESPONDED` disposition token (EXT)

§4.2's ping-timeout row resolves to auto-snooze with
`PING_RESPONDED (auto = true)`. The payload uses the disposition string
`"auto_snooze"` (not one of the §4.2 user dispositions) so the history view
can distinguish automatic from manual resolution.

---

## 14. Autopause from `PENDING_REENTRY` is anchor-based, not observation-gated (INF)

**Spec reading.** §4.2's autopause row is triggered by idle time; §13.2
notes OS idle counters may behave differently across platforms around
suspend.

**Implementation.** The still-absent autopause check in
`tick_pending_reentry` evaluates the *boottime anchor*, independent of the
current `observed_idle`. This matters exactly when an OS suspend happened
during the absence: X11-style counters freeze during suspend while the
boottime anchor keeps counting. The spec's own recovery path (§11) already
uses the anchor for the same decision, so this keeps live behavior and
recovery behavior identical.

---

## 15. Shell: hotkey polling latency ≤ 1 s (DEV, shell-level)

The shell polls `GlobalHotKeyEvent` on the 1 Hz tick thread instead of a
dedicated listener. §5.2 sets no latency requirement; pre-warnings provide
the rhythm. O1 follow-up: dedicated channel listener with sub-100 ms
latency if dogfooding wants snappier chords.

---

## 16. `SHOW_SURFACE` / `HIDE_SURFACE` are engine no-op acks (INF)

The engine owns no window handles (by design — it is UI-free), so surface
visibility is handled by the shell directly (`show_surface`/`hide_surface`
tauri commands). The intents remain valid engine inputs (§10.1) and return
an ack, keeping the IPC contract uniform. See docs/IPC.md.

---

## 17. Absent T-series tests at engine level

The following spec tests are inherently shell/OS-level and are NOT engine
tests (they are tracked in docs/O1_SPIKE.md instead): T6/T7 (surface focus
behavior), T40 (single-instance guard), and the memory targets (AC #12).
Everything else in T1–T56 that the engine can express has an engine test —
see docs/TESTING.md for the full mapping.

---

## 18. Windows interrupt-time pair resolved via `GetProcAddress`, not mincore (DEV, shell/engine v0.1.1)

**Spec reading.** §2.4 names `QueryUnbiasedInterruptTime` (uptime) and
`QueryInterruptTime` (boottime) but is silent on linkage. The first
implementation declared both against kernel32; `QueryInterruptTime` lives in
kernelbase.dll (import lib mincore), producing LNK2019 on every MSVC build
(found in the external review).

**Implementation.** Both functions are resolved once at runtime through
kernel32's `GetModuleHandleA`/`GetProcAddress` — no import lib dependency at
all, identical under MSVC and mingw. A missing export (pre-Win7/8, below the
WebView2 floor) degrades `boottime = uptime`, i.e. the documented
"suspend detection unavailable" mode used by the generic fallback; no clock
is fabricated from APIs with unverifiable suspend semantics.

**Revisit trigger.** O1 hardware spike still owns behavioral verification
(S3 / Modern Standby divergence); if it misbehaves, switch the resolution to
static mincore imports or OS power events per deviation #4.

---

## 19. Session-lock probe is Windows-only in v1 (INF, shell v0.1.1)

§9.3/§13.4 require a notification fallback when the session is locked. The
shell probes on Windows via `OpenInputDesktop(0, false, DESKTOP_READOBJECTS)`:
a null handle means the caller cannot see the active input desktop — on
default ACLs that is exactly the secure (Winlogon) lock desktop, and briefly
a UAC elevation prompt (an acceptable false positive: the user cannot reach
our surface then either). macOS/Linux return "not locked" in v1 and rely on
the `w.show()` failure path plus the 1 Hz re-attempt; a logind
`Lock/Unlock` D-Bus subscription is the O2 follow-up.

---

## 20. §9.3 fallback ships the passive form; interactive toast actions deferred (DEV, shell v0.1.1)

**Spec reading.** §9.3 prefers actionable notification buttons
(`registerActionTypes` + `onAction`) in packaged builds and explicitly allows
the degraded passive form otherwise.

**Implementation.** The Rust path fires the passive notification (title +
body) and re-attempts the check-in surface at 1 Hz while the prompt is still
outstanding (≤ 2 s after unlock). Interactive action types require the
plugin's JS surface in a packaged build to be testable; v1 ships the
spec-sanctioned degraded form on every platform instead of dead untested
code.

**Revisit trigger.** First packaged Windows build (MSIX/NSIS): register the
action types and wire `onAction` to the same intents the check-in buttons
dispatch, then keep the passive path as the unlock-less fallback.

---

## 21. "Main window webview unloads on close" = full window destroy + recreate (INF, shell v0.1.1)

**Spec reading.** §2.1 / AC #11–12 say the main window's *webview* unloads
on close while the engine stays tray-resident, with a ≤ 25 MB engine-only
budget. Tauri v2 has no webview-only unload for a `WebviewWindow` whose
window must remain shellable, and a hidden window keeps WebView2 helpers
alive.

**Implementation.** `CloseRequested` prevents the close and destroys the
whole window (webview included — this is what releases the WebView2 helper
processes). The next user-initiated open (tray, second launch, hotkey paths)
re-creates the window from `WebviewWindowBuilder` with the tauri.conf.json
geometry. `RunEvent::ExitRequested` fires when the last window closes; it is
prevented (code `None`) so the engine stays resident, while the tray's
`Quit` (`AppHandle::exit`, code `Some`) still terminates.

**Consequence.** First re-open pays a one-time webview construction cost
(~300–800 ms); the §6.8 triage-reopen hook runs before the window is shown
either way.

---

## 22. Monitor re-anchor is poll-based, not display-event-driven (INF, shell v0.1.1)

§13.12 requires pill/check-in repositioning within 2 s of a display
change. The shell checks, once per 1 Hz tick, whether each surface's
top-left corner lies inside any connected monitor's bounds and otherwise
moves it to the monitor at the origin (primary on Windows/macOS/X11) or the
first live one, top-right anchored. Windows already moves orphaned windows
to the primary itself, so the poll is a cross-platform safety net that also
covers Wayland unplug; worst-case reaction is 1 s, inside the 2 s bound
without a per-OS display-event bus (Win32 `WM_DISPLAYCHANGE`, XRandR
events, Wayland output events) that would add three platform integrations
for the same observable behavior.

**Revisit trigger.** If the 1 s worst case ever matters (projector
plug-ins during a ping), subscribe to the platform display events and call
the same `ensure_surfaces_on_live_monitors` from them.

---

## 23. Settings UI mirrors engine clamps; hotkeys are typed chord strings (INF, shell v0.1.1)

The main window's settings schema previously allowed values the engine
rejects (`max_floating` up to 30 vs the engine's 1–10; snooze up to 3600 vs
60–1800; `idle_autopause` as a boolean vs a 120–7200 s threshold). All
ranges now mirror `Settings::set_key` exactly so the UI cannot produce a
`SET_SETTING` failure it could have prevented. Hotkey fields are plain text
inputs holding full chord strings (`Ctrl+Shift+Alt+Space`), matching the
engine's stored format and the shell's chord parser; re-registration of
changed chords still requires an app restart (documented in the shell
README).

---

## 24. Windows-only code is signature-verified, not hardware-verified (INF, v0.1.1)

The dev environment for this round had no Windows toolchain, so the
`cfg(windows)` blocks are type-checked by the signature harness shipped
in-repo at [`tools/gen-win-sig.py`](../tools/gen-win-sig.py) +
[`tools/win-sig-check/`](../tools/win-sig-check/): the real sources are
compiled with their `cfg(windows)` gates widened to a cargo feature
against the actual
windows-sys 0.59 crate, whose `link!` macros expand to signature-identical
extern declarations on non-Windows hosts. This proves every struct name,
field, constant and function signature (the exact class the review caught)
but not linking or runtime behavior. The engine's remaining native
references are only kernel32 (`GetModuleHandleA`, `GetProcAddress`) and
ntdll (`NtQuerySystemInformation`) — import libs present in every MSVC and
mingw toolchain.

**Revisit trigger.** First real Windows build (O1 spike) links and runs the
full test suite; remove this entry when that passes.

**Update (v2 round).** The verification bar moved up: the *whole* shell and
engine now `cargo check` against the real `x86_64-pc-windows-gnu` target
with the actual dependency graph (including libsqlite3-sys's bundled C and
tauri-winres), using a user-local `zig cc` cross toolchain with
`x86_64-w64-mingw32-*` shims — no mincore/SDK access needed. This proves
every Rust type in the Windows build path, not just FFI signatures; linking
and runtime remain O1-spike territory (unchanged trigger).

---

# v2 (TK-DESIGN-002) deviations & interpretations

Entries 25–30 record how the combined v1+v2 spec was read for this
implementation. The pre-implementation design decisions themselves live in
`docs/TK-V2-REVIEW.md` (R1–R9, all approved by the spec owner); these
entries cover implementation-level readings made while coding.

## 25. AC #1 restated: "82 tests pass without modification" (INF, v2)

**Spec reading.** TK-DESIGN-002 §5.3 criterion 1 says "All 82 v1 engine
tests continue to pass without modification", but §2.2 deletes the intents
three of them drive and §2.1/§5.1 make two view fields nullable
(compile-breaking ~10 assertions in a typed language).

**Implementation (approved as R1).** All 82 v1 tests still pass; the edits
are *mechanical `Option`-type adaptations only* (e.g.
`assert_eq!(o.remaining_seconds, 400)` → `Some(400)`) plus the deprecated
`SET_RECURRING_CHECK`/`ACK_RECURRING_CHECK` shims preserving the entire v1
§3.6 contract over the migrated row (bounds, event tokens, snapshot view).
Zero behavioral changes were made to any v1 test.

**Revisit trigger.** None — the shims retire with the v1 surfaces
(expected v2.1) and the restated criterion becomes moot.

## 26. `routine_instance` carries three resolved columns (EXT, v2 — R2)

The §1.2 instance table omits `ping_interval_seconds`, `prewarn_seconds`
and `window_remind_minutes`, yet `START_ROUTINE` and the window cue need
them at use time; re-reading the template would let later edits/deletes
retroactively change today's instance. They are resolved (inheriting
`default_ping_interval`/`default_prewarn` when the template is null) and
copied onto the instance at materialization. Column list in §1.2 is
extended accordingly.

## 27. `DELETE_ROUTINE` instance disposition (INF, v2 — R3)

The spec is silent about already-materialized instances on delete.
UPCOMING instances on OPEN days cascade-delete (checklists too);
STARTED/COMPLETED/SKIPPED instances are retained for history with
`template_id = NULL` (`ON DELETE SET NULL` in the schema, plus an explicit
orphan pass in the handler — belt and braces).

## 28. Explicit `SKIP_ROUTINE` queues debt and advances cadence (INF, v2 — R4)

A skip is an *unfinished ending*, so `on_unfinished = QUEUE_DEBT` converts
the instance into a FLOATING/PARKED obligation exactly like the SLEEP
cleanup does (postpone_count 0, `triaged_day_id` stamped when mid-day — it
must not re-close the gate). Skipping also advances `FROM_COMPLETION`
cadence (`local_today + interval_days`) so consciously skipped chores stop
nagging daily; the silent SLEEP cleanup leaves `next_due_date` untouched.

## 29. `quiet_mode` `true → false` re-anchors alerts (DEV, v2 — R5)

The spec only *suppresses* alert firing during quiet mode; taken literally,
N alerts whose due times pass while quiet would emit N simultaneous
`ALERT_DUE` notices the moment quiet ends. On the `true → false` transition
(either intent path) enabled alerts clear `pending_since` and re-anchor
`next_due_at = now + interval` — mirroring the WAKE rule. Implementation
note: the transition detector reads the pre-mutation value
(`apply_quiet_mode(enabled, was_quiet)`), since `SET_SETTING` assigns
`self.settings` before the side effects run.

## 30. Alerts sweep runs after the block state machine; legacy token preserved (INF, v2)

Tick order: triage deferral → suspend divergence → block machine →
routine-window cues → alert sweep. Running alerts after the block machine
means a ping cleared this tick releases held alerts this same tick (≤ 1 s
reaction, T64). The migrated v1 recurring-check row keeps logging
`RECURRING_CHECK_DUE` (never `ALERT_DUE`) so the deprecated shims and any
v1 surface behave identically (R1).
