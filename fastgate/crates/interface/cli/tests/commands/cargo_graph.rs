use crate::common::cargo::write_workspace;
use crate::common::{LIGHT_JOBS, Sample, commit, fixture, git, target, write};
use serde_json::Value;
use std::fs;

mod data_readers;
mod database;
mod scope;
#[cfg(target_os = "linux")]
mod stop;

#[test]
fn a_provider_change_reaches_declared_consumers_and_explains_the_failure() {
    let sample = workspace();
    let (run, exit) = json(&sample, &["run", "--changed", "HEAD", "--no-fail-fast"]);
    assert_eq!(exit, 1, "{run}");
    assert!(
        run["targets"]
            .as_array()
            .unwrap()
            .iter()
            .any(|target| { target["name"] == "dependent" && target["status"] == "failed" }),
        "{run}"
    );
    let id = run["run_id"].as_str().unwrap();
    for args in [
        ["why", "dependent", "--changed", "HEAD"],
        ["why", "dependent", "--run", id],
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
fn provider_changes_reach_parts_without_unrelated_or_opt_in_targets() {
    let sample = workspace();
    let manifest = sample.dir.path().join("provider/Cargo.toml");
    let original = fs::read_to_string(&manifest).unwrap();
    fs::write(manifest, format!("{original}\n[features]\nextra = []\n")).unwrap();
    let (plan, exit) = json(&sample, &["plan", "--changed", "HEAD"]);
    assert_eq!(exit, 0, "{plan}");
    let targets = plan["targets"].as_array().unwrap();
    let names: Vec<_> = targets
        .iter()
        .map(|v| v["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["dependent", "suite"], "{plan}");
    assert_eq!(plan["covered"][0]["name"], "declared");
    assert_eq!(plan["covered"][0]["covered_by"], "dependent");
    assert_eq!(targets[1]["reasons"][0]["kind"], "owner");
    assert_eq!(targets[1]["reasons"][0]["path"], "provider/Cargo.toml");
}

#[test]
fn root_targets_use_workspace_defaults_after_a_member_query() {
    let sample = workspace();
    let dir = sample.dir.path();
    fs::write(
        dir.join("Cargo.toml"),
        "[workspace]\nmembers = ['provider', 'consumer', 'independent']\n\
         default-members = ['independent']\nresolver = '3'\n",
    )
    .unwrap();
    crate::common::write_project(
        dir.join("fastgate.toml"),
        format!("{CONFIG}\n[target.root-defaults]\nrunner = 'rust'\n"),
    )
    .unwrap();
    git(dir, &["add", "fastgate.toml", ".fastgate", "Cargo.toml"]);
    git(dir, &["commit", "-qm", "root target"]);

    let (plan, exit) = json(&sample, &["plan", "--changed", "HEAD"]);
    assert_eq!(exit, 0, "{plan}");
    let targets = plan["targets"].as_array().unwrap();
    assert!(targets.iter().any(|target| target["name"] == "dependent"));
    assert!(
        targets
            .iter()
            .all(|target| target["name"] != "root-defaults"),
        "{plan}"
    );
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
    let targets = plan["targets"].as_array().unwrap();
    assert_eq!(targets.len(), 2, "{plan}");
    assert_eq!(targets[0]["name"], "dependent");
    assert_eq!(targets[1]["name"], "suite");
    assert_eq!(plan["covered"][0]["name"], "declared");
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
    for name in ["dependent", "suite"] {
        let target = target(&plan, name);
        assert_eq!(target["reasons"][0]["kind"], "owner");
    }
    assert!(
        plan["targets"]
            .as_array()
            .unwrap()
            .iter()
            .all(|item| item["name"] != "independent")
    );
    assert_eq!(fs::read_to_string(marker).unwrap(), "probe\n");
}

fn json_with(sample: &Sample, args: &[&str], env: &[(&str, &str)]) -> (Value, i32) {
    let args: Vec<_> = args.iter().copied().chain(["--json"]).collect();
    let home = sample.home.path().join("fastgate");
    fixture::run_json(sample.dir.path(), &home, &args, env)
}

fn workspace() -> Sample {
    workspace_in(Sample::new())
}

fn workspace_in(sample: Sample) -> Sample {
    let dir = sample.dir.path();
    write(dir, "fastgate.toml", &crate::common::bounded(CONFIG));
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
    write(dir, "provider/src/lib.rs", "pub fn value() -> u8 { 2 }\n");
    sample
}

const CONFIG: &str = r#"

[boundary.lane-declared]
paths = ["provider/**"]
[target.declared]
runner = "command"
command = ["true"]
boundary = 'lane-declared'
covered-by = ["dependent"]

[boundary.consumer]
paths = ["consumer/**"]
uses = ["lane-declared"]

[boundary.other]
paths = ["independent/**"]

[target.dependent]
boundary = "consumer"
runner = "rust"
manifest = "consumer/Cargo.toml"

[target.independent]
boundary = "other"
runner = "rust"
packages = ["independent"]

[target.suite]
boundary = "consumer"
runner = "parts"
parts = ["leaf"]

[target.leaf]
boundary = "consumer"
runner = "rust"
selection = "opt-in"
packages = ["consumer"]
"#;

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

#[test]
fn lint_and_typecheck_plans_use_the_same_cargo_dependency_reach() {
    let sample = workspace();
    let root = sample.dir.path();
    crate::common::write_project(
        root.join("fastgate.toml"),
        format!(
            "{CONFIG}\n[target.consumer-clippy]\nrunner = 'clippy'\nrung = 'lint'\n\
             version = '0.1.100'\nargs = ['--package=consumer']\nfollows = ['independent']\n\
             [target.consumer-types]\nrunner = 'clippy'\nrung = 'typecheck'\n\
             version = '0.1.100'\nargs = ['--package=consumer']\nfollows = ['dependent']\n"
        ),
    )
    .unwrap();
    git(root, &["add", "fastgate.toml", ".fastgate"]);
    git(root, &["commit", "-qm", "checker units"]);
    for (rung, name) in [("lint", "consumer-clippy"), ("typecheck", "consumer-types")] {
        let (plan, exit) = json(&sample, &["plan", "--changed", "HEAD", "--rung", rung]);
        assert_eq!(exit, 0, "{plan}");
        let targets = plan["targets"].as_array().unwrap();
        assert_eq!(targets.len(), 1, "{plan}");
        assert_eq!(targets[0]["name"], name, "{plan}");
        assert!(
            targets[0]["reasons"]
                .as_array()
                .unwrap()
                .iter()
                .any(|reason| {
                    reason["kind"] == "cargo-graph" && reason["path"] == "provider/src/lib.rs"
                }),
            "{plan}"
        );
    }
}
