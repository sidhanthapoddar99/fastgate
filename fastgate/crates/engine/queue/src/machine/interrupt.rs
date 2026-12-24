//! Turning the platform's requests to stop into a flag the queue polls. On Unix they are SIGTERM,
//! SIGINT and SIGHUP, and SIGUSR1, which a run's own processes send each other. On Windows the
//! console's Ctrl-C and Ctrl-Break are the only ones.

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
        on_request(signal, flag, caught)?;
    }
    fastgate_exec::process::owned::caught();
    Ok(())
}

/// Sets `flag` on `signal`, and wakes each wait that ends with a stop. The flag comes first, because
/// whoever such a wait gives way to reads it.
#[cfg(unix)]
fn on_request(
    signal: std::ffi::c_int,
    flag: &Arc<AtomicBool>,
    caught: &mut Vec<Caught>,
) -> io::Result<()> {
    caught.push(signal_hook::flag::register(signal, flag.clone())?);
    let event = fastgate_base::stop::on_signal()?;
    caught.push(signal_hook::low_level::pipe::register(signal, event)?);
    // A request from before still holds, such as one that came while an earlier catcher let go.
    let before = fastgate_base::stop::asked();
    flag.fetch_or(before, std::sync::atomic::Ordering::Relaxed);
    Ok(())
}

/// Sets `flag` on each Ctrl-C alone.
#[cfg(unix)]
pub(crate) fn on_press(flag: &Arc<AtomicBool>, caught: &mut Vec<Caught>) -> io::Result<()> {
    let id = signal_hook::flag::register(signal_hook::consts::SIGINT, flag.clone())?;
    caught.push(id);
    Ok(())
}

/// Sets `flag` on SIGUSR1: a request to a coordinator to settle its own partial results, and to a
/// launcher to end its run at once.
#[cfg(unix)]
pub(crate) fn on_user_signal(flag: &Arc<AtomicBool>, caught: &mut Vec<Caught>) -> io::Result<()> {
    on_request(signal_hook::consts::SIGUSR1, flag, caught)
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
                fastgate_base::stop::ask();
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

/// A stop here kills after its grace and asks nobody, so no second press needs to end it sooner.
#[cfg(windows)]
pub(crate) fn on_press(flag: &Arc<AtomicBool>, caught: &mut Vec<Caught>) -> io::Result<()> {
    let _ = (flag, caught);
    Ok(())
}

/// Windows has no such signal, so nothing more is caught.
#[cfg(windows)]
pub(crate) fn on_user_signal(flag: &Arc<AtomicBool>, caught: &mut Vec<Caught>) -> io::Result<()> {
    let _ = (flag, caught);
    Ok(())
}

#[cfg(windows)]
pub(crate) fn release(id: Caught) {
    console::remove(id.0);
}
