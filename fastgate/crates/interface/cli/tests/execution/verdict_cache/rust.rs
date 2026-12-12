//! A Rust target that declares its inputs reuses its verified pass by default: an unchanged rerun
//! runs nothing, even after the first run in a checkout, while `--no-cache`, a changed variable, an
//! edited source, an opted-out target, an undeclared target and a compiler that changed during the
//! run each run fresh.

use crate::common::{self, Sample, fixture};
use serde_json::Value;
use std::fs;

/// Each run of the case adds a line to a file Git never lists, so the count is the number of
/// times the case really ran.
const SOURCE: &str = r#"#[test]
fn counted() {
    use std::io::Write;
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/.git/executions");
    let mut file = std::fs::OpenOptions::new().create(true).append(true).open(path).unwrap();
    file.write_all(b"ran\n").unwrap();
}
"#;

const TARGET: &str = "[target.rust]\nrunner = 'rust'\nlib = true\nbudget = '30s'\n\
cache-inputs = 'declared'\n";

/// A fixture project, and the runtime folder every run of it shares, because a Rust target's key
/// holds fastgate's whole environment and the fixture names its queue and scratch from it.
pub(super) struct Project {
    pub(super) sample: Sample,
    runtime: tempfile::TempDir,
}

fn project(config: &str) -> Project {
    project_with(config, SOURCE)
}

pub(super) fn project_with(config: &str, source: &str) -> Project {
    let sample = Sample::new();
    let dir = sample.dir.path();
    fs::create_dir(dir.join("src")).unwrap();
    fs::write(
        dir.join("Cargo.toml"),
        "[package]\nname = 'reuse-fixture'\nversion = '0.1.0'\nedition = '2024'\n",
    )
    .unwrap();
    fs::write(dir.join("src/lib.rs"), source).unwrap();
    fs::write(dir.join(".gitignore"), "/target\n").unwrap();
    fixture::lock(dir, "reuse-fixture");
    fs::write(dir.join("fastgate.toml"), config).unwrap();
    common::git(dir, &["add", "-A"]);
    common::git(dir, &["commit", "-qm", "reuse fixture"]);
    Project::new(sample)
}

impl Project {
    /// A committed fixture checkout, with its own runtime folder.
    pub(super) fn new(sample: Sample) -> Self {
        let runtime = tempfile::tempdir_in("/dev/shm").expect("tmpfs fixture runtime");
        Self { sample, runtime }
    }
}

fn run(project: &Project, extra: &[&str]) -> Value {
    run_env(project, extra, &[])
}

fn run_env(project: &Project, extra: &[&str], env: &[(&str, &str)]) -> Value {
    let (exit, report) = run_exit(project, extra, env);
    assert_eq!(exit, 0, "{report}");
    report
}

/// The run's exit code and its JSON report, whatever the exit.
pub(super) fn run_exit(project: &Project, extra: &[&str], env: &[(&str, &str)]) -> (i32, Value) {
    run_targets(project, extra, &["rust"], env)
}

/// The exit code and JSON report of a run of `targets`, whatever the exit.
pub(super) fn run_targets(
    project: &Project,
    extra: &[&str],
    targets: &[&str],
    env: &[(&str, &str)],
) -> (i32, Value) {
    let mut args = vec!["run", "--json"];
    args.extend_from_slice(extra);
    args.extend_from_slice(targets);
    let sample = &project.sample;
    let (mut command, _runtime) =
        fixture::command(sample.dir.path(), &sample.home.path().join("fastgate"));
    let shared = project.runtime.path();
    let out = command
        .env("FASTGATE_PRIVATE_QUEUE", shared)
        .env("FG_TEST_RUNTIME", common::scratch_runtime(shared))
        .env(common::LIGHT_JOBS.0, common::LIGHT_JOBS.1)
        .envs(env.iter().copied())
        .args(&args)
        .output()
        .expect("the binary runs");
    let report = serde_json::from_slice(&out.stdout).unwrap_or_else(|_| {
        panic!(
            "no JSON run receipt\n{}\n{}",
            common::stdout(&out),
            common::stderr(&out)
        )
    });
    (common::code(&out), report)
}

pub(super) fn count(project: &Project) -> usize {
    fs::read_to_string(project.sample.dir.path().join(".git/executions"))
        .unwrap_or_default()
        .lines()
        .count()
}

/// Reruns until a run reuses the pass. A verification sample may run fresh first.
fn reused(fixture: &Project) -> Value {
    let mut last = Value::Null;
    for _ in 0..5 {
        let before = count(fixture);
        let report = run(fixture, &[]);
        if count(fixture) == before {
            let target = &report["targets"][0];
            assert!(target["reused"]["origin"].is_string(), "{report}");
            assert_eq!(target["cache"]["state"], "reused", "{report}");
            return report;
        }
        last = report;
    }
    panic!("the unchanged Rust target never reused its pass: {last}");
}

#[test]
fn an_unchanged_rust_target_reuses_its_pass_unless_told_not_to() {
    let fixture = project(TARGET);
    let first = run(&fixture, &[]);
    assert_eq!(count(&fixture), 1, "{first}");
    assert!(first["targets"][0]["reused"].is_null(), "{first}");
    let report = reused(&fixture);
    assert_eq!(report["targets"][0]["reused"]["passed"], 1, "{report}");

    let before = count(&fixture);
    let fresh = run(&fixture, &["--no-cache"]);
    assert_eq!(count(&fixture), before + 1, "{fresh}");
    assert!(fresh["targets"][0]["reused"].is_null(), "{fresh}");
    assert!(fresh["targets"][0]["cache"].is_null(), "{fresh}");

    // The target sees fastgate's whole environment, so a variable it was not given still counts.
    let before = count(&fixture);
    let changed = run_env(&fixture, &[], &[("FIXTURE_UNDECLARED", "1")]);
    assert_eq!(count(&fixture), before + 1, "{changed}");
    assert!(changed["targets"][0]["reused"].is_null(), "{changed}");

    fs::write(
        fixture.sample.dir.path().join("src/lib.rs"),
        format!("{SOURCE}\n// edited\n"),
    )
    .unwrap();
    let before = count(&fixture);
    let edited = run(&fixture, &[]);
    assert_eq!(count(&fixture), before + 1, "{edited}");
    assert!(edited["targets"][0]["reused"].is_null(), "{edited}");
}

/// Cargo makes its output folder in the checkout during the first build, beside the absent
/// optional configs, which are checked by their own paths, so that first run stores its pass.
#[test]
fn the_first_run_in_a_checkout_stores_its_pass() {
    let fixture = project(TARGET);
    let root = fixture.sample.dir.path();
    assert!(!root.join("target").exists() && !root.join("fastgate.local.toml").exists());
    let first = run(&fixture, &[]);
    assert!(root.join("target").is_dir(), "{first}");
    let why = first["targets"][0]["cache"]["why"]
        .as_str()
        .unwrap_or_default();
    assert!(why.ends_with("a verified pass was stored"), "{first}");
    // The next run reuses that pass, or draws it for a verification sample.
    let next = run(&fixture, &[]);
    let cache = &next["targets"][0]["cache"];
    assert!(
        matches!(cache["state"].as_str(), Some("reused" | "sampled")),
        "{next}"
    );
    assert_eq!(cache["origin"], first["run_id"], "{next}");
}

#[test]
fn a_rust_target_that_opts_out_always_runs_fresh() {
    let fixture = project(&format!("{TARGET}path-independent = false\n"));
    run(&fixture, &[]);
    let report = run(&fixture, &[]);
    assert_eq!(count(&fixture), 2, "{report}");
    assert!(report["targets"][0]["reused"].is_null(), "{report}");
    assert!(report["targets"][0]["cache"].is_null(), "{report}");
}

#[test]
fn a_rust_target_that_does_not_declare_its_inputs_always_runs_fresh() {
    let undeclared = TARGET.replace("cache-inputs = 'declared'\n", "");
    let fixture = project(&undeclared);
    run(&fixture, &[]);
    let report = run(&fixture, &[]);
    assert_eq!(count(&fixture), 2, "{report}");
    assert!(report["targets"][0]["reused"].is_null(), "{report}");
    assert!(report["targets"][0]["cache"].is_null(), "{report}");
}

/// Counts its run, then changes what the compiler says of itself, as an update during the run
/// would.
const MOVES_TOOLCHAIN: &str = r#"#[test]
fn counted() {
    use std::io::Write;
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/.git/executions");
    let mut file = std::fs::OpenOptions::new().create(true).append(true).open(path).unwrap();
    file.write_all(b"ran\n").unwrap();
    std::fs::write(std::env::var("FIXTURE_TOOLCHAIN_MARK").unwrap(), "mark: moved\n").unwrap();
}
"#;

#[test]
fn a_compiler_that_changes_during_the_run_stores_no_pass() {
    let fixture = project_with(TARGET, MOVES_TOOLCHAIN);
    let tools = tempfile::tempdir().unwrap();
    let mark = tools.path().join("mark");
    let rustc = tools.path().join("rustc");
    fs::write(
        &rustc,
        "#!/bin/sh\nif [ \"$1\" = -vV ]; then rustc -vV; cat \"$FIXTURE_TOOLCHAIN_MARK\"; \
         exit 0; fi\nexec rustc \"$@\"\n",
    )
    .unwrap();
    let made = std::process::Command::new("chmod")
        .arg("+x")
        .arg(&rustc)
        .status()
        .unwrap();
    assert!(made.success());
    let env = [
        ("RUSTC", rustc.to_str().unwrap()),
        ("FIXTURE_TOOLCHAIN_MARK", mark.to_str().unwrap()),
    ];
    fs::write(&mark, "mark: one\n").unwrap();
    let first = run_env(&fixture, &[], &env);
    assert_eq!(count(&fixture), 1, "{first}");
    let why = first["targets"][0]["cache"]["why"]
        .as_str()
        .unwrap_or_default();
    assert!(why.contains("toolchain changed"), "{first}");

    // The compiler says what it said when that run looked up, so a stored pass would match.
    fs::write(&mark, "mark: one\n").unwrap();
    let second = run_env(&fixture, &[], &env);
    assert_eq!(count(&fixture), 2, "{second}");
    assert!(second["targets"][0]["reused"].is_null(), "{second}");
}

#[test]
fn changing_the_global_rust_test_profile_invalidates_a_stored_pass() {
    let project = project(TARGET);
    let global = project.sample.home.path().join("fastgate/fastgate.toml");
    fixture::configure_home(global.parent().unwrap());
    let set = |level| {
        fs::write(
            &global,
            format!(
                "{}\n[rust.test-profile]\nopt-level = {level}\n",
                fixture::DISK_RESERVE
            ),
        )
        .unwrap();
    };
    set(1);
    run(&project, &[]);
    reused(&project);
    let before = count(&project);
    set(0);
    let changed = run(&project, &[]);
    assert_eq!(count(&project), before + 1, "{changed}");
    assert!(changed["targets"][0]["reused"].is_null(), "{changed}");
    assert!(
        changed["targets"][0]["cache"]["origin"].is_null(),
        "{changed}"
    );
    reused(&project);
}

#[test]
fn editing_cargo_profile_tables_invalidates_a_stored_rust_test_profile_pass() {
    let project = project(&format!("{TARGET}\n[rust.test-profile]\nopt-level = 0\n"));
    let root = project.sample.dir.path();
    let cargo_config = root.join(".cargo/config.toml");
    fs::create_dir(cargo_config.parent().unwrap()).unwrap();
    fs::write(&cargo_config, "[profile.test]\ndebug = 1\n").unwrap();
    run(&project, &[]);
    for (file, body) in [
        (cargo_config, "[profile.test]\ndebug = 2\n"),
        (
            root.join("Cargo.toml"),
            "[package]\nname = 'reuse-fixture'\nversion = '0.1.0'\nedition = '2024'\n[profile.dev.package.reuse-fixture]\ndebug = 0\n",
        ),
    ] {
        reused(&project);
        let before = count(&project);
        fs::write(&file, body).unwrap();
        let changed = run(&project, &[]);
        assert_eq!(count(&project), before + 1, "{}: {changed}", file.display());
        assert!(changed["targets"][0]["reused"].is_null(), "{changed}");
        assert!(
            changed["targets"][0]["cache"]["origin"].is_null(),
            "{changed}"
        );
    }
    reused(&project);
}
