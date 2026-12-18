# Design Rationale & Decision Record — *Timekeeper*

**Doc ID:** TK-DECISIONS-001
**Status:** Draft v1.5.4 (Final — Ready for O1 Spike)
**Companion to:** TK-DESIGN-001 (Design Specification)
**Purpose:** Record why the spec says what it says, what evidence supports each requirement, what was considered and rejected, and where the evidence is weak enough that the decision should be revisited.

---

## 0. How to read this document

This document is **non-normative**. It does not create requirements. It explains the ones in TK-DESIGN-001.

Each decision is recorded as an **ADR** (Architecture/Design Decision Record) with: Context → Options → Decision → Consequences → Revisit trigger.

**Evidence confidence labels** used throughout:

| Label | Meaning |
|---|---|
| **E1** | Established in multiple peer-reviewed studies or systematic reviews; safe to build on. |
| **E2** | Supported by at least one peer-reviewed study or review; directionally reliable, effect size uncertain. |
| **E3** | Supported by clinical guidance, qualitative HCI research, or practitioner consensus; plausible but not firmly quantified. |
| **E4** | Design inference from E1–E3 evidence, or from lived-experience accounts. Not independently validated. |
| **U** | Unverified claim carried over from the prior research pass; **must be checked against primary sources before external publication**. |

**Important honesty note:** The research pass that preceded this spec produced several specific quantitative claims (effect sizes, prevalence percentages, melatonin-onset delays). Those claims are carried forward here with a **U** label where the primary source has not been re-verified. The design decisions they support are also supported by the more general finding, so a correction to a specific number should not invalidate the decision — but the number itself should not be quoted publicly until verified.

---

## 1. Design principles (the derived axioms)

These are the compressed statements from which the spec's requirements follow. They are not research findings; they are **design positions** derived from research findings.

| ID | Principle | Primary evidence |
|---|---|---|
| **P1** | The future has weak pull. The app must make time and obligations **present-tense and perceptible**, not merely recorded. | E1/E2 |
| **P2** | The day is biological, not calendrical. A day is delimited by wake and sleep, not midnight. | E2/E3 |
| **P3** | The body does not reliably report itself. Maintenance prompts must be **time-based**, not need-based. | E2/E3 |
| **P4** | Energy is not constant. A block must model **capacity**, not just duration. | E2/E3 |
| **P5** | Interruption is not free. A ping has a **cost**; the design target is a cue that registers without triggering a crash. | E2/E3 |
| **P6** | Shame is a churn mechanism. The app must never frame a missed block as a failure. | E3/E4 |
| **P7** | The user overrides the system. The app suggests; the user decides. No silent auto-scheduling. | E3 |
| **P8** | Local-first is the default. Sync is a feature, not a foundation. | Design position |

---

## 2. Research mapping

This table maps each substantive requirement in TK-DESIGN-001 to the evidence behind it. "Spec ref" points to the section of the design spec.

### 2.1 Time perception and time blindness

| Claim | Confidence | Spec ref | Design consequence |
|---|---|---|---|
| Time perception is measurably impaired in ADHD across estimation, reproduction, production, and discrimination tasks; meta-analytic effect sizes are moderate-to-large. | **E1** (direction); **U** (specific effect size quoted in prior pass) | §5.4, §9.2 | Time must be **visibly tracked in the present**. Hence the pill, the count-up timer, the elapsed display. |
| The deficit is not a failure to *know* the future but a failure for the future to *compete* with the present. | **E2/E3** | §5.1, §6.4 | Reminders that deliver information are insufficient. The app must deliver **salient, present-tense pull**. This is why obligations are visible as a queue rather than a calendar entry. |
| Visual timers and external cues outperform internal estimation. | **E2/E3** | §5.4, §9.2 | Count-up display, always-on-top pill, tray state. |
| Counting down creates timer anxiety; counting up supports time perception without a "cliff." | **E3** (HCI qualitative) | §5.4 | **Count-up is normative in the spec; countdown is prohibited.** See ADR-005. |

### 2.2 Sleep and circadian timing

| Claim | Confidence | Spec ref | Design consequence |
|---|---|---|---|
| Sleep and circadian disruption is close to a core ADHD phenotype, not a comorbidity; delayed sleep-wake timing is common. | **E1** (association); **U** (specific prevalence figures) | §7 | The day is **rolling and wake-anchored**. Midnight is not a boundary. See ADR-012. |
| Circadian phase can be advanced behaviorally (light, fixed wake times) and phase advancement correlates with symptom improvement. | **E2** | *Out of scope v1* | Circadian support is deferred. It is a real intervention area but not part of the timekeeper's core loop. See Decisions §4.11. |
| Sleep phase is individual and may drift; a fixed schedule assumption will be wrong for a large fraction of users. | **E2/E3** | §7.1, §7.3 | Wake and sleep are **explicit user intents**, never inferred with high confidence. |
| Scheduling obligations during inferred sleep is actively harmful. | **E4** (inference) | §6.4, §7.1 | The app **never auto-schedules** obligations. This is doubly justified: sleep variability makes it unsafe, and P7 says the user decides anyway. |

### 2.3 Interoception and body-signal blindness

| Claim | Confidence | Spec ref | Design consequence |
|---|---|---|---|
| Interoceptive accuracy is reduced in ADHD; recognizing hunger, thirst, fatigue, and bathroom need is affected. | **E1/E2** | §3.6 (optional) | Maintenance prompts are **time-based**, not need-based. The app cannot wait for felt need. See Decisions §4.10. |
| Time-based prompts can substitute for felt need ("lunch at 1pm" works even when hunger does not arrive). | **E3** (clinical guidance) | §3.6 | Optional recurring check module exists for this, but is **deliberately minimal in v1** (one check only). See Decisions §4.12. |
| Body signals may be faint, delayed, absent, or overwhelming depending on person and moment. | **E2/E3** | §4.2, §9.3 | Every disposition surface must offer **"not sure" / snooze** as a valid answer. No forced self-report of internal state. |
| Alexithymia is elevated in ADHD populations. | **E2** | *Out of scope v1* | The app must not depend on the user accurately labeling internal states. Pattern-inference features that require reliable self-report are **deferred**. See Decisions §4.13–§4.14. |

### 2.4 Energy and motivation

| Claim | Confidence | Spec ref | Design consequence |
|---|---|---|---|
| Motivation in ADHD is better modeled as dopaminergic dysregulation (reduced tonic, exaggerated phasic) than as a trait deficit. | **E1/E2** | §4, §6 | Effort fails to **launch**, **surge**, or **decay** — so block completion must be possible partially. |
| Arousal–performance relationship is non-monotonic; the "optimal zone" shifts. | **E2** (Yerkes–Dodson general); **E3** (ADHD-specific application) | §6.5 | Shrink is a first-class action, not an error state. A 40-minute obligation can become a 10-minute one without shame. |
| Post-hyperfocus periods are recovery windows, not available capacity. | **E3/E4** | §4.3, §8.3 | `reentry_grace_seconds` suppresses the next ping after resume. The app does not stack the next obligation onto the crash. |
| Capacity is not constant across the day; a time-only scheduler will overbook. | **E2/E3** | *Out of scope v1* | Capacity modeling is deferred. **Shrink** is the v1 substitute for capacity awareness. See Decisions §4.14. |

### 2.5 Hyperfocus and interruption

| Claim | Confidence | Spec ref | Design consequence |
|---|---|---|---|
| Hyperfocus is better understood as a failure of attentional disengagement than as "super concentration." | **E2/E3** | §5.1 | The app's job is **not** to force disengagement. It is to provide a cue that is available when disengagement is chosen. |
| Interrupting a hyperfocus state imposes a real cost — a "transition drop" experienced as fatigue, irritability, or lost momentum. | **E3** (HCI qualitative, lived accounts) | §5.1, §5.2, §4.3 | The ping is **soft by default**. Default disposition is `Still on it`. No hard stop. |
| Users want a warning *before* a timer ends so they can prepare to disengage voluntarily. | **E3** (HCI qualitative) | §5.1, §5.3 | **Pre-warning is a first-class mechanism**, not a nicety. |
| Users want alerts that are obvious but not alarm-like; they do not want to feel they are "doing something bad." | **E3** (HCI qualitative) | §5.2, §9.3 | No warning iconography, no red, no accusatory copy. Check-in surface is neutral. |
| Users want snooze and "finish the current unit, then prompt me again." | **E3** (HCI qualitative) | §4.2, §5.2 | `Snooze` and `Still on it` are distinct dispositions. Both are non-punitive. |
| Users want the timer visible but not in their face, coverable, and non-focus-stealing. | **E3** (HCI qualitative) | §9.2 | The pill is always-on-top but **non-activating**. Opacity is configurable. |
| Short structured work/rest rhythms support sustained focus better than all-or-nothing attention cycles. | **E2/E3** | §5.3, §5.1 | Ping interval is a tunable rhythmic parameter, defaulting to 25 minutes. |

### 2.6 Framing, shame, and abandonment

| Claim | Confidence | Spec ref | Design consequence |
|---|---|---|---|
| Rigid systems increase anxiety and avoidance in ADHD users. | **E3** (HCI qualitative, clinical guidance) | §6.6, §6.7, §6.8 | Drop requires **no confirmation**. No error styling. No streak language. |
| Users want plan negotiation and override, not autonomous enforcement. | **E3** | §6.4 | **No auto-scheduling.** The engine never places an obligation without an explicit user intent. |
| Accumulating an ever-growing backlog is a primary abandonment mechanism in productivity tools. | **E3/E4** (practitioner consensus, lived accounts) | §6.3, §6.8 | The floating queue is **capped** and overflow is **parked**, not surfaced. Daily triage prevents silent accumulation. See ADR-008, ADR-011. |

---

## 3. Architecture decision records

### ADR-001 — Desktop-first, not mobile-first

**Context.** The target user is primarily a PC user whose phone is a secondary device. The spec's core interaction — a persistent, non-focus-stealing, present-tense timer — is easier to satisfy on desktop than on mobile. iOS imposes a hard cap on pending local notifications and restricts background scheduling; desktop does neither.

**Options considered.**
1. iOS-first (Live Activities / Dynamic Island as the persistent timer).
2. Android-first.
3. Cross-platform mobile.
4. Desktop-first.
5. Web/PWA.

**Decision.** Desktop-first. Windows primary, macOS secondary, Linux best-effort.

**Consequences.**
- The persistent timer becomes a **window** (the pill) rather than an OS-managed Live Activity. This removes the iOS notification cap, Focus Mode suppression, and background-scheduling constraints from the design entirely.
- The product becomes hard to dogfood on the device the target user actually carries. Mitigated by the target user being the builder.
- Distribution is direct (no App Store review), with materially lower fees than the 15–30% App Store range.
- A mobile companion remains possible later without changing the engine.

**Revisit trigger.** If dogfooding shows the user is away from the PC during the blocks that matter most, or if more than a handful of prospective users ask for mobile before v1 ships.

---

### ADR-002 — Local-first, no backend

**Context.** v1 must validate a core loop, not an infrastructure. The data is health-adjacent (sleep, energy, focus, eating). A backend introduces auth, sync conflict resolution, privacy liability, and operational cost for zero validation gain.

**Options considered.**
1. Cloud account + sync from day one.
2. Local-first, sync later.
3. Local-first, never sync.
4. Local-first with optional encrypted sync as a paid add-on from day one.

**Decision.** Local-first, no backend in v1. No network access. No telemetry.

**Consequences.**
- Offline operation is guaranteed, not aspirational.
- The privacy story is trivially clean and is a genuine selling point for a health-adjacent ADHD tool.
- Sync becomes a **feature to add when users ask**, not a foundation the app depends on. The obligation ledger is append-only and conflict-tolerant, which is the right shape for a later CRDT or operation-log sync design.
- The cost is that "use it on my laptop and my phone" is not supported in v1.

**Revisit trigger.** Users ask for cross-device access, or the product is validated enough to justify the operational burden.

---

### ADR-003 — Single process with in-process engine, not a standalone daemon

**Context.** The engine must outlive any UI window. Two clean shapes exist: a separate background daemon with a localhost API, or a single process where the engine runs independently of the webviews and the app minimizes to the tray.

**Options considered.**
1. Standalone daemon (Node/Python/Go) + localhost HTTP/WS + any UI.
2. Single process, engine on a background thread, webviews loadable/unloadable, tray-resident.
3. A Windows Service.

**Decision.** Single process with an in-process engine (option 2). The engine remains resident in the tray when all webviews are unloaded.

**Consequences.**
- One installer. No orphaned background processes. No service registration, no elevation prompt, no user confusion about "why is there a server running."
- Engine memory target is ≤ 50 MB with webviews unloaded.
- The daemon/UI separation is preserved *logically* (see ADR-004) without the packaging cost.
- A literal daemon remains a **viable prototyping shape** for week 1, because it is faster to iterate on. It is not the shipping shape.

**Revisit trigger.** A genuinely headless mode is needed (e.g. server deployment, remote UI over LAN), or packaging friction proves higher than expected.

---

### ADR-004 — Engine is sole writer; surfaces send intents

**Context.** If the UI writes directly to SQLite, a ping response and a UI action can race. This is not hypothetical: the most common user action (clicking `Postpone`) coincides with the moment a ping fires.

**Options considered.**
1. Both engine and UI hold a DB handle.
2. Engine is sole writer; UI sends intents over IPC.
3. Engine is sole writer; UI sends intents over localhost HTTP.

**Decision.** Option 2. Engine is the sole writer. Surfaces dispatch versioned, idempotent intents. Engine pushes state events.

**Consequences.**
- The check-in surface and the pill can both dispatch `POSTPONE` without any possibility of a lost update.
- Intent idempotency (`E_IDEMPOTENT_REPLAY`) is required, because a retried IPC call must not double-postpone.
- The IPC contract in spec §10 becomes a hard interface. It is the thing to keep stable.

**Revisit trigger.** A second client (mobile companion, CLI) needs to talk to the engine — at which point localhost HTTP becomes worth the cost.

---

### ADR-005 — Count-up timer, countdown prohibited

**Context.** Countdown timers are the default in almost every productivity app. The HCI evidence on ADHD users reports timer anxiety and a "cliff" effect at expiry. Count-up supports time perception without the end-of-block being an alarm event.

**Options considered.**
1. Countdown only.
2. Count-up only.
3. Both, equal prominence.
4. Count-up primary, remaining time subordinate.

**Decision.** Option 4. The count-up elapsed time is the primary display. Remaining time is shown adjacent and visually subordinate.

**Consequences.**
- The block does not "end" — it accumulates. This is consistent with P1 and with the obligation ledger model, where a block that is not finished becomes remaining minutes rather than a missed deadline.
- Sound or animation on countdown expiry is prohibited.
- Users who want a countdown can read the subordinate remaining display.

**Addendum (v1.1):** `elapsed_seconds` is permitted to exceed `planned_seconds`. Crossing `planned_seconds` emits `OVERTIME_STARTED` once and does not change state. Overtime is displayed without alarm styling. This removes the earlier invariant that clamped elapsed at planned and made the count-up freeze during overtime. Postponing an overtime block resolves to `DROPPED` with zero debt via §6.1.

**Addendum (v1.3.1):** `OVERTIME_STARTED` is emitted once per upward crossing: if an `IDLE_DETECTED` rollback brings `elapsed_seconds` back below `planned_seconds`, `overtime_started` resets to `false` so a genuine re-crossing emits `OVERTIME_STARTED` cleanly.

**Revisit trigger.** Dogfooding shows that elapsed-only displays fail to produce any sense of an upcoming boundary, in which case a pre-warning becomes more prominent rather than the timer becoming a countdown.

---

### ADR-006 — Pre-warning plus soft ping, not hard alarm

**Context.** The naive implementation is a repeating alarm. The evidence says a hard interruption is the failure mode the app is supposed to avoid. Users want to prepare to disengage.

**Options considered.**
1. Alarm only (no pre-warning).
2. Pre-warning only (no ping).
3. Pre-warning, then ping, both soft.
4. Adaptive pre-warning based on observed response latency.

**Decision.** Option 3. Pre-warning is passive and requires no acknowledgement. The ping is the acknowledged cue. Pre-warning lead time is configurable, default 120s.

**Consequences.**
- Two cues per interval. The pre-warning must be cheap enough not to be annoying — it does not steal focus and does not require dismissal.
- The pre-warning is also the mechanism that makes the ping less of a jump. If the user is mid-thought, the pre-warning is the signal to start winding down.
- Option 4 (adaptive) is deferred. See ADR-015.

**Revisit trigger.** Dogfooding shows the pre-warning is being ignored or is itself distracting. In that case, make it a **pill visual state change** rather than a separate cue.

---

### ADR-007 — Check-in dispositions: four options, default `Still on it`

**Context.** A check-in must be answerable with minimal friction and must not force an accurate report of internal state (see §2.3). The default must be the least disruptive action.

**Options considered.**
1. `Yes / No` binary.
2. `Still on it / Postpone` two options.
3. `Still on it / Snooze / Pause / Postpone / Done` — five options.
4. `Still on it / Pause / Postpone / Done` — four options, snooze reachable via a modifier.
5. Energy/state self-report slider.

**Decision.** Option 4 as the primary set, with `Snooze` reachable and `Still on it` bound to Enter.

**Consequences.**
- Default Enter = `Still on it` means an unattended ping resolves itself in the least disruptive way and reschedules.
- `Pause` and `Postpone` are distinct: pause freezes, postpone resolves the block into an obligation. This distinction is the core of the product and must not be blurred in the UI.
- Option 5 is rejected outright: it depends on interoceptive accuracy that the evidence says is unreliable.
- A response timeout is required (spec §4.2) because the user may be away. Timeout auto-snoozes rather than auto-pausing — the least aggressive default.

**Addendum (v1.1):** The `Enter = Still on it` default applies **only when the check-in surface has focus**. Focus is obtained by clicking the surface or by the dedicated focus hotkey. Bare keys are never bound globally. See ADR-021.

**Addendum (v1.3):** Spec §5.2 promotes `Snooze` to a first-class control alongside `Still on it`, `Pause`, `Postpone`, and `Done` (five primary controls), keeping `Enter = Still on it` when focused.

**Revisit trigger.** Dogfooding shows `Pause` is rarely used and is confused with `Postpone`. If so, collapse to three options and make pausing a block state rather than a check-in disposition.

---

### ADR-008 — Floating obligation queue is capped; overflow is parked

**Context.** The obligation ledger is the product's core wedge and also its primary failure mode. An unbounded queue of "you owe 40m laundry, 30m emails, 45m taxes" is executive-function quicksand. Backlog accumulation is a documented abandonment mechanism.

**Options considered.**
1. Unbounded queue.
2. Hard cap — reject new obligations past the cap.
3. Soft cap — overflow is parked and hidden from the primary view.
4. Auto-decay — old obligations expire silently.
5. Auto-schedule — overflow is silently placed into future slots.

**Decision.** Option 3. `max_floating` default 5, configurable 1–10. Overflow is created in state `PARKED` and is not shown in the primary obligation view.

**Consequences.**
- The primary view never shows more than 5 obligations. The user's sense of "what I owe" is bounded.
- Nothing is silently destroyed (rejecting option 4) and nothing is silently scheduled (rejecting option 5), which preserves P7 and user trust.
- Parked items remain reachable via a secondary view and the triage pass, so they are not lost.
- **Hard rejection (option 2) is rejected** because it would make the app feel punitive at the exact moment the user is already struggling.

**Addendum (v1.1):** PARKED obligations are **not** auto-promoted when a FLOATING slot opens. Re-entry into FLOATING is by explicit `PROMOTE_OBLIGATION` only (see ADR-022). The revisit trigger (dogfooding shows parked items are forgotten) remains the signal that this should change.

**Revisit trigger.** Dogfooding shows parked items are effectively forgotten and never resurface usefully. In that case, parking needs a promotion mechanism rather than a secondary view.

---

### ADR-009 — No auto-scheduling of obligations

**Context.** A natural "smart" feature is to find the next free slot and place an obligation there. This is what several competing planners do.

**Options considered.**
1. Auto-schedule into the next free slot.
2. Suggest slots, user confirms.
3. User schedules explicitly; no suggestions in v1.

**Decision.** Option 3 for v1. The engine never places an obligation without an explicit `SCHEDULE_OBLIGATION` intent.

**Consequences.**
- The app cannot create an obligation the user did not agree to at a time the user did not choose. This is the strongest possible version of P7.
- It also sidesteps the sleep-variability problem (§2.2): auto-scheduling would require modeling the wake/sleep window with enough confidence to be safe, and the evidence does not support that confidence.
- Option 2 is a plausible v2: suggestions are fine, silent placement is not.

**Revisit trigger.** Users report that the queue feels inert and they want a "put it somewhere" affordance. Ship suggestions, not auto-placement.

---

### ADR-010 — Drop requires no confirmation

**Context.** Confirmation dialogs are the conventional way to prevent accidental destructive actions. For an ADHD user already prone to avoidance, a "are you sure you want to give up?" dialog at the moment of dropping is a shame event.

**Options considered.**
1. Confirm dialog on drop.
2. No confirmation; undo via the event log / history view.
3. No confirmation, no undo.

**Decision.** Option 2. Drop is immediate and unstyled. The event log retains the dropped obligation's title and remaining time, so it is recoverable in the history view.

**Consequences.**
- Dropping is frictionless, which is what the evidence says it needs to be.
- Accidental drops are recoverable, but recovery is not a modal interruption.
- The history view must show dropped obligations for this to be true. (This is in spec §9.4.)

**Addendum (v1.4):** Spec §9.4's History view is read-only in v1 (no `RESTORE_OBLIGATION` intent). Dropped obligations retain their title and remaining time in the event log so the user can manually re-create them if needed. A one-click restore affordance is deferred to v2 if dogfooding shows accidental drops are common.

**Revisit trigger.** Dogfooding shows accidental drops are common and not being recovered — in which case a brief, non-modal, time-limited undo toast is acceptable, but not a confirm dialog.

---

### ADR-011 — Mandatory triage on wake, with one deferral

**Context.** The cap (ADR-008) prevents the queue from growing unboundedly *during* a day, but obligations still accumulate *across* days. A daily amnesty pass is the mechanism that prevents week-two pile-up.

**Options considered.**
1. No triage — obligations carry over silently.
2. Triage on wake, mandatory.
3. Triage on wake, optional and dismissible.
4. Triage on sleep.
5. Triage weekly.

**Decision.** Option 2 with a single deferral. Triage blocks starting a new block until every open obligation receives `Keep`, `Shrink`, or `Drop`. One deferral is permitted per day (30-minute reminder).

**Consequences.**
- The user cannot start a fresh day while an old backlog is silently sitting there. This is the structural fix for the shame spiral.
- The deferral exists because forced triage at 6 a.m. before coffee is a real friction point. One deferral is the compromise between "must deal with it" and "not right now."
- Triage is a **15-second pass**, not a planning session. Its job is disposition, not scheduling.
- Option 4 (triage on sleep) is rejected: at sleep time the user is depleted, which is the worst moment to ask for triage decisions.

**Revisit trigger.** Dogfooding shows the one-deferral limit is too tight (user always defers and then never triages), too loose (user never actually triages), or causes avoidance (user stops opening the app to dodge the triage gate). Adjust the deferral count or gate strictness, not the daily amnesty mechanism.

---

### ADR-012 — Rolling day; midnight is not a boundary

**Context.** Every mainstream calendar treats midnight as a reset. For a user with a delayed or drifting sleep phase, the natural day runs past midnight. A calendar-midnight reset silently truncates the day the user is actually living.

**Options considered.**
1. Calendar day, midnight reset.
2. Rolling day from an explicit wake event.
3. Rolling day with an automatic inference of wake time.
4. Fixed 24-hour window from first app open.

**Decision.** Option 2. Wake and sleep are explicit user intents. The day is open from `WAKE` until `SLEEP`.

**Consequences.**
- No automatic reset at midnight. The tray displays total elapsed day duration to make long days visible.
- The engine must handle a day that spans 24+ hours without complaint.
- Option 3 (inference) is rejected for v1: sleep-wake inference is unreliable and the cost of being wrong is high (it would trigger triage and day resets at the wrong time).
- Sleep is the point at which an active block is resolved into an obligation — there is no "it just expired" state.

**Revisit trigger.** Users find the manual wake/sleep toggle burdensome and want a heuristic. A heuristic that only *suggests* is acceptable; a heuristic that *decides* is not.

---

### ADR-013 — Idle detection is first-class, with a re-entry state

**Context.** A desktop user walking away from the PC is the most common interruption that is not a deliberate pause. Accruing that time to the block's elapsed counter is wrong; silently pausing is also wrong, because the user may have been working on paper.

**Options considered.**
1. No idle detection.
2. Idle detection, auto-pause silently.
3. Idle detection, auto-pause with a notification.
4. Idle detection into a `PENDING_REENTRY` state that asks the user on return.
5. Idle detection that adds idle time to elapsed.

**Decision.** Option 4. Crossing `idle_threshold` (default 300s) transitions to `PENDING_REENTRY` and suppresses pings. Crossing `idle_autopause` (default 900s) auto-pauses. On return, the user is asked whether to count the idle time as active.

**Consequences.**
- The elapsed counter is a **claim about attention**, not about wall time. Idle handling is what makes that claim honest.
- Suppressing pings during `PENDING_REENTRY` avoids the worst version of the app: pings firing at an empty desk and stacking up.
- Option 5 is rejected because it inflates elapsed and therefore deflates remaining, which would corrupt the obligation ledger's core quantity.
- The `reentry_grace_seconds` window after resume (spec §4.3) exists for the same reason as the pre-warning: do not interrupt immediately after a transition.

**Addendum (v1.1):** The claim condition is `idle_span ≤ idle_autopause`, where `idle_span` is recorded at the moment of return before the idle counter resets. This corrects the v1 condition (`idle ≤ idle_threshold`) which was unreachable by construction, and the v1 wording which evaluated against the live counter.

**Addendum (v1.2):** The idle chain is `ACTIVE → PENDING_REENTRY` at `idle_threshold`, `PENDING_REENTRY → PAUSED (auto_paused)` at `idle_autopause`. Claim condition is `idle_span ≤ idle_autopause` on the recorded span. Crash recovery uses `last_heartbeat_ts`, not `last_event_ts`.

**Addendum (v1.2.1):** `remaining_ping_seconds` is stored on every entry to `PAUSED` (manual `PAUSE`, autopause from `PENDING_REENTRY`, `KEEP_PAUSED` from `PENDING_REENTRY`). `next_ping_at` is retained across `PENDING_REENTRY` so `CLAIM_IDLE` can preserve the remaining interval. This makes `PAUSE` a true freeze of the ping countdown and makes `PENDING_REENTRY` a suspension rather than a reset.

**Addendum (v1.3):** On `IDLE_DETECTED`, `elapsed_seconds` is rolled back by `now − idle_since` atomically with a heartbeat stamp so pre-threshold idle time is neither double-counted on `CLAIM_IDLE` nor retained on `KEEP_PAUSED`. For `KEEP_PAUSED` and `AUTO_PAUSED` from `PENDING_REENTRY`, `remaining_ping_seconds` is computed against `idle_since` (not `now`) so disclaimed idle time does not consume the ping interval. OS suspend-resume also routes through `PENDING_REENTRY` via explicit OS power events rather than firing an immediate ping on lid-open. **Dogfood watch item:** passive attention (reading, watching video, calls) crosses `idle_autopause` with no input and is unclaimable by design; track whether this happens frequently enough to warrant a "passive mode" toggle in v2.

**Addendum (v1.4):** `idle_since` and its in-memory monotonic anchors MUST be cleared whenever observed idle drops below the debounce threshold while `ACTIVE` (preventing stale rollback on a subsequent OS suspend). Because `std::time::Instant` diverges across OS suspend between platforms, §2.4 splits **uptime monotonic** (`QueryUnbiasedInterruptTime` / `CLOCK_MONOTONIC` / `mach_absolute_time`, for `elapsed_live` and live rollback deltas) from **boottime monotonic** (`QueryInterruptTime` / `CLOCK_BOOTTIME` / `mach_continuous_time`, O1-measured across S3/Modern Standby, for `idle_since_mono` and `idle_span` across suspend). Crash recovery emits `IDLE_DETECTED(reason=recovery)` exempt from rollback and initializes `idle_since` + `idle_since_mono` from `last_heartbeat_ts`.

**Revisit trigger.** Idle detection APIs prove unreliable on one target platform, or users report the return prompt is itself annoying. In the latter case, make the return prompt a passive pill state rather than a modal question.

---

### ADR-014 — Append-only event log; no inference in v1

**Context.** The engine already emits events for every state change. That log is a byproduct of the state machine. Turning it into a pattern-detection feature ("you always drift at 3pm") is tempting.

**Options considered.**
1. Event log as an internal diagnostic only.
2. Event log visible in a history view.
3. Event log + pattern-inference features in v1.
4. Event log + an LLM-based coach in v1.

**Decision.** Option 2 for v1. The log is a first-class, visible artifact (history view) but the app performs **no inference** over it in v1.

**Consequences.**
- The log exists to make the app's behavior debuggable and to make later inference possible without a migration.
- Inference (option 3) depends on reliable self-report, which the interoception evidence says is not available. It is deferred until there is real data.
- The LLM coach (option 4) is rejected for v1 on the same grounds as ADR-002: it would require a network dependency, a privacy story, and a validation story that v1 does not have.

**Revisit trigger.** After 3–4 weeks of dogfooding data, the log can be inspected manually. If a pattern is obvious to a human reading it, it is a candidate for a suggestion — not for an automatic behavior change.

---

### ADR-015 — No adaptive ping interval in v1

**Context.** A plausible feature is adapting the ping interval to the user's observed response latency and drift patterns.

**Options considered.**
1. Fixed global interval.
2. Fixed per-block interval, default from global.
3. Adaptive interval learned from responses.

**Decision.** Option 2. Per-block interval, user-set, with a global default.

**Consequences.**
- The ping cadence is predictable, which matters for the pre-warning mechanism to feel like a rhythm rather than a surprise.
- Adaptive intervals (option 3) are a v2 feature and require the event log from ADR-014 to exist for long enough to learn from.
- The interval bounds (300–7200s) exist so a user can tune the rhythm empirically during dogfooding without the app making that decision for them.

**Revisit trigger.** The event log shows a consistent relationship between interval length and response latency across blocks. That would justify a *suggestion*, not an automatic change.

---

### ADR-016 — Tauri over Electron

**Context.** The desktop shell must host a web UI, run an engine, and stay resident in the tray with low resource use.

**Options considered.**
1. Electron.
2. Tauri.
3. Native (WinUI / SwiftUI / GTK).

**Decision.** Tauri. Electron is an acceptable fallback if the implementer wants to avoid Rust entirely.

**Consequences.**
- Tauri's Rust shell is a natural home for the engine's timer loop and SQLite access, and the tray + always-on-top pill are supported natively.
- Resident memory with webviews unloaded is expected to be well under the ≤ 50 MB target; Electron would put that target at risk.
- Tauri requires the implementer to touch Rust or use the JS-side plugin ecosystem. This is a real cost and the reason Electron is a fallback rather than rejected outright.
- Native (option 3) is rejected because the UI iteration speed is much worse and the webview reuse is worth more than the last few MB.

**Revisit trigger.** Rust friction blocks progress on the engine for more than a week, or the Tauri tray/window APIs turn out not to support the non-activating pill on the primary platform.

---

### ADR-017 — Recurring maintenance module is minimal in v1

**Context.** The research supports time-based prompts for food, water, medication, and movement. The temptation is a full physiological maintenance layer with per-domain cadences.

**Options considered.**
1. No maintenance prompts in v1.
2. One optional recurring check (single label, single interval).
3. Per-domain recurring checks (water, food, meds, movement, bathroom).
4. Full maintenance layer with logging and pattern tracking.

**Decision.** Option 2. At most one recurring check instance in v1, behind a setting, disabled by default.

**Consequences.**
- The v1 product is a **timekeeper**, not a wellness OS. Adding a maintenance layer would make the check-in surface carry two different kinds of prompt (block ping vs. maintenance) and complicate the disposition model.
- One instance is enough to test whether maintenance prompts are useful to the target user without committing to a subsystem.
- The sleep anchor already provides a natural place to hang a single daily check if the user wants one.
- Options 3 and 4 are deferred. They belong to a later layer, and the pattern-tracking part (option 4) depends on ADR-014's event log being mature.

**Addendum (v1.3.1):** Spec §3.6 resolves the two-prompt-kinds concern by rendering the optional recurring check as a passive pill/tray notice that waits until any outstanding block ping clears, advances `next_due_at` on `ACK_RECURRING_CHECK`, and never stacks missed notices.

**Revisit trigger.** Dogfooding shows the single check is used daily and the user wants a second one. Then it becomes a first-class module with its own cadence, not a stretched version of the single instance.

---

### ADR-018 — No network access and no telemetry in v1

**Context.** Standard practice is to include at least crash reporting and basic analytics. For an app handling sleep, focus, and eating data for an ADHD user, the privacy cost is disproportionate to the validation value.

**Options considered.**
1. Crash reporting + analytics from day one.
2. Crash reporting only, opt-in.
3. No network at all.
4. Network only for update checks.

**Decision.** Option 3 for v1, with option 4 as a possible addition once distribution exists.

**Consequences.**
- The privacy label is clean, and the app can be described truthfully as fully offline.
- Bugs are diagnosed from the local event log and user reports, not from dashboards. This is a real cost and the event log (ADR-014) is what pays it.
- The absence of a network dependency is also an architectural simplification: there is no auth, no token refresh, no server-side failure mode.

**Revisit trigger.** Bug reports cannot be diagnosed from the event log, or distribution requires an update mechanism.

---

### ADR-019 — Pill is always-on-top and non-activating

**Context.** The persistent timer is the app's main answer to time blindness (P1). If it steals focus, it becomes the interruption it was built to avoid.

**Options considered.**
1. A normal window that stays behind other windows.
2. An always-on-top window that takes focus when shown.
3. An always-on-top, borderless, non-activating window with explicit-focus controls.
4. A system tray tooltip / badge only.

**Decision.** Option 3. The pill is always-on-top, borderless, draggable, and does not take keyboard focus on appearance. Controls require an explicit click or a hotkey.

**Consequences.**
- The pill solves the present-tense visibility problem without creating a ping. It is a **state display**, not a cue.
- Opacity is configurable so the user can make it nearly invisible in a shared screen or screen recording.
- The pill is where the pre-warning can be rendered as a visual state change rather than a separate cue (see ADR-006 revisit trigger).
- Option 4 is rejected: a tray badge is not present-tense enough to serve P1.

**Addendum (v1.2 / v1.5.4):** Pill and check-in surfaces use Tauri v2 `WebviewWindow` (**Option A**) with thin OS non-activating window-style hooks (`WS_EX_NOACTIVATE` on Windows, `NSPanel`/`.nonactivatingPanel` on macOS) so the entire UI stays cross-platform. See ADR-025 and ADR-030.

**Revisit trigger.** The platform's always-on-top API behaves differently than expected on one OS, or users report the pill covers content they need. In that case, the fallback is a docked / edge-snapped pill rather than dropping the surface.

---

### ADR-020 — Postpone below `min_chunk` becomes a drop

**Context.** A block with 30 seconds remaining is functionally finished. Creating a 30-second obligation would clutter the queue and violate the spirit of the cap.

**Options considered.**
1. Create the obligation anyway.
2. Round up to a minimum.
3. Treat as drop if remaining < `min_chunk`.

**Decision.** Option 3. `min_chunk` default 60s. Below it, postpone transitions the block to `DROPPED` and creates no obligation.

**Consequences.**
- The floating queue contains only items worth doing. This is the same principle as the cap, applied at the bottom of the range instead of the top.
- The user is not surprised: the check-in surface does not offer `Postpone` as a distinct outcome for a block that is effectively complete. `Done` is the correct action there.
- Rounding up (option 2) is rejected because it would create obligations the user did not agree to.

**Revisit trigger.** Users report losing meaningful work to the `min_chunk` threshold. If so, lower it rather than round up.

---

### ADR-021 — Check-in input model: click or chord, never a bare global key

**Context.** On Windows a non-activating window cannot receive a bare `Enter` without either stealing focus or installing a global keyboard hook that hijacks typing in every other application. The v1 spec's "single-keypress dispositions" is therefore not implementable on the primary platform.

**Options considered.**
1. Bare global key.
2. Click-only.
3. Click primary + global chord secondary + focus hotkey for keyboard-only use.
4. Chord-only.

**Decision.** Option 3. Click is primary. `Ctrl+Alt+1..5` dispatch dispositions directly without focusing the surface. `Ctrl+Alt+Space` focuses the surface for keyboard-only use, after which `Enter` and digits work normally.

**Consequences.**
- No global capture of bare keys; the foreground app never loses keystrokes.
- Keyboard-only users incur a two-step (focus, then key) but no mouse.
- Default chords are configurable in case of OS or application collisions.

**Addendum (v1.2):** Default chords changed to `Ctrl+Shift+Alt+1..5` and `Ctrl+Shift+Alt+Space` because `Ctrl+Alt` is AltGr on many non-US Windows layouts. Global hotkeys use repeat suppression (`MOD_NOREPEAT`). See ADR-029.

**Addendum (v1.4):** On Windows, `WS_EX_NOACTIVATE` blocks keyboard focus; therefore the `Ctrl+Shift+Alt+Space` focus hotkey temporarily clears `WS_EX_NOACTIVATE` (`set_focusable(true)`), focuses the check-in surface, and restores `WS_EX_NOACTIVATE` on blur/dismiss. Repeat suppression is enforced either via Win32 `MOD_NOREPEAT` FFI or by ignoring repeated `global-hotkey` `Pressed` events until `Released`.

**Revisit trigger.** Dogfooding shows the chord is not discoverable or not used, in which case a single "acknowledge" chord bound to the most common disposition (`Still on it`) may be promoted to a first-class default without changing the model.

---

### ADR-022 — No auto-promotion of PARKED obligations

**Context.** When a FLOATING slot frees, the queue could auto-promote the oldest PARKED item. This would keep the visible queue full but would also introduce a silent state change the user did not initiate.

**Options considered.**
1. Auto-promote oldest PARKED.
2. No auto-promote, explicit intent.
3. Auto-promote with a delay.

**Decision.** Option 2. `PROMOTE_OBLIGATION` is the only mechanism. Triage is disposition-only.

**Consequences.**
- The visible queue stays bounded and predictable; nothing appears the user did not place.
- Parked items may be forgotten — this is the known cost, tracked by ADR-008's revisit trigger.
- Promotion from the secondary view is the v1 affordance.

**Revisit trigger.** Dogfooding shows parked items are effectively forgotten and never promoted manually, matching ADR-008's revisit trigger.

---

### ADR-023 — Heartbeat checkpoint

**Context.** `last_event_ts` is not a liveness signal; a block can be `ACTIVE` for 20+ minutes with no events. Measuring crash downtime from `last_event_ts` falsely triggers auto-pause and loses elapsed time.

**Decision.** Persist `last_heartbeat_ts` and `elapsed_at_heartbeat` every `heartbeat_interval_seconds` (default 15s) while `ACTIVE`; heartbeat writes update the block row directly and are not event-log rows.

**Consequences.** Crash loses at most one heartbeat interval of elapsed; downtime is measured from the last heartbeat.

**Addendum (v1.2.1):** Heartbeat is stamped atomically on every transition into `ACTIVE` (`START_BLOCK`, `RESUME`, `CLAIM_IDLE`), not only on the periodic timer. This closes the pause-resume-crash window where the last heartbeat could be up to one autopause window stale. Crash recovery is only evaluated for `ACTIVE` blocks; `PAUSED` blocks restore `remaining_ping_seconds` directly.

**Addendum (v1.5.1):** Every heartbeat (periodic and transition) follows the strict 3-step order in §3.2 (compute `elapsed_live`, persist `elapsed_seconds`/`elapsed_at_heartbeat`/`last_heartbeat_ts`/`last_heartbeat_boottime`/`last_heartbeat_boot_id`, then re-anchor `heartbeat_uptime_mono`). Reboot detection compares the OS per-boot UUID (`last_heartbeat_boot_id`) rather than implied wall-clock boot time, making crash downtime completely immune to NTP/wall-clock jumps.

**Addendum (v1.5.2):** Heartbeat step 1 explicitly distinguishes three stamp cases (entry, periodic, and rollback/exit) so rollback stamps never overwrite corrected elapsed. `idle_since_boottime` and `next_ping_boottime` are also persisted under the same boot-ID guard, closing the final wall-clock recovery paths. Windows `BootIdentifier` (`NtQuerySystemInformation(90)`) is an undocumented native API and is spike-verified in O1 alongside `mono_boottime_now < last_heartbeat_boottime`.

**Revisit trigger.** If 15s heartbeat write cost is measurable, raise default to 30s.

---

### ADR-024 — Ping is an orthogonal flag on ACTIVE

**Context.** Making `PING_OUTSTANDING` a peer state froze elapsed, escaped the single-block invariant, had no idle transition, and was unhandled at `SLEEP`/restart.

**Decision.** `ping_outstanding` boolean on `ACTIVE`; elapsed continues to accumulate while the ping is outstanding; idle transitions apply normally.

**Consequences.** Removes the timer/idle race; `STILL_ON_IT`, `SNOOZE`, `PAUSE`, `POSTPONE`, `COMPLETE`, and `DROP` are preconditions on `ACTIVE` + flag.

**Revisit trigger.** None expected.

---

### ADR-025 — Unified cross-platform `WebviewWindow` surfaces (Option A)

**Context.** Earlier drafts considered splitting the pill and check-in surface into per-OS native windows (Option C) or an `egui` library bridge (Option B) to keep pill-visible memory under 50 MB and avoid WebView2 child-HWND click activation. However, maintaining per-OS native UIs would hard-code the product to Windows/macOS separately and multiply solo-developer maintenance cost.

**Decision.** Lock **Option A**: all surfaces (main window, triage, pill, check-in/return prompt) are Tauri v2 `WebviewWindow` instances sharing a single cross-platform HTML/CSS/JS frontend, paired with thin (~15-line) OS non-activating window-style hooks (`set_focusable(false)` + `WS_EX_NOACTIVATE` on Windows; `NSPanel` `.nonactivatingPanel` on macOS). Re-baseline AC #12 honestly to **≤ 25 MB** engine-only (all webviews unloaded) and **≤ 120 MB** with the pill visible.

**Consequences.** Zero per-OS widget code, native DOM accessibility (UIA / NSAccessibility / AT-SPI) for free, and one unambiguous architecture for implementation. The tradeoff is higher pill-visible memory (≤ 120 MB vs. ≤ 50 MB) and needing to verify WebView2 click focus behavior on Windows (O1).

**Revisit trigger.** Production testing shows WebView2 child-HWND focus stealing cannot be suppressed cleanly or 120 MB pill-visible memory causes real user pain — in which case see §8 (Deferred Surface Alternatives: Options B & C).

---

### ADR-026 — Return-prompt intents and `auto_paused`

**Context.** §8.3 defined return-prompt outcomes without IPC intents; `auto_paused` was referenced in transitions and crash recovery but not stored on `block`.

**Decision.** Add `CLAIM_IDLE` and `KEEP_PAUSED` intents and an `auto_paused` column on `block`. Claim is permitted only when recorded `pending_idle_span_seconds ≤ idle_autopause`; `KEEP_PAUSED` clears `auto_paused`.

**Consequences.** Every return-prompt branch is now a named intent with an explicit precondition.

**Revisit trigger.** None expected.

---

### ADR-027 — Obligation lineage and `SUPERSEDED`

**Context.** Scheduling an obligation lost `postpone_count` and stranded the source obligation in `SCHEDULED_BLOCK`.

**Decision.** `SCHEDULE_OBLIGATION` copies `postpone_count` onto the new block; block terminal states resolve the source obligation (`COMPLETED` or `SUPERSEDED`); §6.10 defines lineage resolution.

**Consequences.** The repetition signal (§6.7) works across schedule→postpone cycles, and obligations no longer stall in `SCHEDULED_BLOCK`.

**Addendum (v1.3):** Dropping a `PENDING` block (manually via `DROP` or via `SLEEP`) reverts its source obligation (`SCHEDULED_BLOCK → FLOATING`, or `PARKED` if at cap) with `OBLIGATION_REVERTED` rather than superseding it, so scheduling an obligation is never a one-way data-loss trap.

**Revisit trigger.** None expected.

---

### ADR-028 — Triage defer semantics and promote-in-triage

**Context.** "Next interaction" was ambiguous and empty obligation sets left `triage_completed_at` null. Also, keeping `PARKED` items during triage when `FLOATING` slots were freed left them hidden in a secondary view.

**Decision.** Empty obligation set stamps completion immediately on `WAKE`; deferral opens the gate temporarily while triage remains required and re-opens on next main-window open or after `triage_defer_reminder_seconds`; triage rows include `promote` for `PARKED` items when slots are free.

**Consequences.** No auto-promotion (ADR-022 stays intact), but the UX edge is closed by an explicit affordance.

**Addendum (v1.2.1):** `TRIAGE_REOPENED` re-closes the triage gate. The deferral is a 30-minute window, not a permanent bypass; after re-open, `CREATE_BLOCK`/`START_BLOCK`/`SCHEDULE_OBLIGATION` are gated again until triage completes or the deferral-limit error (`E_TRIAGE_DEFERRED_LIMIT`) fires.

**Addendum (v1.3):** Engine-initiated `TRIAGE_REOPENED` is badge-only (tray/pill state) and never force-opens or focuses the main window; the modal appears only on user-initiated open and does not obstruct controls for an already-`ACTIVE` block. Track "user stops opening the app" as the primary dogfood failure signal for the hard gate.

**Revisit trigger.** If `promote` is never used, ADR-022's revisit trigger applies.

---

### ADR-029 — Hotkey default prefix

**Context.** `Ctrl+Alt` is `AltGr` on many non-US Windows keyboard layouts.

**Decision.** Default prefix changed to `Ctrl+Shift+Alt`, configurable, registered with `MOD_NOREPEAT`.

**Consequences.** Avoids AltGr collisions out of the box; users on unusual layouts can still rebind.

**Addendum (v1.3):** Per-platform defaults: `Ctrl+Shift+Alt` on Windows/Linux (X11), `Cmd+Shift+Alt` on macOS. On Linux Wayland, global hotkeys and idle detection run in a documented degraded mode where the compositor lacks `GlobalShortcuts` portal or `ext-idle-notify-v1`.

**Revisit trigger.** If dogfooding shows the chord is awkward, promote a single "still on it" chord.

---

### ADR-030 — Event-loop ownership and verified v1 stack

**Context.** Tauri v2 owns the main OS event loop, and on macOS `NSWindow` must run on the main thread. Locking **Option A** (ADR-025) keeps all surfaces inside Tauri's own `WebviewWindow` lifecycle with zero event-loop conflict. Additionally, live dependency verification resolved the rest of the v1 stack.

**Decision.** Lock the v1 stack unconditionally (no branching options):
- **Surfaces:** Tauri v2 `WebviewWindow` for all surfaces (**Option A**) with thin OS non-activating window-style hooks (`WS_EX_NOACTIVATE` toggled on focus hotkey on Windows; `NSPanel` `.nonactivatingPanel` on macOS).
- **Single instance:** `tauri-plugin-single-instance` paired with OS advisory lock (`LockFileEx` / `flock`) acquired before SQLite open/migration.
- **Notifications:** `tauri-plugin-notification >= 2.6` (`registerActionTypes` + `onAction` in packaged builds; passive fallback in unpackaged dev builds / Wayland; `UNUserNotificationCenter` consent in macOS onboarding).
- **Idle & power/clock:** direct OS FFI (`GetLastInputInfo`, `WM_POWERBROADCAST`/`WM_TIMECHANGE`, `QueryUnbiasedInterruptTime`/`QueryInterruptTime`, `NtQuerySystemInformation(90)` on Windows; `CGEventSourceSecondsSinceLastEventType`, `NSWorkspace`, `kern.bootsessionuuid` on macOS; `XScreenSaverQueryInfo`, `logind` via `zbus`, `/proc/sys/kernel/random/boot_id` on Linux).
- **Persistence:** `rusqlite` (`bundled`) on the single Engine thread with WAL + `synchronous=FULL` (events/transitions) / `NORMAL` (heartbeats/idle onset) + `busy_timeout` + best-effort `wal_checkpoint(TRUNCATE)`.

**Consequences.** One clean cross-platform architecture with zero event-loop conflicts and zero unverified third-party idle wrappers.

**Revisit trigger.** See §8 for deferred surface alternatives (Options B & C) if Option A hits an unresolvable WebView2 focus or memory wall.

---

### ADR-031 — Return-prompt timeout and immediate presence check on recovery

**Context.** Without a timeout on `PENDING_REENTRY`, an unnoticed non-activating return prompt leaves the block frozen indefinitely with pings suppressed and zero elapsed accrued during real work. Similarly, deferring the return prompt to an idle→active edge after crash/quit-relaunch permanently stalls the block if the user is already typing at launch.

**Decision.** Add `return_prompt_timeout_seconds` (default 300s) driven by an in-memory uptime-monotonic `presence_accumulator` (increments while `observed_idle < idle_debounce_seconds`; brief pauses `< idle_threshold` pause accumulation without auto-disposing; resets on re-idle or restart): auto-`CLAIM_IDLE` if claimable (`pending_idle_span_seconds ≤ idle_autopause`), else auto-`KEEP_PAUSED`, logged with `auto = true`. Both manual and auto `CLAIM_IDLE` credit `pending_idle_span_seconds + presence_accumulator` symmetrically and reschedule the ping-deadline triple per §4.3. If the user re-idles (`observed_idle ≥ idle_threshold`) or the OS suspends while the prompt is pending, immediately auto-dispose using `presence_accumulator` accumulated so far (back-dating fresh re-idle onset to `now − observed_idle`) so anchors never span two separate absences. The return prompt reuses the §9.3 check-in surface (mutually exclusive with pings by state) and is targeted by the §5.2 focus hotkey. On startup recovery into `PENDING_REENTRY` or `PAUSED (auto_paused = true)`, evaluate current OS idle immediately and run the return path if observed idle is already below `idle_debounce_seconds`.

**Consequences.** Eliminates silent time-loss freezes in `PENDING_REENTRY` while staying non-punitive and mirroring the ping timeout model.

**Revisit trigger.** Dogfooding shows the 300s timeout auto-claims unwanted idle or interrupts too quickly; tune the default rather than removing the escape hatch.

---

## 4. Alternatives considered and rejected (whole-approach)

These are not sub-decisions; they are entire product shapes that were considered and are not the v1 design.

**4.1 Thin layer on top of an existing planner (TimeFinder, Flowo, Thrive).**
Rejected. Consumer mobile planners do not expose writable data models or a third-party extension API. A layer would be a set of workarounds — screen-scraping, file-watching, or re-implementing the planner — with more effort than a minimal standalone app. *This was proposed in an earlier pass and is withdrawn.*

**4.2 Mobile-first with Live Activities as the persistent timer.**
Rejected for v1 on the grounds of ADR-001. Live Activities is genuinely the best mobile answer to P1, and it should be the first thing added if a mobile companion is ever built. It does not justify building mobile first when the target user's primary device is a PC.

**4.3 Web app / PWA.**
Rejected. A browser tab cannot be a non-focus-stealing always-on-top pill, cannot read OS idle seconds reliably, and gets buried behind other windows — which is exactly the failure mode the app exists to prevent.

**4.4 Standalone daemon + localhost HTTP as the shipping architecture.**
Rejected as the shipping shape (ADR-003) but retained as a legitimate week-1 prototyping shape. It is faster to iterate on and lets any UI plug in, but packaging it for end users is worse than a single process.

**4.5 Calendar integration / Google Calendar sync.**
Rejected for v1. It would import the midnight-reset assumption the rolling day exists to avoid, and it would introduce a network dependency (ADR-002, ADR-018).

**4.6 AI coach / LLM-driven scheduling.**
Rejected for v1. Requires network, a privacy story for health-adjacent data, and a validation story for a scheduling heuristic that the evidence does not yet support. Deferred, not rejected forever.

**4.7 Gamification: streaks, points, achievements.**
Rejected outright. Streak mechanics are a shame mechanism: the first break destroys the accumulated value and produces abandonment. This is in direct conflict with P6 and is not a v1 deferral — it is a design prohibition.

**4.8 Social accountability / shared queues.**
Rejected for v1. Adds an account system (ADR-002) and a social pressure mechanism whose interaction with shame is not well understood. Plausible v2 feature if requested.

**4.9 Wearable / haptic cue.**
Rejected for v1 on platform grounds (desktop-first). Worth revisiting if a mobile companion is built, since a haptic pre-warning is arguably the best possible non-interrupting cue.

**4.10 Full wellness OS: circadian phase modeling, bright-light prompts, capacity inference, alexithymia pattern detection.**
Rejected for v1. This is the scope creep identified in the prior review. The research in §2 supports each of these as real phenomena, and none of them are ready to be a first-class v1 feature. They are deferred as a coherent later layer, not dismissed.

**4.11 Circadian support (bright light, fixed wake time, light restriction).**
Deferred. The intervention evidence is real, but it is a *clinical* feature and belongs to a separate layer from the timekeeper's core loop. Including it in v1 would make the app a health intervention, with the regulatory and review implications that follow.

**4.12 Full physiological maintenance layer.**
Reduced to a single optional recurring check (ADR-017), not rejected. The research supports it; the v1 scope does not.

**4.13 Pattern inference over the event log.**
Deferred (ADR-014). The log is captured in v1 specifically so that inference is possible later without a migration.

**4.14 Capacity modeling / energy-aware scheduling.**
Deferred. The `Shrink` mechanism is the v1 substitute: it lets the user reduce a block's demand when capacity is low, without the app needing to model capacity.

---

## 5. Evidence gaps and things to verify before external publication

| Claim | Action required |
|---|---|
| The quoted meta-analytic effect size for time-perception deficits in ADHD. | Verify against the primary meta-analysis before quoting. The direction (moderate-to-large impairment) is well supported; the number is not verified here. |
| The quoted prevalence figures for sleep disturbance and delayed sleep-wake timing in ADHD (80% / 78% range). | Verify against the primary review. Figures vary widely across studies by population and definition. |
| The quoted ~90-minute dim-light melatonin onset delay. | Verify against the primary study. This is a specific number from one line of research. |
| Alexithymia elevation in ADHD. | Verify effect direction and size. Direction is supported; magnitude is not verified here. |
| The 25–40 minute work / 3–5 minute rest cadence. | This is a widely cited heuristic derived from Pomodoro-adjacent practice, not an ADHD-specific clinical finding. Do not present it as one. |
| "Transition drop" / post-hyperfocus crash as a dopaminergic event. | This is a mechanistic framing of a widely reported experience, not a directly measured finding. Present it as a model, not a result. |
| The claim that notification action buttons in RN/Expo are "notoriously tricky" on iOS. | Relevant only if a mobile client is built. Not relevant to the desktop v1. |

---

## 6. Open items carried from the spec

These are the items in TK-DESIGN-001 §15, with the rationale behind each.

**O1 — Option A focus, memory, and Windows primitive verification.** Validate `WebviewWindow` with `set_focusable(false)` + `WS_EX_NOACTIVATE` (and child-HWND `WM_MOUSEACTIVATE` if needed) satisfies T6 without stealing focus on click, confirm focus-hotkey toggle restores the previous foreground HWND (T7), confirm `msedgewebview2.exe` helpers terminate when all webviews unload (≤ 25 MB engine-only; ≤ 120 MB pill-visible), and verify `QueryUnbiasedInterruptTime` vs. `QueryInterruptTime` across S3/Modern Standby plus `NtQuerySystemInformation(90)` (`BootIdentifier`).

**O2 — Cross-platform idle and hotkey protocol parity.** Spec §8.1 and §5.2 use `GetLastInputInfo`/`RegisterHotKey` on Windows and `CGEvent`/Carbon (`Cmd+Shift+Alt`) + `NSPanel` `.nonactivatingPanel` + `UNUserNotificationCenter` onboarding consent on macOS. Linux v1 targets X11/XWayland (`XScreenSaver`/`XGrabKey`) with a documented Wayland degraded mode where `GlobalShortcuts` portal or `ext-idle-notify-v1` is absent.

**O3 — Tray icon states.** Five states (idle, active, ping outstanding, paused, triage reopened) are required by spec §9.1. Asset list to be finalized.

**O4 — Default values for `reentry_grace_seconds` and `min_chunk`.** Both are set to plausible defaults in the spec (60s) without empirical justification. To be confirmed or adjusted during the dogfooding pass.

**O5 — `heartbeat_interval_seconds` default tuning.** Confirm 15s vs. 30s against crash-loss tolerance and disk/CPU overhead during implementation (ADR-023).

---

## 7. Change log

| Version | Change |
|---|---|
| v1.0 | Initial decisions document. Records ADR-001 through ADR-020, rejects alternatives 4.1–4.14, flags evidence gaps for verification. |
| v1.1 | Added v1.1 addenda to ADR-005, ADR-007, ADR-008, and ADR-013. Added ADR-021 (click/chord check-in input model) and ADR-022 (no auto-promotion of PARKED obligations). Updated O1 to reflect implementation-only scope. |
| v1.2 | Added v1.2 addenda to ADR-013, ADR-019, and ADR-021. Added ADR-023 (heartbeat checkpoint), ADR-024 (ping as orthogonal flag on ACTIVE), ADR-025 (provisional native pill/check-in), ADR-026 (return-prompt intents and `auto_paused`), ADR-027 (obligation lineage and `SUPERSEDED`), ADR-028 (triage defer semantics and promote-in-triage), and ADR-029 (`Ctrl+Shift+Alt` hotkey default). Updated O1 and added O5–O6. |
| v1.2.1 | Added v1.2.1 addenda to ADR-013 (frozen `remaining_ping_seconds` on PAUSE; retained `next_ping_at` on PENDING_REENTRY), ADR-023 (atomic heartbeat stamp on every entry into ACTIVE), and ADR-028 (`TRIAGE_REOPENED` re-closes the triage gate). |
| v1.3 | Pre-spike correctness freeze: fixed §2 internal ref ambiguity and ADR-007/ADR-013 wording drift; added v1.3 addenda to ADR-007, ADR-011, ADR-013 (idle rollback, `idle_since` freeze, suspend-resume routing, passive-attention watch item), ADR-025 (`egui` + AccessKit, Tauri v2 `set_focusable`, private working set), ADR-027 (`PENDING` drop/`SLEEP` revert), ADR-028 (badge-only `TRIAGE_REOPENED` and avoidance metric), and ADR-029 (macOS `Cmd+Shift+Alt`, Linux X11/Wayland degraded mode). Updated O1, O2, O3, O5. |
| v1.3.1 | Added v1.3.1 addenda to ADR-005 (`OVERTIME_STARTED` once per upward crossing) and ADR-017 (passive recurring-check notice, ack-advancement, no stacking). |
| v1.4 | Stack-verified pre-spike release: added v1.4 addenda to ADR-010 (reconciled read-only History with manual re-creation), ADR-013 (clear `idle_since`/mono anchors on sub-threshold return, split uptime vs. boottime monotonic clocks, recovery `IDLE_DETECTED` rollback exemption), and ADR-021 (`WS_EX_NOACTIVATE` focus-hotkey toggle and repeat dedup); added ADR-030 (native surface integration Options A/B/C, macOS main-thread constraint, and verified v1 stack); updated O1 and O5. |
| v1.4.1 | Pre-spike freeze: added ADR-031 (return-prompt timeout and immediate presence check on recovery) and v1.4.1 addendum to ADR-030 (Option C solo-dev maintenance cost, macOS `NSPanel`/onboarding consent, Linux WebKitGTK fallback). |
| v1.5 | Final freeze for spike & implementation: updated ADR-030 (explicit Linux WebKitGTK exemption from native-pill/50 MB targets), ADR-031 (`presence_accumulator`, re-idle immediate auto-dispose, symmetric manual/auto crediting), and O1 (`QueryInterruptTime` + `LockFileEx`). |
| v1.5.1 | Write-path & quantity reconciliation: added v1.5.1 addendum to ADR-023 (3-step heartbeat write order + OS `boot_id` UUID reboot detection) and updated ADR-031 (in-memory uptime-mono `presence_accumulator`, OS suspend auto-dispose, back-dated re-idle onset, §9.3 return-prompt surface reuse). |
| v1.5.2 | Final pre-spike polish: added v1.5.2 addendum to ADR-023 (3-case heartbeat stamp, persisted `idle_since_boottime`/`next_ping_boottime`, Windows `NtQuerySystemInformation(90)` O1 verification) and updated O1. |
| v1.5.3 | Synced status with TK-DESIGN-001 v1.5.3 (self-audited final freeze: `QUIT` case-2 heartbeat, global atomic pairing invariants, mid-prompt crash claim preservation, and last wall-clock checks switched to `next_ping_mono`). |
| v1.5.4 | Final handoff freeze: aligned ADR-013 with `QueryUnbiasedInterruptTime`/`QueryInterruptTime` (O1-measured), updated ADR-031 with `idle_debounce_seconds` / `observed_idle ≥ idle_threshold` / §4.3 auto-claim rescheduling, locked **Option A** across ADR-019/ADR-025/ADR-030/O1, and moved Options B & C to §8 as deferred open alternatives. |

---

## 8. Open questions — deferred surface alternatives (Options B & C)

v1 commits to **Option A** (Tauri v2 `WebviewWindow` for all surfaces) to preserve a single cross-platform UI without per-OS widget code. Options B and C are recorded here with their merits and demerits in case Option A's WebView2 click-focus behavior or memory footprint ever triggers a revisit:

### Option B — `egui` + AccessKit on `tauri::Window` (`unstable`)
- **Merits:** Single cross-platform Rust UI for pill & check-in; keeps pill-visible memory ≤ 50 MB (no WebView2 helpers when main window is closed); AccessKit exposes native UIA / NSAccessibility / AT-SPI trees; avoids WebView2 child-HWND click-activation quirks.
- **Demerits:** Relies on Tauri v2's `unstable` raw-window feature; requires hand-wiring an OpenGL/glow context, custom repaint loop, and AccessKit HWND adapter onto TAO's event loop; splits the frontend across two toolkits (HTML/CSS for main/triage vs. Rust `egui` for overlays).

### Option C — Per-OS native overlay windows (Win32 / AppKit / WebKitGTK)
- **Merits:** Zero WebView2 focus-stealing risk (`WS_EX_NOACTIVATE` + `WM_MOUSEACTIVATE → MA_NOACTIVATE` on Windows; `NSPanel` `.nonactivatingPanel` on macOS); ~5–15 MB total RAM all day; free native UIA/NSAccessibility from OS controls; no `unstable` Tauri APIs.
- **Demerits:** Hard-codes overlay UIs per OS (three separate UI implementations to build and maintain for a solo developer); styling diverges from the WebView2 main window.
