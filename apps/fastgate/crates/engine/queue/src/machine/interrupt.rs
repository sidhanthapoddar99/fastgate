//! Turning the platform's requests to stop into a flag the queue polls. On Unix they are SIGTERM,
//! SIGINT and SIGHUP, and SIGUSR1 for a coordinator's own partial results. On Windows the console's
//! Ctrl-C and Ctrl-Break are the only ones, and nothing asks a coordinator to settle.

use std::io;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

/// One request this process now turns into a flag. Released with [`release`].
#[cfg(unix)]
pub(crate) type Caught = signal_hook::SigId;

#[cfg(unix)]
const STOP_SIGNALS: [std::ffi::c_int; 3] = [
    signal_hook::consts::SIGTERM,
    signal_hook::consts::SIGINT,
    signal_hook::consts::SIGHUP,
];

/// Sets `flag` on each request to stop, adding each one caught to `caught` as it is, so a failure
/// part way leaves the earlier ones for the caller to release.
#[cfg(unix)]
pub(crate) fn on_stop(flag: &Arc<AtomicBool>, caught: &mut Vec<Caught>) -> io::Result<()> {
    for signal in STOP_SIGNALS {
        let id = signal_hook::flag::register(signal, flag.clone())?;
        caught.push(id);
    }
    Ok(())
}

/// Sets `flag` on a request to settle a coordinator's own partial results.
#[cfg(unix)]
pub(crate) fn on_settle(flag: &Arc<AtomicBool>, caught: &mut Vec<Caught>) -> io::Result<()> {
    let id = signal_hook::flag::register(signal_hook::consts::SIGUSR1, flag.clone())?;
    caught.push(id);
    Ok(())
}

#[cfg(unix)]
pub(crate) fn release(id: Caught) {
    signal_hook::low_level::unregister(id);
}

/// One flag the console handler sets.
#[cfg(windows)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Caught(u64);

#[cfg(windows)]
mod console {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

    static HANDLER: OnceLock<Result<(), String>> = OnceLock::new();
    static FLAGS: Mutex<Vec<(u64, Arc<AtomicBool>)>> = Mutex::new(Vec::new());
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

    fn flags() -> MutexGuard<'static, Vec<(u64, Arc<AtomicBool>)>> {
        FLAGS.lock().unwrap_or_else(|poison| poison.into_inner())
    }

    pub(super) fn add(flag: &Arc<AtomicBool>) -> std::io::Result<u64> {
        if let Err(error) = HANDLER.get_or_init(|| {
            ctrlc::set_handler(|| {
                for (_, flag) in flags().iter() {
                    flag.store(true, Ordering::Relaxed);
                }
            })
            .map_err(|error| error.to_string())
        }) {
            return Err(std::io::Error::other(error.clone()));
        }
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        flags().push((id, flag.clone()));
        Ok(id)
    }

    pub(super) fn remove(id: u64) {
        flags().retain(|(held, _)| *held != id);
    }
}

/// Sets `flag` on the console's Ctrl-C or Ctrl-Break.
#[cfg(windows)]
pub(crate) fn on_stop(flag: &Arc<AtomicBool>, caught: &mut Vec<Caught>) -> io::Result<()> {
    caught.push(Caught(console::add(flag)?));
    Ok(())
}

/// Windows has no signal that asks a coordinator to settle, so nothing more is caught.
#[cfg(windows)]
pub(crate) fn on_settle(flag: &Arc<AtomicBool>, caught: &mut Vec<Caught>) -> io::Result<()> {
    let _ = (flag, caught);
    Ok(())
}

#[cfg(windows)]
pub(crate) fn release(id: Caught) {
    console::remove(id.0);
}
