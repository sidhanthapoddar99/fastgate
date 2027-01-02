use crate::common::cargo::write_workspace;
use crate::common::{LIGHT_JOBS, Sample, commit, fixture, target, write};
use serde_json::Value;
use std::fs;

mod data_readers;
mod scope;
#[cfg(target_os = "linux")]
mod stop;

#[test]
fn a_provider_change_reaches_declared_consumers_and_explains_the_failure() {
    let sample = workspace();
    let since = ["run", "--only", "tests", "--changed", "HEAD"];
    let (run, exit) = json(&sample, &[&since[..], &["--no-fail-fast"]].concat());
    assert_eq!(exit, 1, "{run}");
    assert_eq!(target(&run, "consumer.unit")["status"], "failed", "{run}");
    let id = run["run_id"].as_str().unwrap();
    for args in [
        ["why", "consumer.unit", "--changed", "HEAD"],
        ["why", "consumer.unit", "--run", id],
    ] {
        let (why, exit) = json(&sample, &args);
        assert_eq!(exit, 0, "{why}");
        let selection = &why["explanation"]["selection"];
        assert_eq!(selection["selected"], true, "{why}");
        assert_eq!(selection["reasons"][0]["kind"], "owner", "{why}");
        assert_eq!(selection["reasons"][0]["path"], "provider/src/lib.rs");
    }
}

#[test]
fn provider_changes_reach_no_unrelated_check_and_none_that_waits_to_be_asked() {
    let sample = workspace();
    let manifest = sample.dir.path().join("provider/Cargo.toml");
    let original = fs::read_to_string(&manifest).unwrap();
    fs::write(manifest, format!("{original}\n[features]\nextra = []\n")).unwrap();
    let (plan, exit) = json(&sample, &["plan", "--changed", "HEAD"]);
    assert_eq!(exit, 0, "{plan}");
    assert_eq!(names(&plan), REACHED, "{plan}");
    let reason = &target(&plan, "consumer.unit")["reasons"][0];
    assert_eq!(reason["kind"], "owner");
    assert_eq!(reason["path"], "provider/Cargo.toml");
}

fn json(sample: &Sample, args: &[&str]) -> (Value, i32) {
    json_with(sample, args, &[LIGHT_JOBS])
}

#[test]
fn unavailable_metadata_keeps_tests_within_declared_boundaries() {
    let sample = workspace();
    let path = fixture::cargo_shim(sample.home.path(), "[ \"$1\" != metadata ] || exit 1");
    let (plan, exit) = json_with(&sample, &["plan", "--changed", "HEAD"], &[("PATH", &path)]);
    assert_eq!(exit, 0, "{plan}");
    assert_eq!(names(&plan), REACHED, "{plan}");
}

#[test]
fn a_stalled_probe_does_not_add_unrelated_targets_or_trigger_retries() {
    let sample = workspace();
    let marker = sample.dir.path().join("metadata-probes");
    let shim = format!(
        "if [ \"$1\" = metadata ]; then printf '%s\\n' probe >> {marker:?}; exec /bin/sleep 60; fi"
    );
    let path = fixture::cargo_shim(sample.home.path(), &shim);
    let (plan, exit) = json_with(&sample, &["plan", "--changed", "HEAD"], &[("PATH", &path)]);
    assert_eq!(exit, 0, "{plan}");
    assert_eq!(names(&plan), REACHED, "{plan}");
    for name in REACHED {
        let target = target(&plan, name);
        assert_eq!(target["reasons"][0]["kind"], "owner");
    }
    assert_eq!(fs::read_to_string(marker).unwrap(), "probe\n");
}

fn json_with(sample: &Sample, args: &[&str], env: &[(&str, &str)]) -> (Value, i32) {
    let args: Vec<_> = args.iter().copied().chain(["--json"]).collect();
    let home = sample.home.path().join("fastgate");
    fixture::run_json(sample.dir.path(), &home, &args, env)
}

/// The names of the checks in a plan, sorted.
fn names(plan: &Value) -> Vec<&str> {
    let targets = plan["targets"].as_array().unwrap().iter();
    let mut names: Vec<_> = targets.map(|row| row["name"].as_str().unwrap()).collect();
    names.sort_unstable();
    names
}

/// What a change of `provider` reaches.
const REACHED: [&str; 2] = ["consumer.unit", "provider.look"];

fn workspace() -> Sample {
    workspace_with(&[
        ("boundaries/provider.yaml", PROVIDER),
        ("boundaries/consumer.yaml", CONSUMER),
        ("boundaries/independent.yaml", INDEPENDENT),
    ])
}

fn workspace_with(config: &[(&str, &str)]) -> Sample {
    let sample = Sample::with_config(config);
    crates_in(&sample);
    let provider = "pub fn value() -> u8 { 2 }\n";
    sample.write("provider/src/lib.rs", provider);
    sample
}

/// Commits the packages `provider`, `consumer`, whose test needs the first, and `independent`.
fn crates_in(sample: &Sample) {
    let dir = sample.dir.path();
    write(dir, "Cargo.lock", LOCK);
    write(dir, ".gitignore", "target/\n");
    let crates = [
        ("provider", "", "pub fn value() -> u8 { 1 }\n"),
        (
            "consumer",
            "[dev-dependencies]\nrenamed = { package = 'provider', path = '../provider' }\n",
            "#[test]\nfn observes_provider() { assert_eq!(renamed::value(), 1); }\n",
        ),
        ("independent", "", "#[test]\nfn unused() {}\n"),
    ];
    write_workspace(dir, &crates);
    commit(dir, "workspace");
}

const PROVIDER: &str = "\
paths: [provider/**]
custom:
  look: { type: test, run: ['true'], reads: [] }
";
/// It names the boundary that its code needs, so a change there reaches it without Cargo too.
const CONSUMER: &str = "\
language: rust
paths: [consumer/**]
uses: [provider]
case-limit: 2m
lint: false
format: false
typecheck: false
test: { unit: {} }
custom:
  slow: { type: test, run: ['true'], reads: [], when: asked }
";
const INDEPENDENT: &str = "\
language: rust
paths: [independent/**]
case-limit: 2m
lint: false
format: false
typecheck: false
test: { unit: {} }
";

const LOCK: &str = r#"
version = 4

[[package]]
name = "consumer"
version = "0.1.0"
dependencies = ["provider"]

[[package]]
name = "independent"
version = "0.1.0"

[[package]]
name = "provider"
version = "0.1.0"
"#;

/// The boundary names nothing of `provider`, so only Cargo's graph leads there.
#[test]
fn lint_and_typecheck_plans_use_the_same_cargo_dependency_reach() {
    // With a request of its own the type check is no part of the lint.
    let consumer = "language: rust\npaths: [consumer/**]\nformat: false\ntest: false\n\
                    typecheck: { all-targets: false }\n";
    let sample = workspace_with(&[
        ("boundaries/provider.yaml", PROVIDER),
        ("boundaries/consumer.yaml", consumer),
        ("boundaries/independent.yaml", INDEPENDENT),
    ]);
    for (kind, name) in [("lint", "consumer.lint"), ("types", "consumer.typecheck")] {
        let (plan, exit) = json(&sample, &["plan", "--delta", "HEAD", "--only", kind]);
        assert_eq!(exit, 0, "{plan}");
        assert_eq!(names(&plan), [name], "{plan}");
        let reasons = target(&plan, name)["reasons"].as_array().unwrap();
        let through_cargo = |reason: &Value| {
            reason["kind"] == "cargo-graph" && reason["path"] == "provider/src/lib.rs"
        };
        assert!(reasons.iter().any(through_cargo), "{plan}");
    }
}
