//! A step sees the environment it inherits, not the target's own `env`. So a value that the
//! target's own `env` hides from the target, but that a step reads, stays in the target's key.

use super::*;

/// A step that passes only while the inherited `VARIANT` is `first`. The target `t` sets its own
/// `VARIANT`, which hides the inherited one from the target.
const STEP: &str =
    "\n[step.s]\ncommand = ['sh', '-c', 'test \"$VARIANT\" = first']\ninputs = ['fixture.in']\n";

const OWN: &str = "env = { VARIANT = 'fixture' }";

/// `t` with `needs`, and `extra` after it.
fn configured(f: &Fixture, needs: &str, extra: &str) {
    f.configure(&format!(
        "{}{extra}",
        CONFIG.replace(OWN, &format!("{OWN}\n{needs}"))
    ));
}

fn run(f: &Fixture, target: &str, inherited: &str) -> Output {
    let mut command = f.command("one");
    command.env("VARIANT", inherited);
    command
        .args(["run", "--cache", "--json", target])
        .output()
        .unwrap()
}

/// The first value passes and its pass answers the same value; the second must start the step,
/// which fails.
fn the_step_sees_the_change(f: &Fixture, target: &str) {
    passed(run(f, target, "first"));
    let before = f.count();
    let again = passed(run(f, target, "first"));
    assert_eq!(f.count(), before, "the same value reuses the pass: {again}");
    let out = run(f, target, "second");
    assert_ne!(
        out.status.code(),
        Some(0),
        "a pass made with another value the step reads was reused: {}",
        stdout(&out)
    );
}

#[test]
fn a_value_the_targets_own_env_hides_from_it_but_its_step_reads_stays_in_the_key() {
    let f = Fixture::new();
    configured(&f, "needs = ['s']", STEP);
    the_step_sees_the_change(&f, "t");
}

#[test]
fn a_value_a_parents_step_reads_under_the_childs_own_env_stays_in_the_key() {
    let f = Fixture::new();
    let parent =
        "\n[target.whole]\nboundary = 'suite'\nrunner = 'parts'\nparts = ['t']\nneeds = ['s']\n";
    configured(&f, "selection = 'opt-in'", &format!("{STEP}{parent}"));
    the_step_sees_the_change(&f, "whole");
}

#[test]
fn a_value_the_targets_own_env_hides_and_no_step_reads_keeps_the_pass() {
    let f = Fixture::new();
    passed(run(&f, "t", "first"));
    let before = f.count();
    let report = passed(run(&f, "t", "second"));
    assert_eq!(f.count(), before, "{report}");
    assert_reused(&report, &["t"]);
}

#[test]
fn a_value_a_step_sets_itself_keeps_the_pass_when_the_inherited_one_changes() {
    let f = Fixture::new();
    let own = STEP.replace("inputs =", "env = { VARIANT = 'first' }\ninputs =");
    configured(&f, "needs = ['s']", &own);
    passed(run(&f, "t", "first"));
    let before = f.count();
    let report = passed(run(&f, "t", "second"));
    assert_eq!(f.count(), before, "{report}");
    assert_reused(&report, &["t"]);
}
