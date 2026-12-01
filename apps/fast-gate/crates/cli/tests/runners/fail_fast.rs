//! Stopping a run, draining work already admitted, and testing the failing module.

use crate::common::{Sample, code, fixture, stdout};
use fast_gate_home::{Home, Located, Source, Store};
use fast_gate_timings::{KEEP_RUNS, case_stats, open_reader, open_reader_at, target_stats};
use serde_json::Value;
use std::fs;
use std::path::Path;

const NEXT: &str = r#"
[share]
cpu = "2"

[target.rust]
runner = "rust"
manifest = "Cargo.toml"

[target.zz-selected]
runner = "command"
command = ["touch", "later-ran"]
"#;

const CASES: &str = r#"
#[cfg(test)]
mod section {
    #[test]
    fn a_selected_failure() {
        if std::env::var_os("FIXTURE_WAIT_FOR_PEER").is_some() {
            let until = std::time::Instant::now() + std::time::Duration::from_secs(3);
            while !std::path::Path::new("peer-started").exists() {
                assert!(std::time::Instant::now() < until, "peer was never admitted");
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }
        panic!("planted failure");
    }

    #[test]
    fn extra_neighbour() {
        std::fs::write("neighbour-ran", "").unwrap();
    }

    mod nested {
        #[test]
        fn extra_neighbour() {
            std::fs::write("nested-ran", "").unwrap();
        }
    }
}

#[cfg(test)]
mod unrelated {
    #[test]
    fn b_selected_peer() {
        std::fs::write("peer-started", "").unwrap();
        if std::env::var_os("FIXTURE_WAIT_FOR_PEER").is_some() {
            std::thread::sleep(std::time::Duration::from_millis(250));
        }
        std::fs::write("peer-finished", "").unwrap();
    }

    #[test]
    fn c_selected_omitted() {
        std::fs::write("omitted-ran", "").unwrap();
    }
}
"#;

fn write_fixture(dir: &Path, lanes: u32) {
    fs::create_dir(dir.join("src")).expect("source directory");
    fs::create_dir(dir.join(".config")).expect("nextest config directory");
    fs::write(dir.join("src/lib.rs"), CASES).expect("tests");
    fs::write(dir.join("fast-gate.toml"), NEXT).expect("targets");
    fs::write(
        dir.join("Cargo.toml"),
        "[package]\nname = 'fail-fast-fixture'\nversion = '0.1.0'\nedition = '2024'\n",
    )
    .expect("manifest");
    fixture::lock(dir, "fail-fast-fixture");
    fs::write(
        dir.join(".config/nextest.toml"),
        format!(
            r#"
[test-groups.fixture]
max-threads = {lanes}

[[profile.default.overrides]]
filter = 'all()'
test-group = 'fixture'

[[profile.default.overrides]]
filter = 'test(=section::a_selected_failure)'
priority = 100

[[profile.default.overrides]]
filter = 'test(=unrelated::b_selected_peer)'
priority = 90
"#
        ),
    )
    .expect("deterministic admission order");
}

#[test]
fn nextest_drains_admitted_cases_and_runs_only_the_exact_neighbourhood() {
    let sample = Sample::new();
    let dir = sample.dir.path();
    let parallel = std::thread::available_parallelism().is_ok_and(|n| n.get() >= 2);
    write_fixture(dir, if parallel { 2 } else { 1 });
    let env = [("FIXTURE_WAIT_FOR_PEER", "1")];
    let out = fixture::run(
        dir,
        &sample.home.path().join("fastgate"),
        &[
            "run",
            "rust",
            "zz-selected",
            "--filter",
            "selected",
            "--json",
        ],
        if parallel { &env } else { &[] },
    );
    let doc: Value = serde_json::from_slice(&out.stdout).expect("a JSON report");
    assert_eq!(code(&out), 1, "{}", stdout(&out));
    assert_stopped_report(&doc, parallel);
    assert_eq!(dir.join("peer-finished").is_file(), parallel);
    assert!(dir.join("neighbour-ran").is_file());
    for marker in ["nested-ran", "omitted-ran", "later-ran"] {
        assert!(!dir.join(marker).exists(), "{marker} unexpectedly exists");
    }
    let (history, _) = sample.json(&["times", "rust", "--slowest", "100"]);
    let rows = history["cases"].as_array().expect("stored case history");
    assert!(rows.iter().all(|row| {
        !row["case_id"]
            .as_str()
            .unwrap()
            .ends_with("c_selected_omitted")
    }));
}
fn assert_stopped_report(doc: &Value, parallel: bool) {
    let stopped = &doc["stopped"];
    assert_eq!(stopped["target"], "rust", "{doc}");
    assert!(
        stopped["first_case"]
            .as_str()
            .unwrap()
            .ends_with(" section::a_selected_failure"),
        "{doc}"
    );
    assert_eq!(doc["failures"][0]["case"], stopped["first_case"], "{doc}");
    assert_eq!(
        stopped["neighbourhood"].as_array().unwrap().len(),
        1,
        "{doc}"
    );
    assert!(
        stopped["neighbourhood"][0]["case"]
            .as_str()
            .unwrap()
            .ends_with(" section::extra_neighbour"),
        "{doc}"
    );
    assert_eq!(stopped["neighbourhood"][0]["status"], "passed");
    let omitted = stopped["not_run"].as_array().expect("known unrun cases");
    assert_eq!(omitted.len(), if parallel { 1 } else { 2 }, "{doc}");
    assert!(
        omitted.iter().any(|id| id
            .as_str()
            .unwrap()
            .ends_with(" unrelated::c_selected_omitted")),
        "{doc}"
    );
    // The other target can acquire its own job. If admitted, its filter miss
    // contributes no case. Otherwise the report must name it as untouched.
    let untouched = stopped["untouched_targets"].as_array().unwrap();
    if untouched.is_empty() {
        assert!(
            doc["targets"]
                .as_array()
                .unwrap()
                .iter()
                .any(|target| target["name"] == "zz-selected")
                || stopped["stopped_targets"] == serde_json::json!(["zz-selected"]),
            "{doc}"
        );
    } else {
        assert_eq!(untouched, &[serde_json::json!("zz-selected")]);
    }
    assert!(
        stopped["rerun"]
            .as_str()
            .unwrap()
            .starts_with("fast-gate run --no-fail-fast --filter selected rust")
    );
}

#[test]
fn an_unfiltered_stop_keeps_full_target_history_and_verified_case_results() {
    let sample = Sample::new();
    let dir = sample.dir.path();
    write_fixture(dir, 1);
    fs::write(
        dir.join("fast-gate.toml"),
        format!("[project]\nid = 'fail-fast-history'\n{NEXT}"),
    )
    .expect("known project ID");
    let home = Home::open(&Located {
        path: sample.home.path().join("fastgate"),
        source: Source::Variable,
    })
    .expect("fixture home");
    seed_full_history(&home);

    let out = fixture::run(dir, home.root(), &["run", "rust", "--json"], &[]);
    assert_eq!(code(&out), 1, "{}", stdout(&out));
    let doc: Value = serde_json::from_slice(&out.stdout).expect("report");
    assert!(
        doc["stopped"]["not_run"]
            .as_array()
            .is_some_and(|ids| !ids.is_empty())
    );
    assert_full_history(&home);
}

fn seed_full_history(home: &Home) {
    let mut store = Store::open(home).expect("fixture store");
    store
        .batch(|tx| {
            for i in 0..KEEP_RUNS {
                let id = format!("full-{i}");
                let started = i64::try_from(i).expect("small index");
                tx.execute(
                "INSERT INTO run (id, project, started_ms, worktree, width, over_full, fast_gate)
                 VALUES (?1, 'fail-fast-history', ?2, 'w', 1, 0, 'previous')",
                (&id, started),
            )?;
                tx.execute(
                    "INSERT INTO target_run (run_id, target, status, wall_ns)
                 VALUES (?1, 'rust', 'passed', 60000000000)",
                    [&id],
                )?;
            }
            tx.execute(
                "INSERT INTO keyed_case_run
               (run_id, target, whole, case_key, case_id, attempt, status, duration_ns)
             VALUES ('full-0', 'rust', 0, 'oldest', 'oldest', 1, 'passed', 1000000)",
                [],
            )?;
            Ok(())
        })
        .expect("seed full history");
}

fn assert_full_history(home: &Home) {
    let reader = open_reader(home).unwrap().expect("history");
    let stats = target_stats(&reader, "fail-fast-history", "rust")
        .unwrap()
        .unwrap();
    assert_eq!((stats.runs, stats.last_ms), (KEEP_RUNS, 60_000.0));
    let cases = case_stats(&reader, "fail-fast-history", Some("rust")).unwrap();
    assert!(cases.iter().any(|case| case.case_id == "oldest"));
    assert!(cases.iter().any(|case| {
        case.case_id.ends_with(" section::extra_neighbour") && case.last_status == "passed"
    }));
    let saved: (String, String) = reader
        .connection()
        .query_row(
            "SELECT t.completion, c.status FROM target_run t JOIN keyed_case_run c
           ON t.run_id = c.run_id AND t.target = c.target
         WHERE t.target = 'rust' AND c.case_id LIKE '%section::a_selected_failure'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("stored failure");
    assert_eq!(saved, ("stopped".into(), "failed".into()));
}

#[test]
fn a_complete_failed_command_still_contributes_a_full_timing() {
    let sample = Sample::new();
    fs::write(
        sample.dir.path().join("fast-gate.toml"),
        r#"
[project]
id = "fail-fast-history"

[target.a]
runner = "command"
command = ["false"]
"#,
    )
    .expect("command config");
    let (doc, out) = sample.json(&["run", "a"]);
    assert_eq!(code(&out), 1, "{doc}");
    assert_eq!(doc["stopped"]["target"], "a");
    let reader = open_reader_at(&sample.home.path().join("fastgate"))
        .unwrap()
        .expect("history");
    let stats = target_stats(&reader, "fail-fast-history", "a")
        .unwrap()
        .expect("the command ran to completion");
    assert_eq!(stats.runs, 1);
}

#[test]
fn a_command_failure_stops_later_targets() {
    let sample = Sample::new();
    let dir = sample.dir.path();
    let targets = r#"
[share]
cpu = "1"

[target.a]
runner = "command"
command = ["false"]

[target.b]
runner = "command"
command = ["touch", "later-ran"]
"#;
    fs::write(dir.join("fast-gate.toml"), targets).expect("default config");
    let (stopped, output) = sample.json(&["run", "a", "b"]);
    assert_eq!(code(&output), 1, "{stopped}");
    assert_eq!(
        stopped["stopped"]["untouched_targets"],
        serde_json::json!(["b"])
    );
    assert!(!dir.join("later-ran").exists());
    assert_eq!(stopped["next"][0], stopped["stopped"]["rerun"]);
    assert_eq!(
        stopped["stopped"]["rerun"],
        "fast-gate run --no-fail-fast b"
    );
}

#[test]
fn both_opt_outs_run_every_case_and_the_later_target_with_real_nextest() {
    for flag in [Some("--no-fail-fast"), None] {
        let sample = Sample::new();
        let dir = sample.dir.path();
        write_fixture(dir, 1);
        if flag.is_none() {
            fs::write(
                dir.join("fast-gate.toml"),
                format!("[defaults]\nfail_fast = false\n{NEXT}"),
            )
            .expect("config opt-out");
        }
        let mut args = vec!["run", "rust", "zz-selected", "--json"];
        args.extend(flag);
        let out = fixture::run(dir, &sample.home.path().join("fastgate"), &args, &[]);
        let full: Value = serde_json::from_slice(&out.stdout).expect("full nextest report");
        assert_eq!(code(&out), 1, "{flag:?}: {full}");
        assert!(full["stopped"].is_null(), "{flag:?}: {full}");
        for marker in [
            "peer-finished",
            "neighbour-ran",
            "nested-ran",
            "omitted-ran",
            "later-ran",
        ] {
            assert!(dir.join(marker).is_file(), "{flag:?} omitted {marker}");
        }
    }
}

#[test]
fn an_unrunnable_neighbour_stays_unrun_and_keeps_the_first_failure() {
    let sample = Sample::new();
    let dir = sample.dir.path();
    write_fixture(dir, 1);
    fs::write(
        dir.join("fast-gate.toml"),
        format!("[defaults]\nrust-runner = 'nextest'\n{NEXT}"),
    )
    .expect("external nextest configuration");
    let tools = tempfile::tempdir().expect("tool fixture");
    let path = fixture::cargo_shim(
        tools.path(),
        r#"if [ "$1 $2" = 'nextest run' ]; then
    for arg in "$@"; do
        [ "$arg" != --no-fail-fast ] || exit 101
    done
fi"#,
    );
    let out = fixture::run(
        dir,
        &sample.home.path().join("fastgate"),
        &["run", "rust", "zz-selected", "--json"],
        &[("PATH", &path)],
    );
    let doc: Value = serde_json::from_slice(&out.stdout).expect("a JSON report");
    assert_eq!(code(&out), 3, "{doc}");
    assert_eq!(
        doc["failures"][0]["case"], doc["stopped"]["first_case"],
        "{doc}"
    );
    assert_eq!(doc["failures"][0]["status"], "failed", "{doc}");
    let neighbour = &doc["stopped"]["neighbourhood"][0];
    assert_eq!(neighbour["status"], "not_run", "{doc}");
    assert!(
        doc["stopped"]["not_run"]
            .as_array()
            .expect("known unrun cases")
            .contains(&neighbour["case"]),
        "{doc}"
    );
    assert_eq!(
        doc["stopped"]["untouched_targets"],
        serde_json::json!(["zz-selected"])
    );
    assert!(!dir.join("later-ran").exists());
}
