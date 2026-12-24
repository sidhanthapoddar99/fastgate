//! What a supervised program does counts as a start, whenever the mark before it was taken.

use super::capture_fallback::in_fallback;
use fastgate_base::started::Mark;
use fastgate_exec::process::capture::Session;
use fastgate_exec::process::owned::{Allow, WorkPhase};
use std::process::Command;
use std::sync::OnceLock;
use std::time::Duration;

const DEADLINE: Duration = Duration::from_secs(20);

/// A program waits at its gate until there is room for it, so a look at the files can begin after it
/// was started and before it runs.
#[test]
fn a_program_that_waited_at_its_gate_counts_when_it_runs() {
    in_fallback(
        "started::a_program_that_waited_at_its_gate_counts_when_it_runs",
        |folder| {
            let written = folder.join("written");
            let session = Session::new().expect("a session");
            let mut write = Command::new("sh");
            write
                .args(["-c", "echo now > \"$1\"", "write"])
                .arg(&written);
            let (before, waiting) = (Mark::now(), OnceLock::new());
            let check = |phase, _, open: Allow<'_>| {
                if phase == WorkPhase::Handoff {
                    waiting.set(Mark::now()).expect("one start");
                    assert!(!written.exists());
                }
                open()
            };
            let ran = session.run_checked(&write, DEADLINE, 1024, Some(&check));
            assert_eq!(ran.expect("the program ran").code, Some(0));
            assert!(written.exists());
            let waiting = waiting.get().expect("a mark before the program ran");
            assert_eq!([before.quiet(), waiting.quiet()], [false, false]);
            assert!(Mark::now().quiet());
        },
    );
}
