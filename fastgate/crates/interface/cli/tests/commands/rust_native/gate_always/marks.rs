//! The pass of a unit that always runs answers only for the unit's last start, whatever ended it.

use super::{Always, fs, kept};
use crate::common::busy::{Busy, piped, tickets, until};
use crate::common::interrupt::{interrupt_when, output_within};
use crate::common::{assert_json_exit, git};
use std::path::Path;
use std::process::Output;
use std::time::Duration;

/// The first unit that starts while the folder outside holds `hold` waits until its `held` is gone.
/// While that folder holds `left`, a unit leaves a process running.
const LINES: &str = r#"if mv "$1/hold" "$1/held" 2>/dev/null; then
  while test -e "$1/held"; do sleep 0.05; done
fi
if test -e "$1/left"; then sleep 60 </dev/null >/dev/null 2>&1 & fi
"#;

struct Held(Always);

impl Held {
    fn new() -> Self {
        Self(Always::asking("sh ask.sh {at}; ", LINES))
    }

    fn mark(&self, name: &str) -> std::path::PathBuf {
        self.0.outside.path().join(name)
    }

    /// Interrupts the run of `args` once a unit of it has started.
    fn interrupt(&self, args: &[&str]) -> Output {
        fs::write(self.mark("hold"), "").unwrap();
        let held = self.mark("held");
        let out = interrupt_when(&mut kept(&self.0.sample, args), || held.exists());
        fs::remove_file(held).unwrap();
        out
    }
}

const RUNS: [&[&str]; 3] = [
    &["run", "scan", "probe", "--json"],
    &["run", "scan", "probe", "--no-cache", "--json"],
    &["gate", "--all", "--no-cache", "--json"],
];

#[test]
fn a_run_stopped_after_a_unit_started_leaves_it_no_pass() {
    let held = Held::new();
    for args in RUNS {
        held.0.at_once("before the stopped run");
        held.interrupt(args);
        // The unit that had not started kept its pass, but a gate with work left runs both.
        held.0.runs_again("a unit had started");
    }
}

/// The unit ends green, and its target ends as not run.
#[test]
fn a_unit_that_leaves_a_process_behind_has_no_pass() {
    let held = Held::new();
    for args in RUNS {
        held.0.at_once("before the run with a leftover");
        fs::write(held.mark("left"), "").unwrap();
        let mut run = kept(&held.0.sample, args);
        run.env("FG_TEST_SHORT_RETIREMENT", "1");
        assert_json_exit(&run.output().unwrap(), 3);
        fs::remove_file(held.mark("left")).unwrap();
        held.0.runs_again("a unit left a process");
    }
}

#[test]
fn a_run_stopped_while_it_waits_for_the_queue_keeps_every_pass() {
    let held = Held::new();
    let busy = Busy::new(&held.0.sample);
    for args in RUNS {
        let before = tickets(&held.0.sample);
        interrupt_when(&mut kept(&held.0.sample, args), || {
            tickets(&held.0.sample) != before
        });
    }
    busy.free();
    held.0.at_once("nothing had started");
}

/// While a unit runs for a gate, the same unit ends in another run. The gate's green result is then
/// not kept when the other run was red, in whichever checkout, or started later in the same one.
#[test]
fn a_green_unit_keeps_no_pass_when_another_run_ended_it_meanwhile() {
    let held = Held::new();
    let root = held.0.sample.dir.path();
    let beside = tempfile::tempdir().unwrap();
    let other = beside.path().join("other");
    let add = ["worktree", "add", "-q", "--detach", other.to_str().unwrap()];
    git(root, &add);
    // The first run holds the queue, so the other one gets a queue of its own.
    let queue = tempfile::tempdir().unwrap();
    // What a gate starts for its units.
    let run = ["run", "scan", "probe", "--no-fail-fast", "--json"];
    let gates = [&run[..], &["--keeps-always"]].concat();
    let beside: [Option<(&Path, i32)>; 3] = [None, Some((&other, 1)), Some((root, 0))];
    for between in beside {
        fs::write(held.mark("hold"), "").unwrap();
        let gate = piped(&mut kept(&held.0.sample, &gates));
        until("a unit of the gate runs", || held.mark("held").exists());
        if let Some((at, exit)) = between {
            if exit != 0 {
                fs::write(held.0.red(), "").unwrap();
            }
            let mut run = kept(&held.0.sample, &run);
            let out = run
                .current_dir(at)
                .env("FASTGATE_PRIVATE_QUEUE", queue.path())
                .output();
            assert_json_exit(&out.unwrap(), exit);
            let _ = fs::remove_file(held.0.red());
        }
        fs::remove_file(held.mark("held")).unwrap();
        let out = output_within(gate, Duration::from_secs(60), "the gate did not end");
        assert_json_exit(&out, 0);
        match between {
            None => drop(held.0.at_once("no other run came between")),
            Some(_) => held.0.runs_again("another run of the unit came between"),
        }
    }
}
