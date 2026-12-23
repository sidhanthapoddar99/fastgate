//! Turning the platform's requests to stop into a flag the queue polls. On Unix they are SIGTERM,
//! SIGINT and SIGHUP, and SIGUSR1 for a coordinator's own partial results. On Windows the console's
//! Ctrl-C and Ctrl-Break are the only ones, and nothing asks a coordinator to settle.

use std::io;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

/// One request this process now turns into a flag. Released with [`release`].
#[cfg(unix)]
pub(crate) type Caught = signal_hook::SigId;

/// Sets `flag` on each request to stop, adding each one caught to `caught` as it is, so a failure
/// part way leaves the earlier ones for the caller to release.
pub(crate) fn on_stop(flag: &Arc<AtomicBool>, caught: &mut Vec<Caught>) -> io::Result<()> {
    on_end(flag, caught)?;
    caught.push(on_ctrl_c(flag)?);
    Ok(())
}

/// The requests to stop that nobody types.
#[cfg(unix)]
pub(crate) fn on_end(flag: &Arc<AtomicBool>, caught: &mut Vec<Caught>) -> io::Result<()> {
    use signal_hook::consts::{SIGHUP, SIGTERM};
    for signal in [SIGTERM, SIGHUP] {
        caught.push(signal_hook::flag::register(signal, flag.clone())?);
    }
    Ok(())
}

/// Ctrl-C alone. Once it is released, a Ctrl-C does nothing to this process, and a child that
/// starts then still ends on it.
#[cfg(unix)]
pub(crate) fn on_ctrl_c(flag: &Arc<AtomicBool>) -> io::Result<Caught> {
    signal_hook::flag::register(signal_hook::consts::SIGINT, flag.clone())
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
        fastgate_base::sync::lock(&FLAGS)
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

/// Windows sends no other request to stop than the console's.
#[cfg(windows)]
pub(crate) fn on_end(flag: &Arc<AtomicBool>, caught: &mut Vec<Caught>) -> io::Result<()> {
    let _ = (flag, caught);
    Ok(())
}

/// The console's Ctrl-C or Ctrl-Break.
#[cfg(windows)]
pub(crate) fn on_ctrl_c(flag: &Arc<AtomicBool>) -> io::Result<Caught> {
    Ok(Caught(console::add(flag)?))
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
