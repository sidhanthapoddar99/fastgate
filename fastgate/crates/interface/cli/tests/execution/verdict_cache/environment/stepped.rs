//! A step sees the environment it inherits, not the target's own `env`. So a value that the
//! target's own `env` hides from the target, but that a step reads, stays in the target's key.

use super::*;

/// The suite with its check `t`, in the older form, which has steps.
const CONFIG: &str = r#"
[boundary.suite]
paths = ["reporter", "suite.sh", "ambient", "compose.yaml"]
uses = ["support"]

[boundary.support]
paths = ["shared.in"]

[target.t]
boundary = "suite"
runner = "command"
command = ["./reporter"]
junit = true
parallel = false
cache-inputs = "declared"
path-independent = true
reads = ["fixture.in", "optional.in", "node_modules/.package-lock.json", "db-image.lock", "migrations/**", "package-lock.json"]
env = { VARIANT = 'fixture' }
"#;

/// A step that passes only while the inherited `VARIANT` is `first`. The target `t` sets its own
/// `VARIANT`, which hides the inherited one from the target.
const STEP: &str =
    "\n[step.s]\ncommand = ['sh', '-c', 'test \"$VARIANT\" = first']\ninputs = ['fixture.in']\n";

const OWN: &str = "env = { VARIANT = 'fixture' }";

/// `t` with `needs`, and `extra` after it.
fn configured(needs: &str, extra: &str) -> Fixture {
    older(&CONFIG.replace(OWN, &format!("{OWN}\n{needs}")), extra)
}

fn older(suite: &str, extra: &str) -> Fixture {
    let f = Fixture::without_config();
    commit_config(f.root(), &format!("{suite}{extra}"));
    f
}

fn run(f: &Fixture, target: &str, inherited: &str) -> Output {
    inheriting(f, target, Some(inherited))
}

/// Runs `target` with `inherited` as the `VARIANT` around fastgate, or with none.
fn inheriting(f: &Fixture, target: &str, inherited: Option<&str>) -> Output {
    let mut command = f.command("one");
    match inherited {
        Some(value) => command.env("VARIANT", value),
        None => command.env_remove("VARIANT"),
    };
    command
        .args(["run", "--cache", "--json", target])
        .output()
        .unwrap()
}

/// The first value passes and its pass answers the same value; the second must start the step,
/// which fails and blocks the target.
fn the_step_sees_the_change(f: &Fixture, target: &str) {
    passed(run(f, target, "first"));
    let before = f.count();
    let again = passed(run(f, target, "first"));
    assert_eq!(f.count(), before, "the same value reuses the pass: {again}");
    crate::common::assert_step_blocked(&run(f, target, "second"), "s", target);
}

#[test]
fn a_value_the_targets_own_env_hides_from_it_but_its_step_reads_stays_in_the_key() {
    let f = configured("needs = ['s']", STEP);
    the_step_sees_the_change(&f, "t");
}

#[test]
fn a_value_a_parents_step_reads_under_the_childs_own_env_stays_in_the_key() {
    let parent =
        "\n[target.whole]\nboundary = 'suite'\nrunner = 'parts'\nparts = ['t']\nneeds = ['s']\n";
    let f = configured("selection = 'opt-in'", &format!("{STEP}{parent}"));
    the_step_sees_the_change(&f, "whole");
}

#[test]
fn a_value_the_targets_own_env_hides_and_no_step_reads_keeps_the_pass() {
    let f = Fixture::new();
    passed(run(&f, CHECK, "first"));
    let before = f.count();
    let report = passed(run(&f, CHECK, "second"));
    assert_eq!(f.count(), before, "{report}");
    assert_reused(&report, &[CHECK]);
}

#[test]
fn a_value_a_step_sets_itself_keeps_the_pass_when_the_inherited_one_changes() {
    let own = STEP.replace("inputs =", "env = { VARIANT = 'first' }\ninputs =");
    let f = configured("needs = ['s']", &own);
    passed(run(&f, "t", "first"));
    let before = f.count();
    let report = passed(run(&f, "t", "second"));
    assert_eq!(f.count(), before, "{report}");
    assert_reused(&report, &["t"]);
}

/// How many requests the sample's queue has numbered.
fn tickets(f: &Fixture) -> String {
    fs::read_to_string(f.sample.runtime().join("fastgate/queue/v5/seq")).unwrap_or_default()
}

/// A step's launch sets `TMPDIR` itself, so the target's own `TMPDIR` hides nothing from it, and
/// the starter's key, made before any lease, matches the one its worker stored.
#[test]
fn a_target_s_own_tmpdir_with_a_step_answers_before_the_queue_when_metered() {
    let own = "VARIANT = 'fixture', TMPDIR = '/tmp'";
    let config = CONFIG.replace(OWN, &format!("env = {{ {own} }}\nneeds = ['s']"));
    let f = older(&config, STEP);
    let ram = f.sample.runtime();
    let run = || {
        let mut command = f.command("one");
        command
            .env("FASTGATE_TMPFS_DIR", &ram)
            .env("VARIANT", "first");
        passed(
            command
                .args(["run", "--cache", "--json", "t"])
                .output()
                .unwrap(),
        )
    };
    run();
    let before = (f.count(), tickets(&f));
    let report = run();
    assert_eq!(
        (f.count(), tickets(&f)),
        before,
        "the pass answers before the queue: {report}"
    );
    assert_reused(&report, &["t"]);
}

/// An absent value and an empty one differ for a step that asks whether the name is set.
#[test]
fn a_value_the_step_inherits_going_from_absent_to_empty_stays_in_the_key() {
    let unset = STEP.replace("test \"$VARIANT\" = first", "test -z \"${VARIANT+set}\"");
    assert_ne!(unset, STEP);
    let f = configured("needs = ['s']", &unset);
    passed(inheriting(&f, "t", None));
    let before = f.count();
    let again = passed(inheriting(&f, "t", None));
    assert_eq!(
        f.count(),
        before,
        "the same absence reuses the pass: {again}"
    );
    crate::common::assert_step_blocked(&inheriting(&f, "t", Some("")), "s", "t");
}

/// In strict mode a step inherits only what the tool list and `pass-env` name, so a value it never
/// sees keeps the pass, and one that `pass-env` lets through does not.
#[test]
fn in_strict_mode_only_a_value_pass_env_lets_through_to_the_step_stays_in_the_key() {
    let check = "test \"${VARIANT-unset}\" != second";
    let not_second = STEP.replace("test \"$VARIANT\" = first", check);
    assert_ne!(not_second, STEP);
    for pass_env in [false, true] {
        let cache = match pass_env {
            true => "[cache]\nenv-mode = 'strict'\npass-env = ['VARIANT']\n",
            false => "[cache]\nenv-mode = 'strict'\n",
        };
        let f = configured("needs = ['s']", &format!("{not_second}\n{cache}"));
        passed(run(&f, "t", "first"));
        let before = f.count();
        let out = run(&f, "t", "second");
        if pass_env {
            crate::common::assert_step_blocked(&out, "s", "t");
        } else {
            let report = passed(out);
            assert_eq!(f.count(), before, "the step never sees the value: {report}");
            assert_reused(&report, &["t"]);
        }
    }
}
