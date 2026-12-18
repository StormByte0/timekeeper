//! OS advisory lock — spec §2.1.
//!
//! Single-instance execution is enforced by `tauri-plugin-single-instance`
//! **plus** an OS advisory lock (`LockFileEx` on Windows, `flock` on Unix via
//! the `fs2` crate) acquired BEFORE SQLite open / schema migration, so a
//! second launch fails fast without racing migrations or spawning a second
//! writer. The lock file is NEVER deleted on exit (§2.1) and the lock is
//! auto-released by the OS on process death.

use fs2::FileExt;
use std::fs::OpenOptions;
use std::path::Path;

pub struct AdvisoryLock {
    _file: std::fs::File,
}

impl AdvisoryLock {
    /// Acquire an exclusive lock on `<db>.lock`. Fails if another process
    /// holds it — which is exactly the desired fail-fast behavior.
    pub fn acquire(db_path: &Path) -> Result<Self, String> {
        let lock_path = db_path.with_extension("lock");
        let file = OpenOptions::new()
            .create(true)
            .write(true)
            .read(true)
            .truncate(false) // keep any existing content; only the handle matters
            .open(&lock_path)
            .map_err(|e| format!("open {}: {e}", lock_path.display()))?;
        file.try_lock_exclusive().map_err(|e| {
            format!(
                "another Timekeeper instance holds {}: {e}",
                lock_path.display()
            )
        })?;
        Ok(AdvisoryLock { _file: file })
    }
}

// The lock releases when the process dies (OS-managed) or when the handle
// drops at exit. Deliberately no Drop impl that deletes the file (§2.1).
