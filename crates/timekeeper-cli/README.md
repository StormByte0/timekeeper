# timekeeper-cli

Headless week-1 driver for the Timekeeper engine — the prototyping shape
ADR-003 explicitly blesses ("a literal daemon remains a viable week-1
prototyping shape; it is not the shipping shape"). JSON-lines in,
JSON-lines out, no GUI, no OS integration beyond the real clocks.

Use it to dogfood the engine, to drive the §14 acceptance flows from a
real process boundary, and as the reference transport for any future
surface (the desktop shell speaks the same §10 contract).

## Usage

```sh
timekeeper-cli [--db PATH] [--idle-file PATH] run
```

* `--db` defaults to a scratch database in the system temp dir; pass a
  real path for persistent sessions.
* `--idle-file` (optional): a file re-read every tick containing the
  current observed OS idle seconds (an integer) — lets scripts and tools
  drive the §8 idle machinery. Without it, the engine receives `None`
  (the documented degraded mode: no idle transitions, but suspend is still
  detected via the clock-divergence seam).

## Input protocol

One JSON object per line. Intents use the §10 envelope:

```json
{"intent_id": "0b6a…uuid…", "name": "WAKE", "payload": {}}
{"intent_id": "…", "name": "CREATE_BLOCK", "payload": {"title": "Deep work", "planned_seconds": 1500}}
{"intent_id": "…", "name": "START_BLOCK", "payload": {"block_id": "<from ack>"}}
```

Control commands:

```json
{"cmd": "snapshot"}
{"cmd": "history", "event_type": "PING_EMITTED", "limit": 200, "offset": 0}
{"cmd": "main_window_open"}
{"cmd": "tick", "observed_idle": 42}
{"cmd": "quit"}
```

## Output protocol

One JSON object per line:

* Intent acks: `{"ok": true, "ack": {…}}`
* Intent errors: `{"ok": false, "error": {"code", "message", "success_equivalent"}}`
* Engine events (from the 1 Hz tick thread, as they happen):
  `{"event": "PING_EMITTED", "ts": "…", "payload": {…}}`

## Example session

```sh
$ timekeeper-cli --db demo.db run
{"ack":{"day_id":"…"},"ok":true}                          # WAKE
{"ack":{"block_id":"…"},"ok":true}                       # CREATE_BLOCK
{"event":"PING_SCHEDULED","ts":"…","payload":{…}}        # after START_BLOCK
{"event":"PING_EMITTED","ts":"…","payload":{…}}          # ~25 min later
```

Errors are engine §10.4 codes: treat `E_IDEMPOTENT_REPLAY` as success
(`success_equivalent: true`).
