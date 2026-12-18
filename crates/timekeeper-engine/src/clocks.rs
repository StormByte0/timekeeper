//! Clock abstraction — TK-DESIGN-001 §2.4.
//!
//! The engine keeps **two distinct monotonic clocks** because
//! `std::time::Instant` behaves inconsistently across OS suspend:
//!
//! * **uptime monotonic** — *excludes* OS suspend.
//!   Linux `CLOCK_MONOTONIC`, Windows `QueryUnbiasedInterruptTime`,
//!   macOS `mach_absolute_time`.
//!   Used for: live `elapsed_live` accumulation (`heartbeat_uptime_mono`),
//!   rollback deltas, presence accumulation.
//! * **boottime monotonic** — *includes* OS suspend.
//!   Linux `CLOCK_BOOTTIME`, Windows `QueryInterruptTime`,
//!   macOS `mach_continuous_time`.
//!   Used for: `idle_since_mono`, live idle spans across suspend, persisted
//!   `last_heartbeat_boottime` (crash recovery), ping deadlines.
//!
//! Wall clock (UTC) is used for persisted timestamps, day boundaries and
//! display; all wall-clock-based recovery deltas are clamped `≥ 0`.
//!
//! ## Suspend detection
//! The engine detects OS suspend without OS power events by watching the
//! divergence `boottime − uptime`, which grows by exactly the suspended
//! duration. This works uniformly on all three platforms (the two clock
//! sources are defined as suspend-exclusive / suspend-inclusive) and needs
//! no event subscriptions. The shell MAY additionally forward real OS power
//! events later (`Engine` is the seam); the divergence path is the baseline
//! and what the test suite exercises. Reasoning recorded in
//! `docs/DEVIATIONS.md` (spec §13.2 prefers explicit OS power events; we
//! implement the same *transitions* — see the `PENDING_REENTRY` routing — via
//! a clock identity that is exact for the case the engine cares about: time
//! that elapsed while the process was frozen).

use chrono::{DateTime, TimeZone, Utc};
use std::sync::Mutex;

/// The two monotonic clocks plus wall clock and boot identity.
///
/// Implementations must be cheap to call; the engine samples them several
/// times per tick.
pub trait Clocks: Send + Sync {
    /// Current wall-clock time (UTC). Persisted timestamps use this.
    fn wall_now(&self) -> DateTime<Utc>;

    /// Monotonic seconds since OS boot, **excluding** OS suspend.
    fn uptime_mono_now(&self) -> u64;

    /// Monotonic seconds since OS boot, **including** OS suspend.
    fn boottime_mono_now(&self) -> u64;

    /// OS per-boot UUID (Linux `/proc/sys/kernel/random/boot_id`, macOS
    /// `kern.bootsessionuuid`, Windows `BootIdentifier` via
    /// `NtQuerySystemInformation(SystemBootEnvironmentInformation)`).
    /// Used to detect reboots during crash recovery (§11).
    fn boot_id(&self) -> String;

    /// v2 (TK-DESIGN-002 R7): local timezone offset, **seconds east of
    /// UTC**, in effect at instant `t` (DST-aware). Used for WEEKLY weekday
    /// evaluation, `CLOCK` anchor resolution and alert active windows.
    /// All persisted timestamps stay UTC; local math is derived at
    /// evaluation time only.
    fn tzo_offset_seconds(&self, t: DateTime<Utc>) -> i32;
}

/// chrono::Local offset lookup shared by every RealClocks platform impl
/// (TZ database on Linux/macOS, GetTimeZoneInformation on Windows).
fn chrono_local_offset(t: DateTime<Utc>) -> i32 {
    use chrono::Offset;
    chrono::Local
        .offset_from_utc_datetime(&t.naive_utc())
        .fix()
        .local_minus_utc()
}

// ---------------------------------------------------------------------------
// Real clocks — platform implementations
// ---------------------------------------------------------------------------

/// Production clock source. One instance shared engine-wide.
#[derive(Debug, Default)]
pub struct RealClocks;

#[cfg(target_os = "linux")]
mod imp {
    use super::RealClocks;
    use crate::clocks::Clocks;
    use chrono::{DateTime, Utc};

    // CLOCK_BOOTTIME exists on Linux >= 2.6.39; our baseline platforms
    // (kernel versions supporting Rust targets) all have it.
    fn mono(clock: libc::clockid_t) -> u64 {
        // SAFETY: `clock_gettime` with a valid timespec pointer is safe per
        // POSIX; failure (unknown clock) falls back to a process-start
        // anchor, which degrades gracefully (documented in DEVIATIONS).
        unsafe {
            let mut ts = libc::timespec {
                tv_sec: 0,
                tv_nsec: 0,
            };
            if libc::clock_gettime(clock, &mut ts) == 0 {
                ts.tv_sec.max(0) as u64
            } else {
                0
            }
        }
    }

    impl Clocks for RealClocks {
        fn wall_now(&self) -> DateTime<Utc> {
            Utc::now()
        }
        fn uptime_mono_now(&self) -> u64 {
            mono(libc::CLOCK_MONOTONIC)
        }
        fn boottime_mono_now(&self) -> u64 {
            mono(libc::CLOCK_BOOTTIME)
        }
        fn boot_id(&self) -> String {
            std::fs::read_to_string("/proc/sys/kernel/random/boot_id")
                .map(|s| s.trim().to_string())
                .unwrap_or_else(|_| "unknown-boot".to_string())
        }
        fn tzo_offset_seconds(&self, t: DateTime<Utc>) -> i32 {
            super::chrono_local_offset(t)
        }
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use super::RealClocks;
    use crate::clocks::Clocks;
    use chrono::{DateTime, Utc};
    use std::ffi::CStr;

    #[repr(C)]
    #[derive(Default, Clone, Copy)]
    struct TimebaseInfo {
        numer: u32,
        denom: u32,
    }

    extern "C" {
        fn mach_timebase_info(info: *mut TimebaseInfo) -> i32;
        fn mach_absolute_time() -> u64;
        fn mach_continuous_time() -> u64;
        fn sysctlbyname(
            name: *const std::ffi::c_char,
            oldp: *mut std::ffi::c_void,
            oldlenp: *mut usize,
            newp: *const std::ffi::c_void,
            newlen: usize,
        ) -> i32;
    }

    fn ticks_to_seconds(ticks: u64) -> u64 {
        let mut tb = TimebaseInfo::default();
        // SAFETY: mach_timebase_info writes into a valid struct pointer.
        unsafe { mach_timebase_info(&mut tb) };
        if tb.denom == 0 {
            return 0;
        }
        ((ticks as u128 * tb.numer as u128) / (tb.denom as u128 * 1_000_000_000u128)) as u64
    }

    impl Clocks for RealClocks {
        fn wall_now(&self) -> DateTime<Utc> {
            Utc::now()
        }
        // mach_absolute_time excludes sleep; mach_continuous_time includes it.
        fn uptime_mono_now(&self) -> u64 {
            // SAFETY: plain counter read.
            ticks_to_seconds(unsafe { mach_absolute_time() })
        }
        fn boottime_mono_now(&self) -> u64 {
            // SAFETY: plain counter read.
            ticks_to_seconds(unsafe { mach_continuous_time() })
        }
        fn boot_id(&self) -> String {
            const NAME: &[u8] = b"kern.bootsessionuuid\0";
            let mut buf = [0u8; 64];
            let mut len = buf.len();
            // SAFETY: sysctlbyname with a NUL-terminated name, a writable
            // buffer and its length.
            let rc = unsafe {
                sysctlbyname(
                    NAME.as_ptr() as *const std::ffi::c_char,
                    buf.as_mut_ptr() as *mut std::ffi::c_void,
                    &mut len,
                    std::ptr::null(),
                    0,
                )
            };
            if rc == 0 && len > 0 && len <= buf.len() {
                let s = CStr::from_bytes_until_nul(&buf[..len])
                    .map(|c| c.to_string_lossy().trim().to_string())
                    .unwrap_or_else(|_| "unknown-boot".to_string());
                s
            } else {
                "unknown-boot".to_string()
            }
        }
        fn tzo_offset_seconds(&self, t: DateTime<Utc>) -> i32 {
            super::chrono_local_offset(t)
        }
    }
}

#[cfg(windows)]
mod imp {
    use super::RealClocks;
    use crate::clocks::Clocks;
    use chrono::{DateTime, Utc};

    // ---- O1 spike note (spec §15 O1, ADR-013 v1.4) -------------------------
    // QueryUnbiasedInterruptTime (uptime) / QueryInterruptTime (boottime) and
    // NtQuerySystemInformation(90) `BootIdentifier` are the Windows primitives
    // the spec requires to be spike-verified across S3 / Modern Standby. This
    // module is written against the documented Win32/NT semantics
    // (100 ns units for the interrupt-time pair; class 90 returns
    // SYSTEM_BOOT_ENVIRONMENT_INFORMATION { BootIdentifier, FirmwareType,
    // BootFlags } — BootIdentifier FIRST, 32 bytes total, matching
    // winternl.h / phnt). Cross-compiled (cargo check) for
    // x86_64-pc-windows-gnu, but not run on a Windows box in this environment.
    // Verify as part of the O1 spike before shipping; see docs/O1_SPIKE.md.
    // ------------------------------------------------------------------------

    // Link note: QueryInterruptTime is NOT in kernel32.lib — it lives in
    // kernelbase.dll (import lib mincore.lib; MSVC) — while
    // QueryUnbiasedInterruptTime IS in kernel32. Declaring both against
    // kernel32 produces LNK2019 (__imp_QueryInterruptTime) for every MSVC
    // build. Rather than depending on mincore.lib being present for every
    // toolchain, both functions are resolved at runtime from their home
    // modules via GetProcAddress (kernel32 always exports the loader pair),
    // which works identically under MSVC and GNU and needs no import lib.
    #[link(name = "kernel32")]
    extern "system" {
        fn GetModuleHandleA(module_name: *const u8) -> *mut std::ffi::c_void;
        fn GetProcAddress(module: *mut std::ffi::c_void, name: *const u8) -> *mut std::ffi::c_void;
    }

    type InterruptTimeFn = unsafe extern "system" fn(*mut u64);

    /// Resolved QueryInterruptTime (kernelbase) / QueryUnbiasedInterruptTime
    /// (kernel32), looked up once. `None` for a missing export degrades that
    /// clock per the fallback notes below.
    fn resolve(module: &str, fn_name: &str) -> Option<InterruptTimeFn> {
        let mut name_buf = [0u8; 32]; // "kernelbase.dll" / "kernel32.dll" + NUL
        let n = module.len();
        if n + 1 > name_buf.len() {
            return None;
        }
        name_buf[..n].copy_from_slice(module.as_bytes());
        name_buf[n] = 0;
        // SAFETY: GetModuleHandleA/GetProcAddress with NUL-terminated names
        // never load code (the modules are already in-process) and cannot fail
        // memory-safety-wise; a null return means "export missing".
        unsafe {
            let h = GetModuleHandleA(name_buf.as_ptr());
            if h.is_null() {
                return None;
            }
            let mut fn_buf = [0u8; 32];
            let m = fn_name.len();
            if m + 1 > fn_buf.len() {
                return None;
            }
            fn_buf[..m].copy_from_slice(fn_name.as_bytes());
            fn_buf[m] = 0;
            let p = GetProcAddress(h, fn_buf.as_ptr());
            if p.is_null() {
                None
            } else {
                Some(std::mem::transmute(p))
            }
        }
    }

    fn interrupt_time_fns() -> (Option<InterruptTimeFn>, Option<InterruptTimeFn>) {
        use std::sync::OnceLock;
        static FNS: OnceLock<(Option<InterruptTimeFn>, Option<InterruptTimeFn>)> = OnceLock::new();
        *FNS.get_or_init(|| {
            // QueryInterruptTime: Win8+ in kernelbase.dll.
            // QueryUnbiasedInterruptTime: Win7+ in kernel32.dll.
            let biased = resolve("kernelbase.dll", "QueryInterruptTime")
                .or_else(|| resolve("kernel32.dll", "QueryInterruptTime"));
            let unbiased = resolve("kernel32.dll", "QueryUnbiasedInterruptTime");
            (biased, unbiased)
        })
    }

    /// biased (suspend-inclusive) interrupt time, in seconds.
    fn interrupt_time(biased: bool) -> u64 {
        let (biased_fn, unbiased_fn) = interrupt_time_fns();
        let f = if biased { biased_fn } else { unbiased_fn };
        match f {
            Some(f) => {
                let mut t: u64 = 0;
                // SAFETY: out-pointer to a u64; the API cannot fail.
                unsafe { f(&mut t) };
                // Units are 100 ns; convert to whole seconds.
                t / 10_000_000
            }
            // Missing export (pre-Win7/8 — unreachable on any OS that can host
            // WebView2): degrade like the generic fallback module —
            // boottime == uptime, so the suspend divergence stays 0 and the
            // engine runs in its documented "suspend detection unavailable"
            // mode (DEVIATIONS.md). Never fabricate a clock we cannot vouch
            // for (e.g. GetTickCount's suspend semantics are O1-verified, not
            // assumed).
            None => 0,
        }
    }

    /// SYSTEM_BOOT_ENVIRONMENT_INFORMATION (NtQuerySystemInformation class
    /// 90), per winternl.h / phnt — field order and size matter: the kernel
    /// returns a fixed 32-byte struct and fails smaller buffers with
    /// STATUS_INFO_LENGTH_MISMATCH (0xC0000004).
    #[repr(C)]
    struct BootEnvInfo {
        /// GUID `BootIdentifier` comes FIRST.
        boot_identifier: [u8; 16],
        /// FIRMWARE_TYPE enum (ULONG).
        firmware_type: u32,
        /// ULONG64 BootFlags (4 bytes of padding precede it).
        boot_flags: u64,
    }

    const _: () = assert!(std::mem::size_of::<BootEnvInfo>() == 32);

    #[link(name = "ntdll")]
    extern "system" {
        fn NtQuerySystemInformation(
            system_information_class: u32,
            system_information: *mut std::ffi::c_void,
            system_information_length: u32,
            return_length: *mut u32,
        ) -> i32;
    }

    fn guid_to_string(b: &[u8; 16]) -> String {
        // GUID layout on disk: Data1 (u32 LE), Data2 (u16 LE), Data3 (u16 LE),
        // Data4 (8 raw bytes).
        let d1 = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
        let d2 = u16::from_le_bytes([b[4], b[5]]);
        let d3 = u16::from_le_bytes([b[6], b[7]]);
        format!(
            "{:08x}-{:04x}-{:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
            d1, d2, d3, b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]
        )
    }

    impl Clocks for RealClocks {
        fn wall_now(&self) -> DateTime<Utc> {
            Utc::now()
        }
        fn uptime_mono_now(&self) -> u64 {
            interrupt_time(false) // unbiased = suspend-exclusive
        }
        fn boottime_mono_now(&self) -> u64 {
            interrupt_time(true) // biased = suspend-inclusive
        }
        fn boot_id(&self) -> String {
            // SAFETY: buffer sized exactly to
            // SYSTEM_BOOT_ENVIRONMENT_INFORMATION (32 bytes — a smaller buffer
            // gets STATUS_INFO_LENGTH_MISMATCH, which is what silenced this
            // path before the layout fix); NTSTATUS >= 0 is success.
            unsafe {
                let mut info = BootEnvInfo {
                    boot_identifier: [0u8; 16],
                    firmware_type: 0,
                    boot_flags: 0,
                };
                let mut return_length: u32 = 0;
                // SystemBootEnvironmentInformation == 90
                let rc = NtQuerySystemInformation(
                    90,
                    &mut info as *mut BootEnvInfo as *mut std::ffi::c_void,
                    std::mem::size_of::<BootEnvInfo>() as u32,
                    &mut return_length,
                );
                if rc >= 0 {
                    guid_to_string(&info.boot_identifier)
                } else {
                    "unknown-boot".to_string()
                }
            }
        }
        fn tzo_offset_seconds(&self, t: DateTime<Utc>) -> i32 {
            super::chrono_local_offset(t)
        }
    }
}

// Fallback for other unix-likes: process-anchored approximation.
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
mod imp {
    use super::RealClocks;
    use crate::clocks::Clocks;
    use chrono::{DateTime, Utc};
    use std::sync::OnceLock;
    use std::time::Instant;

    fn epoch() -> &'static (Instant, u64) {
        static EPOCH: OnceLock<(Instant, u64)> = OnceLock::new();
        EPOCH.get_or_init(|| (Instant::now(), 0))
    }

    impl Clocks for RealClocks {
        fn wall_now(&self) -> DateTime<Utc> {
            Utc::now()
        }
        fn uptime_mono_now(&self) -> u64 {
            let (start, base) = epoch();
            base + start.elapsed().as_secs()
        }
        fn boottime_mono_now(&self) -> u64 {
            self.uptime_mono_now()
        }
        fn boot_id(&self) -> String {
            "unknown-boot".to_string()
        }
        fn tzo_offset_seconds(&self, t: DateTime<Utc>) -> i32 {
            super::chrono_local_offset(t)
        }
    }
}

// ---------------------------------------------------------------------------
// Simulated clocks — deterministic testing (§14) and CLI `--sim` mode
// ---------------------------------------------------------------------------

/// Fully controllable clock pair used by the test suite. All durations are
/// whole seconds, matching the engine's second-resolution design (§3).
///
/// * [`SimClocks::advance`] — normal time flow.
/// * [`SimClocks::suspend`] — OS suspend: wall and boottime advance, uptime
///   freezes (exactly what happens on real hardware).
/// * [`SimClocks::jump_wall`] — NTP/DST-style wall-clock jump: monotonic
///   clocks unaffected (T38, T47).
/// * [`SimClocks::reboot`] — new boot session: monotonic clocks reset, fresh
///   boot UUID (§11 reboot detection).
#[derive(Debug)]
pub struct SimClocks {
    inner: Mutex<SimInner>,
}

#[derive(Debug)]
struct SimInner {
    wall: DateTime<Utc>,
    uptime: u64,
    boottime: u64,
    boot_id: String,
    boot_counter: u32,
    /// Fixed local offset east of UTC (R7); 0 = UTC in tests unless set.
    tzo_offset: i32,
}

impl SimClocks {
    /// New simulated clocks starting at `start` (wall) with monotonic zeros.
    pub fn new(start: DateTime<Utc>) -> Self {
        Self {
            inner: Mutex::new(SimInner {
                wall: start,
                uptime: 0,
                boottime: 0,
                boot_id: "sim-boot-0".to_string(),
                boot_counter: 0,
                tzo_offset: 0,
            }),
        }
    }

    /// Fix the simulated local timezone offset (seconds east of UTC) —
    /// v2 local-anchor tests (R7). DST-style jumps can be simulated by
    /// changing it mid-test.
    pub fn set_tzo_offset(&self, seconds: i32) {
        self.inner.lock().unwrap().tzo_offset = seconds;
    }

    /// Advance all three clocks by `secs` (may be negative for wall only via
    /// [`SimClocks::jump_wall`]; here negative values are clamped to 0 for
    /// the monotonic clocks).
    pub fn advance(&self, secs: i64) {
        let mut s = self.inner.lock().unwrap();
        s.wall += chrono::Duration::seconds(secs);
        if secs > 0 {
            s.uptime += secs as u64;
            s.boottime += secs as u64;
        }
    }

    /// OS suspend for `secs`: wall + boottime advance, uptime frozen.
    pub fn suspend(&self, secs: i64) {
        let mut s = self.inner.lock().unwrap();
        s.wall += chrono::Duration::seconds(secs);
        s.boottime += secs.max(0) as u64;
    }

    /// Wall-clock jump (NTP correction / DST): monotonic clocks untouched.
    pub fn jump_wall(&self, secs: i64) {
        let mut s = self.inner.lock().unwrap();
        s.wall += chrono::Duration::seconds(secs);
    }

    /// Reboot: monotonic clocks reset to zero, new boot UUID, wall advanced
    /// by `wall_advance`.
    pub fn reboot(&self, wall_advance: i64) {
        let mut s = self.inner.lock().unwrap();
        s.wall += chrono::Duration::seconds(wall_advance);
        s.uptime = 0;
        s.boottime = 0;
        s.boot_counter += 1;
        s.boot_id = format!("sim-boot-{}", s.boot_counter);
    }

    /// Force a specific boot UUID (recovery tests).
    pub fn set_boot_id(&self, id: &str) {
        let mut s = self.inner.lock().unwrap();
        s.boot_id = id.to_string();
    }

    /// Current simulated wall time.
    pub fn wall(&self) -> DateTime<Utc> {
        self.inner.lock().unwrap().wall
    }

    /// Current simulated uptime seconds.
    pub fn uptime(&self) -> u64 {
        self.inner.lock().unwrap().uptime
    }

    /// Current simulated boottime seconds.
    pub fn boottime(&self) -> u64 {
        self.inner.lock().unwrap().boottime
    }
}

impl Clocks for SimClocks {
    fn wall_now(&self) -> DateTime<Utc> {
        self.wall()
    }
    fn uptime_mono_now(&self) -> u64 {
        self.uptime()
    }
    fn boottime_mono_now(&self) -> u64 {
        self.boottime()
    }
    fn boot_id(&self) -> String {
        self.inner.lock().unwrap().boot_id.clone()
    }
    fn tzo_offset_seconds(&self, _t: DateTime<Utc>) -> i32 {
        self.inner.lock().unwrap().tzo_offset
    }
}

/// Small helper for tests that need a fixed epoch.
pub fn test_epoch() -> DateTime<Utc> {
    // A stable, arbitrary date keeps RFC3339 fixtures readable.
    Utc.timestamp_opt(1700000000, 0).unwrap()
}
