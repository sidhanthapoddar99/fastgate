//! What a run held of the machine, as its report and its row in the history say it.

use super::*;
use crate::commands::schemas::{bundled, check, validator};
use crate::common::Sample;
use serde_json::{Value, json};

fn held(s: &Sample, run: &str, threads: &str) -> Bg {
    let sized = ["queue", "exec", "--run", run, "--threads", threads];
    let hold = super::super::held::hold_script();
    let work = ["--memory", "128MiB", "--", "/bin/bash", "-c", &hold];
    Bg::held(s, &[&sized[..], &work].concat(), &[FIXED])
}

/// Two runs hold all 16 threads. The one with a single thread ends, so the run starts on it, and
/// then the other one, so the run gets the threads of the whole machine, because a target that names
/// no number may use them all.
#[test]
fn a_run_that_waits_starts_and_grows_says_so_in_its_report_and_in_the_history() {
    if crate::common::guard_off() {
        return;
    }
    let s = sample();
    crate::common::write_project(s.dir.path().join("fastgate.toml"), GROW).unwrap();
    let (one, others) = (held(&s, "one", "1"), held(&s, "others", "15"));
    let ready = start_signal(&s);
    let run = s
        .command()
        .env(FIXED.0, FIXED.1)
        .env("FG_TEST_THREAD_MEMORY_MIB", "256")
        .args(["run", "--no-cache", "--json", "first", "second"])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    super::super::settles(&s, 2, 1);
    drop(one);
    let started = wait_for_first(ready);
    let queue = super::super::settles(&s, 2, 0);
    drop(others);
    let output = run.wait_with_output().unwrap();
    let doc: Value = serde_json::from_slice(&output.stdout).expect("a document");
    assert!(started && output.status.success(), "{doc}");
    check(&validator(&bundled("run.json")), &doc, "run.json");

    let entries = doc["widths"]["entries"].as_array().expect("its entries");
    let told = |at: usize| {
        let entry = &entries[at];
        let saw = &entry["queue_saw"];
        assert_eq!(saw["busy"], Value::Null, "this queue measures no time");
        json!([entry["kind"], entry["threads"], saw["granted"]])
    };
    assert_eq!(told(0), json!(["waited", 0, 16.0]), "{doc:#}");
    assert_eq!(told(1), json!(["started", 1, 15.0]), "{doc:#}");
    assert_eq!(told(2), json!(["changed", 16, 0.0]), "{doc:#}");
    let at = |at: usize| entries[at]["at_ms"].as_u64().expect("a time");
    let whole = doc["verdict"]["elapsed_ms"].as_u64().expect("elapsed");
    assert!(at(0) < at(1) && at(1) < at(2) && at(2) <= whole, "{doc:#}");

    // The queue and the grant say the same.
    let of = |field: &str| entries[1][field].clone();
    assert_eq!(doc["admission"]["threads"], of("threads"));
    assert_eq!(doc["admission"]["memory_bytes"], of("memory_bytes"));
    let running = queue["running"].as_array().expect("runs");
    let own = running.iter().find(|run| run["run"] == doc["run_id"]);
    assert_eq!(own.expect("the run")["threads"], of("threads"), "{queue}");
    let id = doc["run_id"].as_str().expect("an ID");
    let kept = fastgate_analytics::commands::find(&s.history(), id).expect("a read");
    assert_eq!(json!(kept[0].widths), doc["widths"]);
}

/// Its numbers would be those of the run that holds the grant.
#[test]
fn a_run_inside_another_run_has_no_widths_of_its_own() {
    if crate::common::guard_off() {
        return;
    }
    let s = sample();
    let target = "[target.t]\nrunner = 'command'\ncommand = ['true']\n";
    crate::common::write_project(s.dir.path().join("fastgate.toml"), target).unwrap();
    let inner = "\"$0\" run t --no-cache --json > inner.json";
    let bin = env!("CARGO_BIN_EXE_fastgate");
    let outer = ["queue", "exec", "--threads", "2", "--memory", "1GiB"];
    let out = s.run(&[&outer[..], &["--", "sh", "-c", inner, bin]].concat());
    assert!(out.status.success(), "{}", crate::common::stderr(&out));
    let doc = std::fs::read_to_string(s.dir.path().join("inner.json")).expect("its report");
    let doc: Value = serde_json::from_str(&doc).expect("a document");
    assert_eq!(doc["verdict"]["state"], "green", "{doc}");
    assert_eq!(doc.get("widths"), Some(&Value::Null), "{doc}");
}
