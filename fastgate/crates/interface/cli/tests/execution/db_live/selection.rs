//! A cached sibling must not reduce the grant available to the controller.
use super::*;
use crate::common::{assert_json_exit, bounded, commit};
use std::os::unix::fs::PermissionsExt;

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
    sample.write(
        "probe",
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
    std::fs::set_permissions(
        sample.dir.path().join("probe"),
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    commit(
        sample.dir.path(),
        "a cached sibling and an uncached controller",
    );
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
