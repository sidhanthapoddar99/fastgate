use crate::common::{LIGHT_JOBS, Sample, code, fixture, git, stdout};
use serde_json::Value;
use std::fs;

mod scope;

#[test]
fn cargo_graph_widens_a_missed_dependent_and_explains_the_failed_run() {
    let sample = workspace();
    let (run, exit) = json(&sample, &["run", "--changed", "HEAD"]);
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
        assert_eq!(selection["reasons"][0]["kind"], "cargo-graph", "{why}");
        assert_eq!(selection["reasons"][0]["path"], "provider/src/lib.rs");
    }
}

#[test]
fn cargo_graph_widens_parts_without_selecting_unrelated_or_opt_in_targets() {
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
    assert_eq!(names, ["declared", "dependent", "suite"], "{plan}");
    assert_eq!(targets[2]["reasons"][0]["kind"], "cargo-graph");
    assert_eq!(targets[2]["reasons"][0]["path"], "provider/Cargo.toml");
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
    fs::write(
        dir.join("fastgate.toml"),
        format!("{CONFIG}\n[target.root-defaults]\nrunner = 'rust'\n"),
    )
    .unwrap();
    git(
        dir,
        &[
            "commit",
            "-qm",
            "root target",
            "--",
            "fastgate.toml",
            "Cargo.toml",
        ],
    );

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
fn unavailable_cargo_metadata_widens_automatic_rust_targets() {
    let sample = workspace();
    let path = fixture::cargo_shim(sample.home.path(), "[ \"$1\" != metadata ] || exit 1");
    let (plan, exit) = json_with(&sample, &["plan", "--changed", "HEAD"], &[("PATH", &path)]);
    assert_eq!(exit, 0, "{plan}");
    let targets = plan["targets"].as_array().unwrap();
    assert_eq!(targets.len(), 4, "{plan}");
    assert_eq!(targets[2]["name"], "independent");
    assert_eq!(targets[2]["reasons"][0]["kind"], "cargo-graph-unavailable");
}

#[test]
fn one_stalled_metadata_probe_widens_other_manifests_without_retrying() {
    let sample = workspace();
    let marker = sample.dir.path().join("metadata-probes");
    let shim = format!(
        "if [ \"$1\" = metadata ]; then printf '%s\\n' probe >> {marker:?}; exec /bin/sleep 60; fi"
    );
    let path = fixture::cargo_shim(sample.home.path(), &shim);
    let (plan, exit) = json_with(&sample, &["plan", "--changed", "HEAD"], &[("PATH", &path)]);
    assert_eq!(exit, 0, "{plan}");
    let targets = plan["targets"].as_array().unwrap();
    for name in ["dependent", "independent", "suite"] {
        let target = targets
            .iter()
            .find(|target| target["name"] == name)
            .unwrap();
        assert_eq!(target["reasons"][0]["kind"], "cargo-graph-unavailable");
    }
    assert_eq!(fs::read_to_string(marker).unwrap(), "probe\n");
}

fn json_with(sample: &Sample, args: &[&str], env: &[(&str, &str)]) -> (Value, i32) {
    let args: Vec<_> = args.iter().copied().chain(["--json"]).collect();
    let out = fixture::run(
        sample.dir.path(),
        &sample.home.path().join("fastgate"),
        &args,
        env,
    );
    (
        serde_json::from_slice(&out.stdout).unwrap_or_else(|_| panic!("{}", stdout(&out))),
        code(&out),
    )
}

fn workspace() -> Sample {
    let sample = Sample::new();
    let dir = sample.dir.path();
    fs::write(dir.join("fastgate.toml"), CONFIG).unwrap();
    fs::write(
        dir.join("Cargo.toml"),
        "[workspace]\nmembers = ['provider', 'consumer', 'independent']\nresolver = '3'\n",
    )
    .unwrap();
    fs::write(dir.join("Cargo.lock"), LOCK).unwrap();
    fs::write(dir.join(".gitignore"), "target/\n").unwrap();
    for (name, extra, body) in [
        ("provider", "", "pub fn value() -> u8 { 1 }\n"),
        (
            "consumer",
            "[dev-dependencies]\nrenamed = { package = 'provider', path = '../provider' }\n",
            "#[test]\nfn observes_provider() { assert_eq!(renamed::value(), 1); }\n",
        ),
        ("independent", "", "#[test]\nfn unused() {}\n"),
    ] {
        fs::create_dir_all(dir.join(name).join("src")).unwrap();
        fs::write(
            dir.join(name).join("Cargo.toml"),
            format!("[package]\nname = '{name}'\nversion = '0.1.0'\nedition = '2024'\n{extra}"),
        )
        .unwrap();
        fs::write(dir.join(name).join("src/lib.rs"), body).unwrap();
    }
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-qm", "workspace"]);
    fs::write(
        dir.join("provider/src/lib.rs"),
        "pub fn value() -> u8 { 2 }\n",
    )
    .unwrap();
    sample
}

const CONFIG: &str = r#"
[defaults]
rust-runner = "cargo-test"

[target.declared]
runner = "command"
command = ["true"]
owns = ["provider/**"]
covered-by = ["dependent"]

[target.dependent]
runner = "rust"
manifest = "consumer/Cargo.toml"

[target.independent]
runner = "rust"
packages = ["independent"]

[target.suite]
runner = "parts"
parts = ["leaf"]

[target.leaf]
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
    fs::write(
        root.join("fastgate.toml"),
        format!(
            "{CONFIG}\n[target.consumer-clippy]\nrunner = 'clippy'\nrung = 'lint'\n\
             version = '0.1.100'\nargs = ['--package=consumer']\nfollows = ['independent']\n\
             [target.consumer-types]\nrunner = 'clippy'\nrung = 'typecheck'\n\
             version = '0.1.100'\nargs = ['--package=consumer']\nfollows = ['dependent']\n"
        ),
    )
    .unwrap();
    git(
        root,
        &["commit", "-qm", "checker units", "--", "fastgate.toml"],
    );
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
