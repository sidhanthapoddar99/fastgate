//! A run starts both watchers before starting a scope or a producer.

use crate::machine::LoadWatch;
use fastgate_diag::{Diagnostic, codes::run as code};

pub(super) fn start(
    signals: impl FnOnce() -> Result<(), String>,
    pressure: impl FnOnce() -> Result<LoadWatch, String>,
) -> fastgate_diag::Result<LoadWatch> {
    let fail = |why| Diagnostic::error(&code::CANNOT_START, why).boxed();
    signals().map_err(fail)?;
    pressure().map_err(fail)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io;
    use std::thread::JoinHandle;

    fn no_thread(_: Box<dyn FnOnce() + Send>) -> io::Result<JoinHandle<()>> {
        Err(io::Error::other("fixture thread limit"))
    }

    #[cfg(all(test, target_os = "linux"))]
    mod signals {
        use super::*;
        use fastgate_exec::process::owned;

        #[test]
        fn a_signal_watcher_start_failure_blocks_launch_with_exit_3() {
            let found = start(
                || owned::install_watcher_with(no_thread),
                || panic!("a failed signal watcher must stop preparation"),
            );
            let Err(fault) = found else {
                panic!("preparation passed")
            };
            assert_eq!(fault.exit_code(), 3);
            assert!(
                fault.cause.contains("signal watcher")
                    && fault.cause.contains("fixture thread limit")
            );
        }
    }

    #[test]
    fn a_pressure_watcher_start_failure_blocks_launch_with_exit_3() {
        let found = start(|| Ok(()), || LoadWatch::start_with(no_thread));
        let Err(fault) = found else {
            panic!("preparation passed")
        };
        assert_eq!(fault.exit_code(), 3);
        assert!(
            fault.cause.contains("pressure watcher")
                && fault.cause.contains("fixture thread limit")
        );
    }
}
