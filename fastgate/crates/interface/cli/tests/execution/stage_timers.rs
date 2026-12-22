//! Stage timers and repeated-work counters appear in `run --json` across starter, coordinator and
//! target worker processes, and stay pinned on a multi-target fixture.

use crate::common::cargo::{generate_lockfile, write_crate};
use crate::common::{Sample, assert_reused, commit, document, target};
use serde_json::Value;
use std::fs;
use std::path::Path;

const NAMES: [&str; 3] = ["alpha", "beta", "gamma"];

/// Leaves nothing for fastgate to remove or set, so a run starts without restarting itself.
fn without_session(cmd: &mut std::process::Command) {
    for (name, value) in std::env::vars_os() {
        let locale = name
            .to_str()
            .is_some_and(fastgate_base::env::is_locale_name);
        if name.as_encoded_bytes().starts_with(b"GIT_")
            || locale
            || fastgate_workspace::config::session_environment::strips(&name, &value, &[], &[])
        {
            cmd.env_remove(name);
        }
    }
    if let Some(locale) = fastgate_base::env::fixed_locale() {
        cmd.env("LC_ALL", locale);
    }
}
pub(super) struct Fixture {
    pub(super) sample: Sample,
}

impl Fixture {
    pub(super) fn new() -> Self {
        let sample = Sample::new();
        let root = sample.dir.path();
        // Cargo reads every member manifest when resolving this shared workspace.
        let mut config = String::new();
        for name in NAMES {
            config.push_str(&format!(
                "[boundary.lane-{name}]\npaths = ['{name}/**', '*/Cargo.toml', 'Cargo.toml', 'Cargo.lock']\n\
                 [target.{name}]\nboundary = 'lane-{name}'\nrunner = 'rust'\npackages = ['{name}']\nlib = true\n\
                 budget = '30s'\ncache-inputs = 'declared'\n"
            ));
            let source = format!("#[test]\nfn ok_{name}() {{ assert_eq!(2 + 2, 4); }}\n");
            write_crate(root, name, "", &source);
        }
        crate::common::write_project(root.join("fastgate.toml"), config).unwrap();
        fs::write(
            root.join("Cargo.toml"),
            "[workspace]\nresolver = '3'\nmembers = ['alpha', 'beta', 'gamma']\n",
        )
        .unwrap();
        fs::write(root.join(".gitignore"), "/target\n").unwrap();
        generate_lockfile(root);
        commit(root, "stage timers fixture");
        Self { sample }
    }

    fn run_json_args(&self, args: &[&str], env: &[(&str, &str)]) -> Value {
        let mut cmd = self.sample.kept_command();
        without_session(&mut cmd);
        let out = cmd.envs(env.iter().copied()).args(args).output().unwrap();
        let (doc, exit) = document(&out);
        assert_eq!(exit, 0, "{doc}");
        doc
    }

    pub(super) fn run_json(&self, extra: &[&str], env: &[(&str, &str)]) -> Value {
        let mut args = vec!["run", "--json"];
        args.extend_from_slice(extra);
        args.extend_from_slice(&NAMES);
        self.run_json_args(&args, env)
    }
}

fn assert_no_shared_metadata_left(root: &Path) {
    fn walk(dir: &Path) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            assert!(
                !matches!(
                    path.file_name().and_then(|n| n.to_str()),
                    Some(".shared-metadata.json" | ".before-handoff.bin")
                ),
                "coordinator handoff file left behind: {}",
                path.display()
            );
            if path.is_dir() {
                walk(&path);
            }
        }
    }
    walk(root);
}

fn has_stage(report: &Value, name: &str) -> bool {
    report["stages"]
        .as_array()
        .is_some_and(|list| list.iter().any(|s| s["name"] == name))
}

fn has_role(report: &Value, role: &str) -> bool {
    report["stages"]
        .as_array()
        .is_some_and(|list| list.iter().any(|s| s["process"] == role))
}

fn assert_no_nested_stage(report: &Value, name: &str) {
    let spans: Vec<(String, f64, f64)> = report["stages"]
        .as_array()
        .expect("stages array")
        .iter()
        .filter(|s| s["name"] == name)
        .map(|s| {
            (
                s["process"].as_str().unwrap().to_owned(),
                s["start_ms"].as_f64().unwrap(),
                s["end_ms"].as_f64().unwrap(),
            )
        })
        .collect();
    for (i, (p1, s1, e1)) in spans.iter().enumerate() {
        for (p2, s2, e2) in spans.iter().skip(i + 1) {
            if p1 == p2 {
                assert!(
                    e1 <= s2 || e2 <= s1,
                    "nested `{name}` spans in {p1}: ({s1}..{e1}) vs ({s2}..{e2})"
                );
            }
        }
    }
}

fn assert_valid_spans(report: &Value) {
    let stages = report["stages"].as_array().expect("stages array");
    assert!(!stages.is_empty(), "expected non-empty stages");
    for span in stages {
        let start = span["start_ms"].as_f64().expect("start_ms");
        let end = span["end_ms"].as_f64().expect("end_ms");
        assert!(start >= 0.0 && end >= start, "bad span: {span}");
        let role = span["process"].as_str().expect("process");
        assert!(
            matches!(role, "starter" | "coordinator" | "worker"),
            "unexpected process role: {role}"
        );
    }
}

fn assert_cold_run(cold: &Value) {
    assert_valid_spans(cold);
    for role in ["starter", "coordinator", "worker"] {
        assert!(has_role(cold, role), "missing role {role}: {cold}");
    }
    for stage in [
        "cli_parse",
        "config_load",
        "selection",
        "queue_sizing",
        "queue_admission",
        "coordinator_scope_start",
        "scope_start",
        "worker_start",
        "metadata",
        "build_plan",
        "build_compile_link",
        "test_discover",
        "test_list",
        "test_run",
        "case_start",
        "case_run",
        "judging",
        "cache_checkout_list",
        "cache_export_metadata",
        "cache_export_before",
        "cache_store_snapshot",
        "cache_tool_probe",
        "cache_store_write",
        "launcher_retire",
        "scope_retire",
        "report",
    ] {
        assert!(has_stage(cold, stage), "missing stage {stage} in cold run");
    }
    assert!(
        !cold["stages"]
            .as_array()
            .expect("stages array")
            .iter()
            .any(|s| s["process"] == "worker" && s["name"] == "cache_before_snapshot"),
        "wave-0 workers must reuse coordinator before-snapshots instead of taking their own: {cold}"
    );
    let counts = cold["counts"].as_object().expect("counts object");
    assert_cold_counts(counts);
}

fn assert_cold_counts(counts: &serde_json::Map<String, Value>) {
    let workers = counts["worker_processes"].as_u64().unwrap_or(0);
    let re_execs = counts["re_execs"].as_u64().unwrap_or(0);
    assert_eq!(workers, 4, "{counts:?}");
    assert_eq!(
        re_execs, 0,
        "coordinator and workers must not restart: {counts:?}"
    );
    assert_eq!(
        counts["config_loads"].as_u64(),
        Some(1 + workers),
        "{counts:?}"
    );
    // 1 coordinator pre-run metadata + 1 shared build + 3 post-run worker refreshes.
    assert_eq!(
        counts["cargo_metadata_calls"].as_u64(),
        Some(5),
        "{counts:?}"
    );
    assert_eq!(
        counts["rustc_version_calls"].as_u64(),
        Some(1),
        "{counts:?}"
    );
    assert_eq!(counts["input_snapshots"].as_u64(), Some(6), "{counts:?}");
    let list_calls = counts["list_calls"].as_u64().unwrap_or(0);
    assert_eq!(list_calls, 6, "two list calls per binary: {counts:?}");
    assert_eq!(
        counts["case_temp_dirs"].as_u64(),
        Some(list_calls + 3),
        "{counts:?}"
    );
    // Includes the boundary warning inventory, HEAD declaration checks
    // and ignored directory listings for this multi-worker cold run.
    // Config discovery adds one tracked .fastignore listing and one
    // batched check-ignore per invocation, shared with the workers.
    // The package check and the first look of the checkout share one listing.
    assert_eq!(counts["git_processes"].as_u64(), Some(31), "{counts:?}");
    assert!(
        counts["child_processes"].as_u64().unwrap_or(0) >= 10,
        "{counts:?}"
    );
}

/// Target workers read no commit, so each target's stored history names the one the coordinator
/// read before any target started.
fn assert_history_names_head(sample: &Sample) {
    let repo = fastgate_workspace::git::Repo::open(sample.dir.path()).unwrap();
    let head = repo.head().unwrap();
    assert!(head.is_some());
    let (status, _) = sample.json(&["status"]);
    for name in NAMES {
        let stored = &status["worktree"]["targets"][name]["commit"];
        assert_eq!(stored.as_str(), head.as_deref(), "{status}");
    }
}

fn assert_reused_run(reused: &Value) {
    assert_valid_spans(reused);
    assert!(has_stage(reused, "coordinator_reuse"));
    for never in [
        "queue_sizing",
        "queue_admission",
        "coordinator_scope_start",
        "scope_start",
    ] {
        assert!(!has_stage(reused, never), "{never}: {reused}");
    }
    let counts = reused["counts"].as_object().expect("counts object");
    let workers = counts["worker_processes"].as_u64().unwrap_or(0);
    let re_execs = counts["re_execs"].as_u64().unwrap_or(0);
    assert_eq!(workers, 0, "{counts:?}");
    assert_eq!(re_execs, 0, "the starter must not restart: {counts:?}");
    assert_eq!(
        counts["config_loads"].as_u64(),
        Some(1 + workers),
        "{counts:?}"
    );
    // The package check and the first look share one listing.
    assert_eq!(counts["git_processes"].as_u64(), Some(12), "{counts:?}");
    assert_eq!(counts["list_calls"].as_u64(), Some(0), "{counts:?}");
    assert_eq!(counts["case_temp_dirs"].as_u64(), Some(0), "{counts:?}");
    assert_eq!(
        counts["cargo_metadata_calls"].as_u64(),
        Some(1),
        "{counts:?}"
    );
    assert_eq!(
        counts["rustc_version_calls"].as_u64(),
        Some(1),
        "{counts:?}"
    );
    assert_eq!(counts["input_snapshots"].as_u64(), Some(6), "{counts:?}");
    assert!(counts["files_hashed"].as_u64().is_some(), "{counts:?}");
}

fn assert_changed_lane(fixture: &Fixture) {
    fs::write(
        fixture.sample.dir.path().join("alpha/src/lib.rs"),
        "#[test]\nfn ok_alpha() { assert_eq!(2 + 2, 4); }\n// touched\n",
    )
    .unwrap();
    let changed = fixture.run_json_args(&["run", "--json", "--changed", "HEAD"], &[]);
    assert_valid_spans(&changed);
    assert!(has_stage(&changed, "change_detection"));
    assert!(has_stage(&changed, "selection"));
    assert_no_nested_stage(&changed, "selection");
    // The changed lane alone reaches a worker. Each process that picks opens the checkout
    // once and takes the tracked names from the same comparison, whose listing its first look
    // of the checkout takes too.
    assert_eq!(changed["targets"].as_array().unwrap().len(), 1, "{changed}");
    assert_eq!(changed["targets"][0]["name"], "alpha", "{changed}");
    let counts = &changed["counts"];
    assert_eq!(counts["input_snapshots"].as_u64(), Some(3), "{counts}");
    assert_eq!(counts["git_processes"].as_u64(), Some(27), "{counts}");
}

/// The coordinator writes what it hands its workers before it has all that they need.
#[cfg(unix)]
#[test]
fn a_run_that_ends_before_its_first_worker_leaves_no_handoff_file() {
    let fixture = Fixture::new();
    let tools = tempfile::tempdir().unwrap();
    let logs = fixture.sample.home.path().join("fastgate/logs");
    // A file where the run keeps the table of its builds, put there while it looks at its targets.
    let body = format!(
        "for run in '{}'/*/*/; do [ -d \"$run\" ] && touch \"$run.rust-build-turn\"; done",
        logs.display()
    );
    let path = crate::common::fixture::cargo_shim(tools.path(), &body);
    let mut run = fixture.sample.kept_command();
    run.args(["run", "--json"]).args(NAMES).env("PATH", path);
    let (doc, exit) = document(&run.output().unwrap());
    assert_eq!(exit, 3, "{doc}");
    assert_eq!(doc["targets"], Value::Null, "{doc}");
    assert_no_shared_metadata_left(fixture.sample.home.path());
}

#[test]
fn multi_target_run_reports_stages_and_pinned_counts() {
    let fixture = Fixture::new();

    let cold = fixture.run_json(&[], &[]);
    assert_cold_run(&cold);
    assert_no_shared_metadata_left(fixture.sample.home.path());
    assert_history_names_head(&fixture.sample);

    let reused = fixture.run_json(&[], &[]);
    assert_eq!(reused["width"], 0, "expected fully reused run: {reused}");
    assert_reused_run(&reused);

    let re_exec = fixture.run_json(&[], &[("SHLVL", "2")]);
    assert_eq!(re_exec["width"], 0, "expected fully reused run: {re_exec}");
    assert_valid_spans(&re_exec);
    assert!(has_stage(&re_exec, "session_re_exec"));
    assert_eq!(re_exec["counts"]["re_execs"].as_u64(), Some(1));
    assert_eq!(
        re_exec["counts"]["config_loads"].as_u64().unwrap_or(0),
        reused["counts"]["config_loads"].as_u64().unwrap_or(0) + 1
    );

    // Stripped session variables cause only the starter to restart, never coordinator or workers.
    let no_cache_re_exec =
        fixture.run_json(&["--no-cache"], &[("SHLVL", "2"), ("HC_TERMINAL_ID", "t1")]);
    assert_valid_spans(&no_cache_re_exec);
    assert_eq!(no_cache_re_exec["counts"]["re_execs"].as_u64(), Some(1));
    assert_eq!(
        no_cache_re_exec["counts"]["worker_processes"].as_u64(),
        Some(4)
    );

    assert_changed_lane(&fixture);

    // A run its stored passes answer in part sizes one queue request, for what they left.
    fs::write(
        fixture.sample.dir.path().join("beta/src/lib.rs"),
        "#[test]\nfn ok_beta() { assert_eq!(2 + 2, 4); }\n// touched\n",
    )
    .unwrap();
    let partly = fixture.run_json(&[], &[]);
    assert_reused(&partly, &["gamma"]);
    assert!(target(&partly, "beta")["reused"].is_null(), "{partly}");
    let stages = partly["stages"].as_array().expect("stages array");
    let sizing: Vec<&Value> = stages
        .iter()
        .filter(|s| s["name"] == "queue_sizing")
        .collect();
    assert_eq!(sizing.len(), 1, "{partly}");
    assert_eq!(sizing[0]["process"], "starter", "{partly}");
}

#[test]
fn command_target_emits_command_run_span() {
    let sample = Sample::new();
    let root = sample.dir.path();
    crate::common::write_project(
        root.join("fastgate.toml"),
        "[target.echo]\nrunner = 'command'\ncommand = ['true']\n",
    )
    .unwrap();
    commit(root, "command target fixture");
    let report = Fixture { sample }.run_json_args(&["run", "--json", "echo"], &[]);
    assert_valid_spans(&report);
    assert!(has_stage(&report, "command_run"));
}

mod reuse;
