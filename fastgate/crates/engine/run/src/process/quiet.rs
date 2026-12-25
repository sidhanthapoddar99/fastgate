//! A target's end is proved by showing that this process has no child left. Threads that make and
//! end a service's copies start children of the same process beside the tests, so a proof waits for
//! the commands that run already, and none starts while a proof is made. Without this, a proof that
//! meets such a command finds a child that it does not know, and may kill it.
use std::sync::{PoisonError, RwLock};

/// A proof that waits goes first: this lock lets in no new command meanwhile.
static COMMANDS: RwLock<()> = RwLock::new(());

/// Runs one command of a resource. A server that stays on is none, because a proof knows it by its
/// scope.
pub(crate) fn command<T>(run: impl FnOnce() -> T) -> T {
    let _shared = COMMANDS.read().unwrap_or_else(PoisonError::into_inner);
    run()
}

/// Makes a proof about every child of this process, while no command of a resource runs.
pub(crate) fn proof<T>(prove: impl FnOnce() -> T) -> T {
    let _alone = COMMANDS.write().unwrap_or_else(PoisonError::into_inner);
    prove()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    /// Four hands that always have a next command, as while many copies are ended.
    #[test]
    fn a_proof_waits_for_the_commands_that_run_and_not_for_the_next_ones() {
        const COMMAND: Duration = Duration::from_millis(40);
        let (running, over) = (AtomicUsize::new(0), AtomicBool::new(false));
        let hand = || {
            while !over.load(Ordering::Acquire) {
                command(|| {
                    running.fetch_add(1, Ordering::AcqRel);
                    std::thread::sleep(COMMAND);
                    running.fetch_sub(1, Ordering::AcqRel);
                });
            }
        };
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(hand);
            }
            while running.load(Ordering::Acquire) == 0 {
                std::thread::yield_now();
            }
            let began = Instant::now();
            for _ in 0..5 {
                assert_eq!(proof(|| running.load(Ordering::Acquire)), 0);
            }
            let took = began.elapsed();
            over.store(true, Ordering::Release);
            assert!(took < COMMAND * 25, "five proofs waited {took:?}");
        });
    }
}
