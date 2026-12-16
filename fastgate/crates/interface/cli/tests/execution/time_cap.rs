//! A command that runs past its time cap.

use crate::common::{Sample, code, guard_off};

/// fastgate stops the target's whole group at the cap, and the group's memory counts go with it.
/// They are read before that, so the run knows that the time ended the command, not the memory.
#[test]
fn a_command_stopped_at_its_time_cap_is_red_and_says_so() {
    if guard_off() {
        return;
    }
    let (doc, out) = stopped_at_cap("0");
    assert_eq!(doc["machine"]["load_max"], 0.0, "{doc}");
    assert_eq!(doc["machine"]["over_full"], false, "{doc}");
    assert_eq!(code(&out), 1, "{doc}");
    assert_eq!(doc["verdict"]["state"], "red", "{doc}");
    let failures = doc["failures"].to_string();
    assert!(failures.contains("stopped at its time cap"), "{doc}");
}

#[test]
fn a_command_stopped_on_an_over_full_machine_is_unjudged() {
    if guard_off() {
        return;
    }
    let (doc, out) = stopped_at_cap("2");
    assert_eq!(doc["machine"]["load_max"], 2.0, "{doc}");
    assert_eq!(code(&out), 3, "{doc}");
    assert_eq!(doc["verdict"]["state"], "could_not_run", "{doc}");
    assert!(crate::common::assert_timeout(&doc, code(&out), "slow"));
}

fn stopped_at_cap(load: &str) -> (serde_json::Value, std::process::Output) {
    let sample = Sample::new();
    sample.write(
        "fastgate.toml",
        &crate::common::bounded(
            "[target.slow]\nrunner = \"command\"\ncommand = [\"sleep\", \"60\"]\nbudget = \"1s\"\n",
        ),
    );
    sample.json_env(&["run", "slow"], &[("FG_TEST_LOAD_PER_CPU", load)])
}
