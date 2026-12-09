//! Process-local fence for future producers after an unproved retirement.

use std::sync::atomic::{AtomicBool, Ordering};

static BLOCKED: AtomicBool = AtomicBool::new(false);

pub fn block_launches() {
    BLOCKED.store(true, Ordering::Release);
}

pub fn launches_blocked() -> bool {
    BLOCKED.load(Ordering::Acquire)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkPhase {
    Preflight,
    Handoff,
}

#[cfg(target_os = "macos")]
fn signal_flag() -> &'static std::sync::Arc<AtomicBool> {
    use std::sync::{Arc, OnceLock};
    static STOPPING: OnceLock<Arc<AtomicBool>> = OnceLock::new();
    STOPPING.get_or_init(|| Arc::new(AtomicBool::new(false)))
}

#[cfg(target_os = "macos")]
pub fn install() -> Result<(), String> {
    use std::sync::{Arc, OnceLock};
    static INSTALLED: OnceLock<Result<(), String>> = OnceLock::new();
    INSTALLED
        .get_or_init(|| {
            signal_hook::flag::register(signal_hook::consts::SIGTERM, Arc::clone(signal_flag()))
                .map(|_| ())
                .map_err(|why| format!("the Darwin retirement watcher could not start: {why}"))
        })
        .clone()
}

#[cfg(target_os = "macos")]
pub fn stopping() -> bool {
    signal_flag().load(Ordering::Acquire)
}

#[cfg(windows)]
pub fn stopping() -> bool {
    false
}
