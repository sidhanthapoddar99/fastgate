//! Reuse never changes how a target's command runs. With no flag, nothing traces a target that
//! declares no inputs, because a program that looks for a tracer, as a leak checker or a debugger
//! test does, then fails or hangs. And no run keeps its checkout's lock exclusively while a
//! command runs, because the command may take the same lock shared, as CTL's test scripts do.

use crate::common::{LIGHT_JOBS, Sample, code, guard_off};
use std::fs;

/// The step every CTL test script runs first: take the checkout's lock shared, and wait for it.
/// The budget turns a wait on its own run into a red verdict instead of a hang. `twin` is the
/// same target under another name, so the many-target run below has no pass to reuse.
const SHARES_THE_CHECKOUT: &str = r#"[target.ctlish]
runner = "command"
budget = "10s"
command = ["bash", "-c", 'own=$(git rev-parse --absolute-git-dir); exec {fd}>>"$own/fastgate-checkout.lock"; flock -s "$fd" || exit 9; echo ok']

[target.twin]
runner = "command"
budget = "10s"
command = ["bash", "-c", 'own=$(git rev-parse --absolute-git-dir); exec {fd}>>"$own/fastgate-checkout.lock"; flock -s "$fd" || exit 9; echo ok']

[target.plain]
runner = "command"
command = ["true"]
"#;

/// A program that passes only when nothing traces it.
const LOOKS_FOR_A_TRACER: &str = r#"[target.untraced]
runner = "command"
budget = "20s"
command = ["sh", "-c", 'grep -q "^TracerPid:[[:space:]]*0$" /proc/self/status']
"#;

fn guarded() -> [(&'static str, &'static str); 3] {
    [
        ("FASTGATE_GUARD", "required"),
        ("FASTGATE_CACHE_SAMPLE_BPS", "0"),
        LIGHT_JOBS,
    ]
}

#[test]
fn a_command_that_shares_the_checkout_lock_passes_with_and_without_reuse() {
    if guard_off() {
        return;
    }
    let s = Sample::new();
    fs::write(s.dir.path().join("fastgate.toml"), SHARES_THE_CHECKOUT).unwrap();
    // One target runs on its own; two run on the many-target path, which plans every lookup first.
    for args in [
        &["ctlish"][..],
        &["ctlish", "--cache"],
        &["ctlish", "--cache"],
        &["twin", "plain", "--cache"],
    ] {
        let (doc, out) = s.json_env(&[&["run"][..], args].concat(), &guarded());
        assert_eq!(code(&out), 0, "{args:?}: {doc}");
        for target in doc["targets"].as_array().unwrap() {
            assert_eq!(target["status"], "passed", "{args:?}: {doc}");
        }
        if args[0] == "twin" {
            let notes = doc["cache"].as_array().unwrap();
            let twin = notes.iter().find(|note| note["target"] == "twin");
            assert_ne!(twin.unwrap()["decision"], "hit", "the twin ran: {doc}");
        }
    }
}

#[test]
fn a_program_that_looks_for_a_tracer_passes_with_no_flag() {
    if guard_off() {
        return;
    }
    let s = Sample::new();
    fs::write(s.dir.path().join("fastgate.toml"), LOOKS_FOR_A_TRACER).unwrap();
    for _ in 0..2 {
        let (doc, out) = s.json_env(&["run", "untraced"], &guarded());
        assert_eq!(code(&out), 0, "{doc}");
        assert_eq!(doc["targets"][0]["status"], "passed", "{doc}");
        assert_eq!(doc["cache"][0]["decision"], "unkeyable", "{doc}");
    }
}
