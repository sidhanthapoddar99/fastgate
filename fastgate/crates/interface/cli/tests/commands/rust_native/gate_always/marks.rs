//! The pass of a unit that always runs answers only for the unit's last start, whatever ended it.

use super::{Always, Beside, PROBE, SCAN, fs, kept};
use crate::common::busy::{Busy, piped, tickets, until_beside};
use crate::common::interrupt::{interrupt_when, output_within};
use crate::common::{assert_json_exit, git};
use fastgate_base::test_wait::HUNG;
use std::path::{Path, PathBuf};
use std::process::Output;

/// The first unit that starts while the folder outside holds `hold` waits until its `held` is gone.
/// While that folder holds `left`, a unit leaves a process running.
const LINES: &str = r#"if mv "$1/hold" "$1/held" 2>/dev/null; then
  while test -e "$1/held"; do sleep 0.05; done
fi
if test -e "$1/left"; then sleep 60 </dev/null >/dev/null 2>&1 & fi
"#;

/// A unit fails in a checkout that holds `private/red`, so a run beside it in another one does not.
const ASK: &str = "test ! -e private/red || exit 1; sh ask.sh {at}; ";

struct Held(Always);

impl Held {
    fn new() -> Self {
        Self(Always::asking(ASK, LINES))
    }

    fn mark(&self, name: &str) -> PathBuf {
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

/// A second worktree of the project at `root`, and the folder that holds it.
fn worktree(root: &Path) -> (tempfile::TempDir, PathBuf) {
    let beside = tempfile::tempdir().unwrap();
    let other = beside.path().join("other");
    let add = ["worktree", "add", "-q", "--detach", other.to_str().unwrap()];
    git(root, &add);
    (beside, other)
}

const RUNS: [&[&str]; 3] = [
    &["run", SCAN, PROBE, "--json"],
    &["run", SCAN, PROBE, "--no-cache", "--json"],
    &["gate", "--all", "--no-cache", "--json"],
];

/// The start of a unit ends its pass in this checkout, however the run ends.
#[test]
fn a_run_stopped_after_a_unit_started_leaves_it_no_pass() {
    let held = Held::new();
    // Nothing starts in a run that is stopped while it waits for the queue.
    let busy = Busy::new(&held.0.sample);
    for args in RUNS {
        let before = tickets(&held.0.sample);
        interrupt_when(&mut kept(&held.0.sample, args), || {
            tickets(&held.0.sample) != before
        });
    }
    busy.free();
    for args in RUNS {
        held.0.at_once("before the stopped run");
        held.interrupt(args);
        // The unit that had not started kept its pass, but a gate with work left runs both.
        held.0.runs_again("a unit had started");
    }
}

/// A run in another worktree, where every file has other times, starts nothing here. Its end that is
/// not green ends the passes of this checkout: a red unit, and a green one that ends as not run
/// because it left a process behind.
fn an_end_in_another_worktree_leaves_no_pass(mark: &str, exit: i32) {
    let held = Held::new();
    let (_beside, other) = worktree(held.0.sample.dir.path());
    for args in RUNS {
        held.0.at_once("before the run in the other worktree");
        fs::write(held.mark(mark), "").unwrap();
        let mut run = kept(&held.0.sample, args);
        let run = run.env("FG_TEST_SHORT_RETIREMENT", "1").current_dir(&other);
        assert_json_exit(&run.output().unwrap(), exit);
        fs::remove_file(held.mark(mark)).unwrap();
        held.0.runs_again(&format!("{mark}, {args:?}"));
    }
}

#[test]
fn a_red_run_in_another_worktree_ends_the_pass_too() {
    an_end_in_another_worktree_leaves_no_pass("red", 1);
}

#[test]
fn a_unit_that_leaves_a_process_behind_in_another_worktree_ends_the_pass_too() {
    an_end_in_another_worktree_leaves_no_pass("left", 3);
}

/// While a unit runs for a gate, the same unit ends in another run. The gate's green result is then
/// not kept when the other run was red, in whichever checkout, or started later in the same one.
#[test]
fn a_green_unit_keeps_no_pass_when_another_run_ended_it_meanwhile() {
    let held = Held::new();
    let root = held.0.sample.dir.path();
    let (_beside, other) = worktree(root);
    // The first run holds the queue, so the other one gets a queue of its own.
    let queue = crate::common::fixture::runtime();
    // What a gate starts for its units.
    let run = ["run", SCAN, PROBE, "--no-fail-fast", "--json"];
    let gates = [&run[..], &["--keeps-always"]].concat();
    let beside: [Option<(&Path, i32)>; 3] = [None, Some((&other, 1)), Some((root, 0))];
    for between in beside {
        fs::write(held.mark("hold"), "").unwrap();
        let mut gate = piped(&mut kept(&held.0.sample, &gates));
        until_beside(&mut gate, "a unit of the gate runs", || {
            held.mark("held").exists()
        });
        if let Some((at, exit)) = between {
            // The first run's other unit may still be running, so only this checkout is red.
            let red = at.join("private/red");
            if exit != 0 {
                fs::create_dir_all(at.join("private")).unwrap();
                fs::write(&red, "").unwrap();
            }
            let mut run = kept(&held.0.sample, &run);
            let out = run
                .current_dir(at)
                .env("FASTGATE_PRIVATE_QUEUE", queue.path())
                .output();
            assert_json_exit(&out.unwrap(), exit);
            let _ = fs::remove_file(red);
        }
        fs::remove_file(held.mark("held")).unwrap();
        let out = output_within(gate, HUNG, "the gate did not end");
        assert_json_exit(&out, 0);
        match between {
            None => drop(held.0.at_once("no other run came between")),
            Some(_) => held.0.runs_again("another run of the unit came between"),
        }
    }
}
/// The script of the recipe, which makes a file that Git ignores.
const MAKES: &str = "echo made > private/made.txt\n";

/// Both units need a recipe that runs the script `ask.sh`.
fn needing_a_recipe() -> Always {
    Always::beside(&Beside {
        lines: MAKES,
        recipe: Some("run: [/bin/sh, ask.sh]\nreads: [ask.sh]\nwrites: [private/made.txt]\n"),
        ..Beside::default()
    })
}

impl Always {
    /// Runs `act` while the recipe's script is broken. Afterwards every file is as it was, so only
    /// what ran meanwhile can end a pass.
    fn while_broken(&self, act: impl FnOnce()) {
        self.write("ask.sh", "exit 1\n");
        act();
        self.write("ask.sh", MAKES);
    }
}

#[test]
fn a_recipe_that_failed_ends_every_pass_that_needs_it() {
    let always = needing_a_recipe();
    for args in RUNS {
        always.gate(0);
        always.while_broken(|| ());
        always.at_once(&format!("the passes answer before {args:?}"));
        let before = always.runs();
        always.while_broken(|| drop(always.json(args, 3)));
        let after = always.runs();
        assert_eq!(after, before, "the recipe keeps the units from starting");
        always.runs_again(&format!("the recipe had failed in {args:?}"));
    }
}

/// The unit that the run selected gets a new pass, so the gate starts both only when the other one,
/// which the run did not select, has lost its own.
#[test]
fn a_recipe_that_failed_ends_the_pass_of_a_unit_that_the_run_did_not_select() {
    let always = needing_a_recipe();
    let probe = ["run", PROBE, "--keeps-always", "--json"];
    for breaks in [false, true] {
        always.while_broken(|| {
            if breaks {
                always.json(&["run", PROBE, "--json"], 3);
            }
        });
        always.json(&probe, 0);
        match breaks {
            false => drop(always.at_once("both units have a pass")),
            true => always.runs_again("the recipe of the other unit had failed"),
        }
    }
}
