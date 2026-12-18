/*
 * Timekeeper — shared frontend helpers.
 * Plain script, no build step. Exposes window.TK.
 *
 * Tauri (withGlobalTauri: true) injects window.__TAURI__ before pages load:
 *   window.__TAURI__.core.invoke   — commands
 *   window.__TAURI__.event.listen  — events
 *   window.__TAURI__.window        — window controls (pill dragging)
 *
 * Every __TAURI__ access is guarded, so all pages also open in a plain
 * browser for styling work: IPC becomes a no-op and a single console
 * warning is emitted. Dispatches never reject; they resolve
 * { ok, ack, error } so call sites stay simple.
 */
(function () {
  "use strict";

  let warnedNoTauri = false;
  let lastSnapshot = null;

  /* ------------------------------------------------------------------ */
  /* Tauri plumbing                                                      */
  /* ------------------------------------------------------------------ */

  function tauri() {
    const t = window.__TAURI__;
    if (!t && !warnedNoTauri) {
      warnedNoTauri = true;
      console.warn(
        "[TK] window.__TAURI__ not found — plain-browser mode. " +
          "IPC calls are no-ops and events are inactive (fine while styling)."
      );
    }
    return t || null;
  }

  function hasCore() {
    const t = tauri();
    return t && t.core && typeof t.core.invoke === "function" ? t.core : null;
  }

  function newId() {
    if (window.crypto && typeof window.crypto.randomUUID === "function") {
      return window.crypto.randomUUID();
    }
    const buf = new Uint8Array(16);
    if (window.crypto && typeof window.crypto.getRandomValues === "function") {
      window.crypto.getRandomValues(buf);
    } else {
      for (let i = 0; i < 16; i++) buf[i] = Math.floor(Math.random() * 256);
    }
    buf[6] = (buf[6] & 0x0f) | 0x40;
    buf[8] = (buf[8] & 0x3f) | 0x80;
    let h = "";
    for (let i = 0; i < 16; i++) h += buf[i].toString(16).padStart(2, "0");
    return (
      h.slice(0, 8) + "-" + h.slice(8, 12) + "-" + h.slice(12, 16) +
      "-" + h.slice(16, 20) + "-" + h.slice(20)
    );
  }

  /** Invoke a Tauri command. Resolves to null instead of rejecting. */
  function invoke(cmd, args) {
    const core = hasCore();
    if (!core) return Promise.resolve(null);
    let p;
    try {
      p = core.invoke(cmd, args);
    } catch (e) {
      console.warn("[TK] invoke('" + cmd + "') could not start:", e);
      return Promise.resolve(null);
    }
    return p.then(
      (v) => v,
      (err) => {
        console.warn("[TK] invoke('" + cmd + "') rejected:", err);
        return null;
      }
    );
  }

  function normalizeError(err) {
    const o = err && typeof err === "object" ? err : {};
    let message = typeof o.message === "string" && o.message ? o.message : "";
    if (!message) {
      message = typeof err === "string" && err ? err : "Something went sideways — nothing changed.";
    }
    return {
      code: typeof o.code === "string" ? o.code : "",
      message: message,
      success_equivalent: !!o.success_equivalent
    };
  }

  /**
   * Dispatch an intent envelope { intent_id, name, payload }.
   * Never rejects. Resolves { ok, ack, error }:
   *   ok    — true when accepted, or when the rejection was marked
   *           success_equivalent (a calm toast still shows the message).
   *   ack   — the backend ack payload on success.
   *   error — normalized { code, message, success_equivalent } on rejection.
   */
  function dispatch(name, payload) {
    const core = hasCore();
    const intent = { intent_id: newId(), name: name, payload: payload || {} };
    if (!core) {
      return Promise.resolve({
        ok: false,
        ack: null,
        error: { code: "E_NO_BACKEND", message: "Not connected (plain-browser preview).", success_equivalent: false }
      });
    }
    let p;
    try {
      p = core.invoke("dispatch_intent", { intent: intent });
    } catch (e) {
      console.warn("[TK] dispatch('" + name + "') could not start:", e);
      return Promise.resolve({ ok: false, ack: null, error: normalizeError(e) });
    }
    return p.then(
      (ack) => ({ ok: true, ack: ack, error: null }),
      (err) => {
        const e = normalizeError(err);
        toast(e.message, e.success_equivalent ? "soft" : "warn");
        return { ok: e.success_equivalent, ack: null, error: e };
      }
    );
  }

  /** get_snapshot(); the last good result is also exposed as TK.state. */
  function snapshot() {
    return invoke("get_snapshot").then((s) => {
      if (s && typeof s === "object") lastSnapshot = s;
      return s || null;
    });
  }

  /* ------------------------------------------------------------------ */
  /* Events                                                              */
  /* ------------------------------------------------------------------ */

  const handlers = new Map(); // name -> Set<cb>
  const TICK = "__tk_block_tick__";
  let wired = false;

  function callSet(set, payload, ts, name) {
    if (!set) return;
    set.forEach((cb) => {
      try {
        cb(payload, ts, name);
      } catch (e) {
        console.error("[TK] handler error:", e);
      }
    });
  }

  function emit(name, payload, ts) {
    callSet(handlers.get(name), payload, ts, name);
    callSet(handlers.get("*"), payload, ts, name);
  }

  function wire() {
    if (wired) return;
    wired = true;
    const t = tauri();
    if (!t || !t.event || typeof t.event.listen !== "function") return;
    try {
      t.event.listen("tk://event", (ev) => {
        const p = (ev && ev.payload) || {};
        emit(p.name, p.payload, p.ts);
      });
      t.event.listen("tk://block_updated", (ev) => {
        // 1Hz BlockView ticks go to onBlockTick subscribers only, so
        // "*" wildcard handlers don't re-query the snapshot every second.
        callSet(handlers.get(TICK), ev && ev.payload, null, TICK);
      });
    } catch (e) {
      console.warn("[TK] event wiring didn't take:", e);
    }
  }

  /**
   * Register a handler for one tk://event name, or "*" for all of them.
   * Named handlers receive (payload, ts); "*" handlers receive
   * (payload, ts, name). Returns an unsubscribe function.
   */
  function onEvent(name, cb) {
    if (typeof cb !== "function") return () => {};
    if (!handlers.has(name)) handlers.set(name, new Set());
    handlers.get(name).add(cb);
    wire();
    return () => {
      handlers.get(name).delete(cb);
    };
  }

  /** Subscribe to the 1Hz tk://block_updated BlockView channel. */
  function onBlockTick(cb) {
    return onEvent(TICK, cb);
  }

  /* ------------------------------------------------------------------ */
  /* Ticker                                                              */
  /* ------------------------------------------------------------------ */

  /** 250ms interval for smooth, locally interpolated timers. */
  function startTicker(renderFn) {
    const id = setInterval(() => {
      try {
        renderFn();
      } catch (e) {
        console.error("[TK] ticker error:", e);
      }
    }, 250);
    return () => clearInterval(id);
  }

  /* ------------------------------------------------------------------ */
  /* Timer — anchor + interpolation, never wall-clock arithmetic        */
  /* ------------------------------------------------------------------ */

  function num(v, fallback) {
    const n = Number(v);
    return isFinite(n) ? n : fallback || 0;
  }

  class Timer {
    constructor() {
      this.reset();
    }
    reset() {
      this.block = null;
      this.state = null;
      this.planned = 0;
      this.anchorElapsed = 0;
      this.anchorPing = null;
      this.anchorTime = performance.now();
    }
    /** Record a fresh anchor from a BlockView (snapshot or 1Hz tick). */
    update(block) {
      if (!block || typeof block !== "object") {
        this.reset();
        return;
      }
      this.block = block;
      this.state = block.state || null;
      this.planned = num(block.planned_seconds);
      this.anchorElapsed = num(block.elapsed_live);
      this.anchorPing =
        block.next_ping_in_seconds === null || block.next_ping_in_seconds === undefined
          ? null
          : num(block.next_ping_in_seconds);
      this.anchorTime = performance.now();
    }
    /** Interpolated elapsed_live; frozen when not ACTIVE. */
    elapsed() {
      if (this.state === "ACTIVE") {
        return this.anchorElapsed + (performance.now() - this.anchorTime) / 1000;
      }
      return this.anchorElapsed;
    }
    /** Interpolated seconds until the next ping, or null when none is set. */
    nextPingIn() {
      if (this.anchorPing === null) return null;
      if (this.state === "ACTIVE") {
        const left = this.anchorPing - (performance.now() - this.anchorTime) / 1000;
        return left > 0 ? left : 0;
      }
      return this.anchorPing;
    }
    overtime() {
      if (!this.block) return false;
      if (this.block.overtime_started) return true;
      return this.state === "ACTIVE" && this.planned > 0 && this.elapsed() >= this.planned;
    }
  }

  /* ------------------------------------------------------------------ */
  /* Formatting                                                          */
  /* ------------------------------------------------------------------ */

  /** mm:ss, becoming h:mm:ss once past an hour. */
  function formatDur(seconds) {
    const s = Math.max(0, Math.floor(Number(seconds) || 0));
    const h = Math.floor(s / 3600);
    const m = Math.floor((s % 3600) / 60);
    const sec = s % 60;
    const mm = String(m).padStart(2, "0");
    const ss = String(sec).padStart(2, "0");
    return h > 0 ? h + ":" + mm + ":" + ss : mm + ":" + ss;
  }

  /** "12m", "1h 05m" */
  function formatHuman(seconds) {
    const s = Math.max(0, Math.floor(Number(seconds) || 0));
    const h = Math.floor(s / 3600);
    const m = Math.floor((s % 3600) / 60);
    if (h === 0) return m + "m";
    if (m === 0) return h + "h";
    return h + "h " + String(m).padStart(2, "0") + "m";
  }

  /** Local time via new Date(ts).toLocaleString(). */
  function humanDate(ts) {
    if (ts === null || ts === undefined || ts === "") return "";
    const d = new Date(ts);
    if (isNaN(d.getTime())) return String(ts);
    try {
      return d.toLocaleString();
    } catch (e) {
      return d.toISOString();
    }
  }

  /** Escape user-provided text before placing it into innerHTML. */
  function esc(v) {
    return String(v === null || v === undefined ? "" : v)
      .replace(/&/g, "&amp;")
      .replace(/</g, "&lt;")
      .replace(/>/g, "&gt;")
      .replace(/"/g, "&quot;")
      .replace(/'/g, "&#39;");
  }

  /* ------------------------------------------------------------------ */
  /* Toasts (self-contained so every window gets them, calm styling)    */
  /* ------------------------------------------------------------------ */

  function injectToastStyles() {
    if (document.getElementById("tk-toast-styles")) return;
    const st = document.createElement("style");
    st.id = "tk-toast-styles";
    st.textContent = [
      ".tk-toasts{position:fixed;left:50%;bottom:14px;transform:translateX(-50%);display:flex;flex-direction:column;gap:6px;align-items:center;z-index:9999;pointer-events:none;}",
      ".tk-toast{background:#1F2430;color:#F7F5F1;padding:8px 14px;border-radius:10px;font:13px/1.4 system-ui,-apple-system,'Segoe UI',sans-serif;box-shadow:0 4px 16px rgba(31,36,48,0.25);opacity:0;transform:translateY(4px);transition:opacity .25s ease,transform .25s ease;max-width:340px;}",
      ".tk-toast.show{opacity:1;transform:none;}",
      ".tk-toast-soft{background:#2C7A7B;}"
    ].join("");
    document.head.appendChild(st);
  }

  function toast(message, kind) {
    try {
      if (!document.body) {
        console.warn("[TK]", message);
        return;
      }
      injectToastStyles();
      let host = document.querySelector(".tk-toasts");
      if (!host) {
        host = document.createElement("div");
        host.className = "tk-toasts";
        document.body.appendChild(host);
      }
      const el = document.createElement("div");
      el.className = "tk-toast" + (kind === "soft" ? " tk-toast-soft" : "");
      el.setAttribute("role", kind === "soft" ? "status" : "alert");
      el.textContent = String(message || "");
      host.appendChild(el);
      requestAnimationFrame(() => el.classList.add("show"));
      setTimeout(() => {
        el.classList.remove("show");
        setTimeout(() => el.remove(), 400);
      }, 3800);
    } catch (e) {
      console.warn("[TK]", message);
    }
  }

  /* ------------------------------------------------------------------ */

  window.TK = {
    invoke: invoke,
    dispatch: dispatch,
    snapshot: snapshot,
    onEvent: onEvent,
    onBlockTick: onBlockTick,
    startTicker: startTicker,
    formatDur: formatDur,
    formatHuman: formatHuman,
    humanDate: humanDate,
    esc: esc,
    Timer: Timer,
    get state() {
      return lastSnapshot;
    }
  };
})();
