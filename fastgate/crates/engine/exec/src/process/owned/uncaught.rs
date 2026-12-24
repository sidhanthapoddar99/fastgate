//! A stop of a process that does not catch one, such as a run that still looks at its stored passes,
//! or a coordinator that still selects. The signal ends such a process at once. A program that it
//! started in a group of its own would go on, because a terminal sends Ctrl-C only to the group of the
//! command. So from the first such program on, the process ends as any stopped run does.

use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM, SIGUSR1};
use signal_hook::iterator::Signals;
use signal_hook::low_level::pipe;
use std::io;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

/// The signals of a stop, with the one that asks a coordinator.
const SIGNALS: [std::ffi::c_int; 4] = [SIGINT, SIGTERM, SIGHUP, SIGUSR1];

/// Whether something of this process catches a stop. It then ends the process, or its run.
static CAUGHT: AtomicBool = AtomicBool::new(false);

/// Says that the caller catches the signals of a stop from now on. Said after its handlers are in
/// place, so a signal in between is not lost.
pub fn caught() {
    CAUGHT.store(true, Ordering::SeqCst);
}

/// From now on a signal [stops the run](super::stop_run): the programs that run aside end first, and
/// then this process, with its report and exit 130. It does nothing once something
/// [catches](caught) a stop.
pub(super) fn ends_programs_first() -> io::Result<()> {
    static WATCH: OnceLock<Result<(), io::ErrorKind>> = OnceLock::new();
    if CAUGHT.load(Ordering::SeqCst) {
        return Ok(());
    }
    let watched = WATCH.get_or_init(|| watch().map_err(|e| e.kind()));
    watched.map_err(io::Error::from)
}

/// Never returns while the thread of [`watch`] ends this process, so nothing new begins meanwhile.
pub(super) fn hold() {
    while fastgate_base::stop::asked() && !CAUGHT.load(Ordering::SeqCst) {
        std::thread::park_timeout(std::time::Duration::from_secs(1));
    }
}

fn watch() -> io::Result<()> {
    let mut signals = Signals::new(SIGNALS)?;
    std::thread::Builder::new()
        .name("fastgate uncaught stop".into())
        .spawn(move || {
            for _ in signals.forever() {
                if !CAUGHT.load(Ordering::SeqCst) {
                    super::stop_run();
                }
            }
        })?;
    for signal in SIGNALS {
        pipe::register(signal, fastgate_base::stop::on_signal()?)?;
    }
    Ok(())
}
