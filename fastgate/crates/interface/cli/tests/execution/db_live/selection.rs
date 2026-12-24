//! The controller needs a grant for its database pool, including during a read audit.
use super::*;
use crate::common::{assert_json_exit, bounded, commit};
const CONFIG: &str = r#"
[machine]
memory = "4GiB"

[target.cached]
runner = "command"
command = ["sh", "report.sh"]
junit = true
cache-inputs = "declared"
reads = ["report.sh"]

[target.py]
runner = "pytest"
executable = "./venv/bin/python"
database = "d"
worker-urls-env = "WORKER_URLS"
parallel = false
split = false
cache-inputs = "never"
budget = "1m"
"#;

fn setup(sample: &Sample, config: &str, outcome: &str) {
    let config = format!(
        "{config}{}",
        &DATABASE[DATABASE.find("[database.d]").unwrap()..]
    );
    sample.write("fastgate.toml", &bounded(config));
    sample.write("report.sh", r#"printf '%s\n' '<testsuite name="suite"><testcase name="test" time="0"/></testsuite>' > "$FASTGATE_JUNIT"
"#);
    // Give the probe a virtual environment so the audit can identify its interpreter.
    sample.write("venv/pyvenv.cfg", "include-system-site-packages = false\n");
    std::fs::create_dir(sample.dir.path().join("venv/bin")).unwrap();
    let marker = sample.home.path().join("started");
    crate::common::write_script(
        &sample.dir.path().join("venv/bin/python"),
        &format!(
            r#"#!/bin/sh
case "$*" in
  *--numprocesses=1*) test -n "$DATABASE_URL" && test -n "$WORKER_URLS" && touch '{}' ;;
esac
{outcome}
"#,
            marker.display()
        ),
    );
    commit(
        sample.dir.path(),
        "a cached sibling and an uncached controller",
    );
}

const PASS: &str = r#"
cat README.md > /dev/null
cat > "$FASTGATE_EVENTS" <<'END'
{"t":"start","v":1,"tool":"pytest","version":"9","root":"/"}
{"t":"case","file":"test_db.py","name":"test_db","outcome":"passed","ms":1,"attempts":1}
{"t":"end","lines":2,"left":0}
END
"#;

pub(super) fn setup_audit(sample: &Sample, before: &str) {
    sample.write("README.md", "a read outside the key");
    let config = CONFIG.replace("cache-inputs = \"never\"", "");
    setup(sample, &config, &format!("{before}\n{PASS}"));
}

#[test]
fn read_audit_starts_the_database_pool_only_on_its_own_grant() {
    let (sample, _fixture) = database_sample();
    setup_audit(&sample, "");
    let host = docker_host();
    let invoke = |words: &[&str]| {
        sample
            .kept_command()
            .env("DOCKER_HOST", &host)
            .envs([crate::common::FIXED_QUEUE])
            .args(words)
            .output()
            .unwrap()
    };
    let audit = &["check", "--reads", "py"][..];
    let json = &[audit, &["--json"]].concat();
    let outer = ["queue", "exec", "--memory", "4GiB", "--"];
    let nested = invoke(&[&outer[..], &[env!("CARGO_BIN_EXE_fastgate")], json].concat());
    assert_nested_refusal(&nested);
    assert!(!sample.home.path().join("started").exists());

    let report = assert_json_exit(&invoke(json), 0);
    assert!(sample.home.path().join("started").exists(), "{report}");
    assert_audited(&report);
    super::pytest::assert_no_workers(&sample);

    assert_audit_text(&invoke(audit));
    super::pytest::assert_no_workers(&sample);

    // A pytest suite with worker databases keys its pass on the database, so its worker
    // database no longer keeps an ordinary run from storing a pass.
    let normal = assert_json_exit(&invoke(&["run", "py", "--cache", "--json"]), 0);
    let why = normal["targets"][0]["cache"]["why"]
        .as_str()
        .unwrap_or_default();
    assert!(!why.contains("worker database"), "{normal}");
    super::pytest::assert_no_workers(&sample);
}

fn assert_nested_refusal(out: &std::process::Output) {
    let refused = crate::common::stdout(out);
    assert_eq!(out.status.code(), Some(3), "{refused}");
    assert!(
        refused.contains("error[FG8011]: external memory requires an owned root run slice"),
        "{refused}"
    );
}

fn assert_audit_text(out: &std::process::Output) {
    let text = crate::common::stdout(out);
    assert!(out.status.success(), "{}", crate::common::stderr(out));
    assert!(text.contains("README.md"), "{text}");
    assert!(!text.contains("reuses the pass"), "{text}");
    assert!(text.contains("outside its declared inputs"), "{text}");
}

fn assert_audited(report: &serde_json::Value) {
    let reads = &report["reads"];
    assert_eq!(reads["run"]["status"], "passed", "{report}");
    assert!(
        reads["files"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["path"] == "README.md"),
        "{report}"
    );
}

#[test]
fn uncached_worker_selection_omits_stored_siblings() {
    let (sample, _fixture) = database_sample();
    setup(&sample, CONFIG, "exit 1");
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
    setup(&sample, &config, "exit 1");
    let out = sample
        .kept_command()
        .env("DOCKER_HOST", docker_host())
        .env("FG_TEST_COLD_MEMORY_MIB", "4096")
        .args(["gate", "--all", "--json"])
        .output()
        .unwrap();
    let report = assert_json_exit(&out, 3);
    let refused = &report["diagnostics"][0];
    assert_eq!(refused["code"], "FG7023", "{report}");
    let cause = refused["cause"].as_str().unwrap();
    assert!(
        cause.contains("worker pools need at least 5368709120 bytes"),
        "{report}"
    );
    assert!(!sample.home.path().join("started").exists());
}
