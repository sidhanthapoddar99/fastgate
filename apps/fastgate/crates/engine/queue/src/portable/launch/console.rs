//! A process-global console handler with cancellation shared by overlapping waits.

use std::io;
use std::sync::{Mutex, MutexGuard, OnceLock};

static HANDLER: OnceLock<Result<(), String>> = OnceLock::new();
static CONSOLE: Mutex<Console> = Mutex::new(Console {
    watchers: 0,
    requested: false,
});

struct Console {
    watchers: usize,
    requested: bool,
}

pub(super) struct Watch;

impl Watch {
    pub(super) fn start() -> io::Result<Self> {
        let mut state = console();
        if let Err(error) = HANDLER.get_or_init(|| {
            ctrlc::set_handler(|| {
                let mut console = console();
                if console.watchers > 0 {
                    console.requested = true;
                }
            })
            .map_err(|error| error.to_string())
        }) {
            return Err(io::Error::other(error.clone()));
        }
        state.watchers += 1;
        Ok(Self)
    }

    pub(super) fn requested(&self) -> bool {
        console().requested
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        let mut console = console();
        console.watchers -= 1;
        if console.watchers == 0 {
            console.requested = false;
        }
    }
}

fn console() -> MutexGuard<'static, Console> {
    CONSOLE.lock().unwrap_or_else(|poison| poison.into_inner())
}
