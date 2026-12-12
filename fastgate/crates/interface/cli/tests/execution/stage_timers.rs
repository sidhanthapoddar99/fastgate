//! Stage timers and repeated-work counters appear in `run --json` across starter, coordinator and
//! target worker processes, and stay pinned on a multi-target fixture.

use crate::common::{self, Sample, fixture};
use serde_json::Value;
use std::fs;
use std::path::Path;

const NAMES: [&str; 3] = ["alpha", "beta", "gamma"];

/// Leaves nothing for fastgate to remove or set, so a run starts without restarting itself.
fn without_session(cmd: &mut std::process::Command) {
    for (name, _) in std::env::vars_os() {
        let locale = name
            .to_str()
            .is_some_and(fastgate_base::env::is_locale_name);
        if locale || fastgate_workspace::config::session_environment::strips(&name, &[], &[]) {
            cmd.env_remove(name);
        }
    }
    if let Some(locale) = fastgate_base::env::fixed_locale() {
        cmd.env("LC_ALL", locale);
    }
}
pub(super) struct Fixture {
    pub(super) sample: Sample,
    runtime: tempfile::TempDir,
}

impl Fixture {
    pub(super) fn new() -> Self {
        let sample = Sample::new();
        let root = sample.dir.path();
        let mut config = String::new();
        for name in NAMES {
            config.push_str(&format!(
                "[target.{name}]\nrunner = 'rust'\npackages = ['{name}']\nlib = true\n\
                 budget = '30s'\ncache-inputs = 'declared'\n"
            ));
            write_crate(root, name);
        }
        fs::write(root.join("fastgate.toml"), config).unwrap();
        fs::write(
            root.join("Cargo.toml"),
            "[workspace]\nresolver = '3'\nmembers = ['alpha', 'beta', 'gamma']\n",
        )
        .unwrap();
        fs::write(root.join(".gitignore"), "/target\n").unwrap();
        let lock = std::process::Command::new("cargo")
            .args(["generate-lockfile", "--offline"])
            .current_dir(root)
            .output()
            .unwrap();
        assert!(lock.status.success(), "{lock:?}");
        common::git(root, &["add", "-A"]);
        common::git(root, &["commit", "-qm", "stage timers fixture"]);
        let runtime = tempfile::tempdir_in("/dev/shm").expect("tmpfs fixture runtime");
        Self { sample, runtime }
    }

    fn run_json_args(&self, args: &[&str], env: &[(&str, &str)]) -> Value {
        let root = self.sample.dir.path();
        let (mut cmd, _rt) = fixture::command(root, &self.sample.home.path().join("fastgate"));
        let shared = self.runtime.path();
        cmd.env("FASTGATE_PRIVATE_QUEUE", shared)
            .env("FG_TEST_RUNTIME", common::scratch_runtime(shared))
            .env(common::LIGHT_JOBS.0, common::LIGHT_JOBS.1);
        without_session(&mut cmd);
        for (k, v) in env {
            cmd.env(k, v);
        }
        let out = cmd.args(args).output().unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "stdout={stdout}\nstderr={stderr}");
        serde_json::from_str(&stdout).unwrap_or_else(|e| panic!("bad json: {e}\n{stdout}"))
    }

    pub(super) fn run_json(&self, extra: &[&str], env: &[(&str, &str)]) -> Value {
        let mut args = vec!["run", "--json"];
        args.extend_from_slice(extra);
        args.extend_from_slice(&NAMES);
        self.run_json_args(&args, env)
    }
}

fn write_crate(root: &Path, name: &str) {
    let dir = root.join(name);
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(
        dir.join("Cargo.toml"),
        format!("[package]\nname = '{name}'\nversion = '0.1.0'\nedition = '2024'\n"),
    )
    .unwrap();
    fs::write(
        dir.join("src/lib.rs"),
        format!("#[test]\nfn ok_{name}() {{ assert_eq!(2 + 2, 4); }}\n"),
    )
    .unwrap();
}

fn assert_no_shared_metadata_left(root: &Path) {
    fn walk(dir: &Path) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            assert_ne!(
                path.file_name().and_then(|n| n.to_str()),
                Some(".shared-metadata.json"),
                "shared metadata file left behind: {}",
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
        "cache_store_snapshot",
        "cache_tool_probe",
        "cache_store_write",
        "launcher_retire",
        "scope_retire",
        "report",
    ] {
        assert!(has_stage(cold, stage), "missing stage {stage} in cold run");
    }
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
    assert_eq!(
        counts["cargo_metadata_calls"].as_u64(),
        Some(5),
        "{counts:?}"
    );
    assert_eq!(
        counts["rustc_version_calls"].as_u64(),
        Some(7),
        "{counts:?}"
    );
    assert_eq!(counts["input_snapshots"].as_u64(), Some(9), "{counts:?}");
    let list_calls = counts["list_calls"].as_u64().unwrap_or(0);
    assert!(
        matches!(list_calls, 6 | 8 | 10 | 12),
        "expected 2 list calls per binary in discover plus 0..=3 early pairs: {counts:?}"
    );
    assert_eq!(
        counts["case_temp_dirs"].as_u64(),
        Some(list_calls + 3),
        "{counts:?}"
    );
    assert_eq!(counts["git_processes"].as_u64(), Some(44), "{counts:?}");
    assert!(
        counts["child_processes"].as_u64().unwrap_or(0) >= 10,
        "{counts:?}"
    );
}

fn assert_reused_run(reused: &Value) {
    assert_valid_spans(reused);
    assert!(has_stage(reused, "coordinator_reuse"));
    assert!(has_stage(reused, "coordinator_scope_start"));
    assert!(has_stage(reused, "launcher_retire"));
    assert!(has_stage(reused, "scope_retire"));
    let counts = reused["counts"].as_object().expect("counts object");
    let workers = counts["worker_processes"].as_u64().unwrap_or(0);
    let re_execs = counts["re_execs"].as_u64().unwrap_or(0);
    assert_eq!(workers, 1, "{counts:?}");
    assert_eq!(re_execs, 0, "coordinator must not restart: {counts:?}");
    assert_eq!(
        counts["config_loads"].as_u64(),
        Some(1 + workers),
        "{counts:?}"
    );
    assert_eq!(counts["git_processes"].as_u64(), Some(14), "{counts:?}");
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
}

#[test]
fn multi_target_run_reports_stages_and_pinned_counts() {
    let fixture = Fixture::new();

    let cold = fixture.run_json(&[], &[]);
    assert_cold_run(&cold);
    assert_no_shared_metadata_left(fixture.sample.home.path());

    let mut reused = Value::Null;
    for _ in 0..5 {
        let report = fixture.run_json(&[], &[]);
        if report["width"].as_u64() == Some(0) {
            reused = report;
            break;
        }
    }
    assert!(reused.is_object(), "expected fully reused run");
    assert_reused_run(&reused);

    let mut re_exec = Value::Null;
    for _ in 0..5 {
        let report = fixture.run_json(&[], &[("SHLVL", "2")]);
        if report["width"].as_u64() == Some(0) {
            re_exec = report;
            break;
        }
    }
    assert!(re_exec.is_object(), "expected fully reused re-exec run");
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
}

#[test]
fn command_target_emits_command_run_span() {
    let sample = Sample::new();
    let root = sample.dir.path();
    fs::write(
        root.join("fastgate.toml"),
        "[target.echo]\nrunner = 'command'\ncommand = ['true']\n",
    )
    .unwrap();
    common::git(root, &["add", "-A"]);
    common::git(root, &["commit", "-qm", "command target fixture"]);
    let runtime = tempfile::tempdir_in("/dev/shm").expect("tmpfs fixture runtime");
    let (mut cmd, _rt) = fixture::command(root, &sample.home.path().join("fastgate"));
    cmd.env("FASTGATE_PRIVATE_QUEUE", runtime.path())
        .env("FG_TEST_RUNTIME", common::scratch_runtime(runtime.path()))
        .env(common::LIGHT_JOBS.0, common::LIGHT_JOBS.1);
    without_session(&mut cmd);
    let out = cmd.args(["run", "--json", "echo"]).output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "stdout={stdout}\nstderr={stderr}");
    let report: Value = serde_json::from_str(&stdout).unwrap();
    assert_valid_spans(&report);
    assert!(has_stage(&report, "command_run"));
}
