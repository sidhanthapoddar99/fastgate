//! How many programs this process started that may write a file. What was read from a checkout holds
//! for as long as no such program ran since, so whoever keeps an answer keeps the [`Mark`] of the
//! moment before it was read, and asks the mark instead of a flag that each caller must set.
//!
//! Every start counts, because one that is left out makes an old answer look like a new one. So does
//! each wait in the queue, because other runs start their programs meanwhile. A program that only
//! answers a question, such as `git ls-files`, starts inside [`asking`] and does not count. A question
//! that is not started so costs a look too many and nothing else.

use std::cell::Cell;
use std::sync::atomic::{AtomicU64, Ordering};

static STARTED: AtomicU64 = AtomicU64::new(0);

thread_local! {
    static ASKING: Cell<bool> = const { Cell::new(false) };
}

/// A moment in the life of this process. The mark says nothing of a program that ran already when it
/// was taken, so a caller takes it once what it started before has ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mark(u64);

impl Mark {
    /// The moment when this process began, for what another process read before that.
    pub const BEGINNING: Self = Self(0);

    /// Takes the mark now. Take it before the look that it is kept with, so that a program which
    /// starts during the look counts too.
    pub fn now() -> Self {
        Self(STARTED.load(Ordering::SeqCst))
    }

    /// Whether this process started nothing since that may have written a file.
    pub fn quiet(self) -> bool {
        self == Self::now()
    }
}

/// Counts a start. Each place that starts a program calls it just before the program can run, and so
/// does one that hands work to a program that runs already.
pub fn count() {
    if !ASKING.get() {
        STARTED.fetch_add(1, Ordering::SeqCst);
    }
}

/// Whether this thread is [`asking`].
pub(crate) fn is_question() -> bool {
    ASKING.get()
}

/// Runs `start`, which starts a program on this thread that only answers a question and writes
/// nothing that a check reads. Its start does not count.
pub fn asking<T>(start: impl FnOnce() -> T) -> T {
    struct Before(bool);
    impl Drop for Before {
        fn drop(&mut self) {
            ASKING.set(self.0);
        }
    }
    let _before = Before(ASKING.replace(true));
    start()
}

#[cfg(all(test, unix))]
mod tests {
    use super::{Mark, asking};
    use crate::launch;
    use std::process::{Command, Stdio};
    use std::sync::Mutex;
    use std::time::Duration;

    /// Held by each test that starts programs without a pause, which would leave no quiet moment to
    /// another one.
    static BUSY: Mutex<()> = Mutex::new(());

    fn command() -> Command {
        let mut command = Command::new("true");
        command.stdin(Stdio::null());
        command
    }

    /// Whether `start` leaves the mark before it quiet in one of `tries`. Another test of this process
    /// may start a program at any moment, so one loud try says nothing.
    fn quiet_once(tries: u32, start: impl Fn()) -> bool {
        (0..tries).any(|_| {
            let before = Mark::now();
            start();
            before.quiet()
        })
    }

    /// For a start that must count: each try is made and starts a program, so there are few.
    fn ever_quiet(start: impl Fn()) -> bool {
        quiet_once(20, start)
    }

    #[test]
    fn every_way_to_start_a_program_counts_and_a_question_does_not() {
        let _turn = crate::sync::lock(&BUSY);
        let limit = Duration::from_secs(20);
        let ways: [(&str, &dyn Fn()); 5] = [
            ("spawn", &|| {
                launch::spawn(&mut command()).unwrap().wait().unwrap();
            }),
            ("output", &|| drop(launch::output(&mut command()).unwrap())),
            ("status", &|| {
                assert!(launch::status(&mut command()).unwrap().success())
            }),
            ("bounded", &|| {
                drop(launch::bounded(&mut command(), 64, limit).unwrap());
            }),
            ("detached", &|| launch::detached(&mut command()).unwrap()),
        ];
        for (name, start) in ways {
            assert!(!ever_quiet(start), "{name}");
            assert!(quiet_once(200, || asking(start)), "a question by {name}");
        }
    }

    #[test]
    fn a_question_leaves_what_starts_after_it_and_beside_it_counted() {
        let _turn = crate::sync::lock(&BUSY);
        let start = || drop(launch::output(&mut command()).unwrap());
        assert!(!ever_quiet(|| {
            asking(|| asking(start));
            start();
        }));
        assert!(!ever_quiet(|| asking(|| {
            std::thread::scope(|threads| drop(threads.spawn(start)));
        })));
        let fails = || {
            let _ = std::panic::catch_unwind(|| {
                asking(|| -> () { std::panic::resume_unwind(Box::new(())) })
            });
            start();
        };
        assert!(!ever_quiet(fails));
    }

    #[test]
    fn nothing_was_started_before_the_beginning() {
        launch::status(&mut command()).unwrap();
        assert!(!Mark::BEGINNING.quiet());
    }
}
