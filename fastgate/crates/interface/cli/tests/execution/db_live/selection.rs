//! The controller needs a grant for its database pool, including during a read audit.
use super::*;
use crate::common::{assert_json_exit, bounded, commit};
const CONFIG: &str = r#"
[share]
memory = "4GiB"

[target.cached]
runner = "command"
command = ["sh", "report.sh"]
junit = true
cache-inputs = "declared"
reads = ["report.sh"]

[target.py]
runner = "pytest"
executable = "./probe"
database = "d"
worker-urls-env = "WORKER_URLS"
threads = 1
split = false
cache-inputs = "never"
budget = "1m"
"#;

fn setup(sample: &Sample, config: &str) {
    let config = format!(
        "{config}{}",
        &DATABASE[DATABASE.find("[database.d]").unwrap()..]
    );
    sample.write("fastgate.toml", &bounded(config));
    sample.write("report.sh", r#"printf '%s\n' '<testsuite name="suite"><testcase name="test" time="0"/></testsuite>' > "$FASTGATE_JUNIT"
"#);
    // Stop intentionally after proving the CLI opened and bound exactly one worker.
    let marker = sample.home.path().join("started");
    crate::common::write_script(
        &sample.dir.path().join("probe"),
        &format!(
            r#"#!/bin/sh
case "$*" in
  *--numprocesses=1*) test -n "$DATABASE_URL" && test -n "$WORKER_URLS" && touch '{}' ;;
esac
exit 1
"#,
            marker.display()
        ),
    );
    commit(
        sample.dir.path(),
        "a cached sibling and an uncached controller",
    );
}

#[test]
fn read_audit_starts_the_database_pool_only_on_its_own_grant() {
    let (sample, _fixture) = database_sample();
    setup(&sample, CONFIG);
    let host = docker_host();
    let audit = |prefix: &[&str]| {
        sample
            .kept_command()
            .env("DOCKER_HOST", &host)
            .envs([crate::common::FIXED_QUEUE])
            .args(prefix)
            .args(["check", "--reads", "py", "--json"])
            .output()
            .unwrap()
    };
    let nested = audit(&[
        "queue",
        "exec",
        "--memory",
        "4GiB",
        "--",
        env!("CARGO_BIN_EXE_fastgate"),
    ]);
    let refused = crate::common::stdout(&nested);
    assert_eq!(nested.status.code(), Some(3), "{refused}");
    assert!(
        refused.contains("error[FG8011]: external memory requires an owned root run slice"),
        "{refused}"
    );
    assert!(!sample.home.path().join("started").exists());

    // The probe deliberately stops after seeing both URLs.
    let started = audit(&[]);
    assert!(
        sample.home.path().join("started").exists(),
        "{}",
        crate::common::stdout(&started)
    );
    super::pytest::assert_no_workers(&sample);
}

#[test]
fn uncached_worker_selection_omits_stored_siblings() {
    let (sample, _fixture) = database_sample();
    setup(&sample, CONFIG);
    let host = docker_host();
    let run = |words: &[&str]| {
        sample
            .kept_command()
            .env("DOCKER_HOST", &host)
            .env("FG_TEST_COLD_MEMORY_MIB", "4096")
            .args(words)
            .args(["--cache", "--json"])
            .output()
            .unwrap()
    };
    assert_json_exit(&run(&["run", "cached"]), 0);
    let reused = assert_json_exit(&run(&["run", "cached"]), 0);
    assert!(
        reused["targets"][0]["reused"]["origin"].is_string(),
        "{reused}"
    );
    for words in [&["gate", "--test-all"][..], &["run"][..]] {
        let out = run(words);
        let marker = sample.home.path().join("started");
        assert!(
            marker.exists(),
            "{words:?} {}",
            String::from_utf8_lossy(&out.stdout)
        );
        std::fs::remove_file(marker).unwrap();
        assert!(!out.status.success(), "the probe deliberately fails");
    }
}

#[test]
fn uncached_worker_selection_leaves_full_gate_memory_for_checkers() {
    let (sample, _fixture) = database_sample();
    let mut config = CONFIG.to_string();
    config.replace_range(
        config.find("[target.cached]").unwrap()..config.find("[target.py]").unwrap(),
        "",
    );
    setup(&sample, &config);
    let out = sample
        .kept_command()
        .env("DOCKER_HOST", docker_host())
        .env("FG_TEST_COLD_MEMORY_MIB", "4096")
        .args(["gate", "--all", "--json"])
        .output()
        .unwrap();
    let report = assert_json_exit(&out, 3);
    assert!(
        report
            .to_string()
            .contains("database workers need 5368709120 bytes"),
        "{report}"
    );
    assert!(!sample.home.path().join("started").exists());
}
