//! How long Cargo waited on its file locks, from what it prints to stderr while it runs: a
//! `Blocking waiting for file lock` line starts a wait, and the next line Cargo prints, or its
//! end, closes it. The close is read when that line arrives, so a wait includes the moment from
//! taking the lock to Cargo's next line.

use fastgate_base::sync::lock;
use fastgate_exec::process::drain::Watch;
use fastgate_run::contract::RunCtx;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Runs one Cargo command with its stderr watched, then counts the time it waited on a lock in
/// the target's lock wait, whatever the command's outcome.
pub(super) fn watched<T>(ctx: &RunCtx<'_>, run: impl FnOnce(Watch) -> T) -> T {
    let watch = Arc::new(LockWatch::default());
    let out = run(watch.watcher());
    ctx.launcher.waited_on_lock(watch.finish(Instant::now()));
    out
}

/// The words Cargo prints before it blocks on its package cache, build or artifact lock.
const BLOCKED: &[u8] = b"Blocking waiting for file lock";

/// Whether Cargo, which printed `stderr`, waited for a build of another Cargo in the same folder. The
/// package cache is free again as soon as the other one has read its packages.
pub(crate) fn blocked(stderr: &str) -> bool {
    let holds = |line: &str| line.as_bytes().windows(BLOCKED.len()).any(|w| w == BLOCKED);
    let mut lines = stderr.lines();
    lines.any(|line| holds(line) && !line.ends_with("package cache"))
}

/// The most of one line kept while it arrives: Cargo's lock line is short, and a longer line is
/// another message.
const LINE: usize = 512;

/// One Cargo command's stderr, read as it arrives.
#[derive(Debug, Default)]
pub(super) struct LockWatch(Mutex<State>);

#[derive(Debug, Default)]
struct State {
    /// The start of the line not yet ended.
    line: Vec<u8>,
    /// When the last lock line arrived, while no line has followed it.
    blocked_since: Option<Instant>,
    waited: Duration,
}

impl LockWatch {
    /// A watcher for the launcher, which shows it each piece of stderr the moment it is read.
    pub(super) fn watcher(self: &Arc<Self>) -> Watch {
        let watch = Arc::clone(self);
        Arc::new(move |piece| watch.feed(piece, Instant::now()))
    }

    fn feed(&self, piece: &[u8], at: Instant) {
        self.state().feed(piece, at);
    }

    /// The time Cargo waited, counting a wait still open as lasting until `end`.
    pub(super) fn finish(&self, end: Instant) -> Duration {
        let mut state = self.state();
        if let Some(since) = state.blocked_since.take() {
            state.waited += end.saturating_duration_since(since);
        }
        state.waited
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        lock(&self.0)
    }
}

impl State {
    fn feed(&mut self, piece: &[u8], at: Instant) {
        for part in piece.split_inclusive(|byte| *byte == b'\n') {
            if self.line.is_empty()
                && let Some(since) = self.blocked_since.take()
            {
                self.waited += at.saturating_duration_since(since);
            }
            let room = LINE.saturating_sub(self.line.len());
            self.line.extend_from_slice(&part[..part.len().min(room)]);
            if part.ends_with(b"\n") {
                if self.line.windows(BLOCKED.len()).any(|w| w == BLOCKED) {
                    self.blocked_since = Some(at);
                }
                self.line.clear();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn only_a_wait_for_a_folder_is_a_wait_for_another_build() {
        let line = |lock: &str| format!("    Blocking waiting for file lock on {lock}\n");
        assert!(blocked(&line("build directory")));
        assert!(blocked(&line("artifact directory")));
        assert!(!blocked(&line("package cache")));
        assert!(blocked(&(line("package cache") + &line("build directory"))));
        assert!(!blocked("   Compiling a v0.1.0\n"));
    }

    #[test]
    fn a_lock_wait_lasts_from_its_line_to_the_next_line() {
        let t0 = Instant::now();
        let watch = LockWatch::default();
        watch.feed(b"    Updating crates.io index\n", t0);
        watch.feed(
            b"    Blocking waiting for file lock on build directory\n",
            t0 + ms(100),
        );
        watch.feed(b"   Compiling fixture v0.1.0\n", t0 + ms(1_100));
        watch.feed(b"    Finished `test` profile\n", t0 + ms(2_000));
        assert_eq!(watch.finish(t0 + ms(2_100)), ms(1_000));
    }

    #[test]
    fn several_waits_add_up_and_an_open_one_ends_with_cargo() {
        let t0 = Instant::now();
        let watch = LockWatch::default();
        watch.feed(b"    Blocking waiting for file lock on package cache\n", t0);
        watch.feed(
            b"    Blocking waiting for file lock on build directory\n",
            t0 + ms(200),
        );
        watch.feed(b"   Compiling a\n", t0 + ms(500));
        watch.feed(
            b"    Blocking waiting for file lock on artifact directory\n",
            t0 + ms(600),
        );
        assert_eq!(watch.finish(t0 + ms(1_000)), ms(200 + 300 + 400));
    }

    #[test]
    fn a_lock_line_split_across_reads_counts_from_its_end_and_nothing_else_waits() {
        let t0 = Instant::now();
        let watch = LockWatch::default();
        watch.feed(b"    Blocking waiting for fi", t0);
        watch.feed(b"le lock on build directory\n   Comp", t0 + ms(50));
        // The rest of the next line, not a line of its own, does not end the wait again.
        watch.feed(b"iling a\n", t0 + ms(400));
        assert_eq!(watch.finish(t0 + ms(900)), Duration::ZERO);

        let quiet = LockWatch::default();
        quiet.feed(b"   Compiling a\n    Finished\n", t0);
        assert_eq!(
            quiet.finish(t0 + ms(500)),
            Duration::ZERO,
            "Cargo never blocked"
        );
    }

    #[test]
    fn a_lock_line_and_the_next_in_one_read_waited_no_measurable_time() {
        let t0 = Instant::now();
        let watch = LockWatch::default();
        watch.feed(
            b"    Blocking waiting for file lock on build directory\n   Compiling a\n",
            t0,
        );
        assert_eq!(watch.finish(t0 + ms(800)), Duration::ZERO);
    }
}
