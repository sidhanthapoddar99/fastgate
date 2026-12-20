//! A mixed run rechecks hits together after its fresh commands have ended.
use super::*;

fn mixed() -> Value {
    let s = Sample::new();
    crate::common::write_project(
        s.dir.path().join("fastgate.toml"),
        r#"
[target.single]
runner = "command"
command = ["true"]
threads = 1
[target.bundle]
runner = "parts"
parts = ["one", "two"]
[target.one]
selection = "opt-in"
runner = "command"
command = ["true"]
threads = 1
[target.two]
selection = "opt-in"
runner = "command"
command = ["true"]
threads = 2
[target.fresh]
runner = "command"
command = ["true"]
cache-inputs = "never"
"#,
    )
    .unwrap();
    commit(s.dir.path(), "a mixed run with distinct grants");
    let fixture = Fixture { sample: s };
    let run =
        || fixture.run_json_args(&["run", "--cache", "--json"], &[crate::common::FIXED_QUEUE]);
    run();
    let warm = run();
    assert!(target(&warm, "single")["reused"].is_object(), "{warm}");
    assert!(
        target(&warm, "bundle")["parts"]
            .as_array()
            .unwrap()
            .iter()
            .all(|p| !p["reused"].is_null()),
        "{warm}"
    );
    warm
}

#[test]
fn final_recheck_batches_distinct_grants() {
    let doc = mixed();
    let stages = doc["stages"].as_array().unwrap();
    let ended = stages
        .iter()
        .find(|row| row["name"] == "command_run")
        .unwrap()["end_ms"]
        .as_f64()
        .unwrap();
    let after = |row: &&Value| {
        row["start_ms"].as_f64().unwrap() >= ended && row["process"] == "coordinator"
    };
    let count = |name: &str| {
        stages
            .iter()
            .filter(after)
            .filter(|row| row["name"] == name)
            .count()
    };
    assert_eq!(count("coordinator_reuse"), 1);
    assert_eq!(count("cache_before_snapshot"), 3);
    assert_eq!(count("cache_confirm_snapshot"), 3);
    assert_eq!(count("cache_checkout_list"), 2);
}
