use super::{
    Sample, code, configure, copy_reporter, flakes_run_again, fs, run_with_sample_rate,
    vitest_args, vitest_project, write,
};
use std::process::Command;

#[test]
#[ignore = "requires user systemd and the pinned FG_RETRY_PYTHON environment"]
fn an_unverified_pytest_protocol_cannot_cache_its_retry() {
    let (fixture, python) = pytest_review_project();
    fs::create_dir(fixture.dir.path().join("tests")).unwrap();
    write(
        &fixture,
        "tests/conftest.py",
        include_str!("retry_protocol.py"),
    );
    write(
        &fixture,
        "tests/test_retry.py",
        include_str!("retry_protocol_case.py"),
    );
    let mut args = pytest_args(&python);
    for extra in [&[][..], &["-n", "2"][..]] {
        args.extend(extra);
        configure(&fixture, &args);
        unproved_pass_runs_again(&fixture);
    }
}

#[test]
#[ignore = "requires user systemd and the pinned FG_RETRY_PYTHON environment"]
fn an_unverified_pytest_crash_hook_withholds_retry_evidence() {
    let (fixture, python) = pytest_review_project();
    write(&fixture, "test_clean.py", "def test_clean():\n    pass\n");
    write(
        &fixture,
        "conftest.py",
        "def pytest_handlecrashitem(crashitem, report, sched):\n    pass\n",
    );
    let mut args = pytest_args(&python);
    args.extend(["-n", "2"]);
    configure(&fixture, &args);
    unproved_pass_runs_again(&fixture);
}

#[test]
#[ignore = "requires user systemd and the pinned FG_RETRY_PYTHON environment"]
fn a_pytest_worker_crash_is_counted_when_the_replacement_has_no_retry_index() {
    let (fixture, python) = pytest_review_project();
    write(&fixture, "conftest.py", include_str!("ordered_workers.py"));
    write(&fixture, "test_crash.py", include_str!("retry_crash.py"));
    let mut args = pytest_args(&python);
    args.extend(["-n", "2"]);
    configure(&fixture, &args);
    flakes_run_again(&fixture, "test_crash", 1);
}

#[test]
#[ignore = "requires user systemd and the pinned FG_RETRY_PYTHON environment"]
fn xdist_crash_retry_counts_once_when_the_replacement_passes() {
    xdist_crash_and_reruns("test_crash_once", 1);
}

#[test]
#[ignore = "requires user systemd and the pinned FG_RETRY_PYTHON environment"]
fn xdist_crash_and_replacement_phase_retry_both_count() {
    xdist_crash_and_reruns("test_crash_and_retry", 2);
}

#[test]
#[ignore = "requires user systemd and the pinned FG_RETRY_PYTHON environment"]
fn xdist_phase_retries_on_both_workers_have_distinct_identities() {
    xdist_crash_and_reruns("test_retry_crash_and_retry", 3);
}

fn xdist_crash_and_reruns(case: &str, retries: u64) {
    let (fixture, python) = pytest_review_project();
    write(
        &fixture,
        "test_crashes.py",
        include_str!("retry_crash_known.py"),
    );
    let mut args = pytest_args(&python);
    args.extend(["-n", "2", "-k", case]);
    configure(&fixture, &args);
    for observed_reports in ["", include_str!("worker_local_reports.py")] {
        write(
            &fixture,
            "conftest.py",
            &format!("{}\n{observed_reports}", include_str!("ordered_workers.py")),
        );
        flakes_run_again(&fixture, case, retries);
    }
}

#[test]
#[ignore = "requires user systemd and the pinned FG_RETRY_PYTHON environment"]
fn pytest_phase_reports_reconcile_final_indices_and_fail_unknown_counts() {
    let (fixture, python) = pytest_review_project();
    write(
        &fixture,
        "test_retry.py",
        include_str!("../pytest_fixture.py"),
    );
    configure(&fixture, &pytest_args(&python));
    for (change, count) in [
        ("del report.rerun", 2),
        ("report.rerun = 0", 2),
        ("report.rerun = 3", 3),
    ] {
        change_final_indices(&fixture, change);
        flakes_run_again(&fixture, "test_retry", count);
    }
    for wrong in ["True", "-1", "'2'"] {
        change_final_indices(&fixture, &format!("report.rerun = {wrong}"));
        for _ in 0..2 {
            let (doc, out) = run_with_sample_rate(&fixture, "0");
            assert_eq!(code(&out), 1, "{doc}");
            let failure = &doc["failures"][0];
            assert_eq!(failure["why"], "flaky", "{doc}");
            assert!(failure.get("retries").is_none(), "{doc}");
            assert_eq!(failure["cause"][0], "flaky: retry count unknown", "{doc}");
            assert_eq!(doc["cache"][0]["decision"], "unkeyable", "{doc}");
        }
    }
}

fn change_final_indices(fixture: &Sample, change: &str) {
    write(
        fixture,
        "conftest.py",
        &format!(
            "import pytest\n\n@pytest.hookimpl(tryfirst=True)\ndef pytest_runtest_logreport(report):\n    if getattr(report, 'rerun', None) == 2:\n        {change}\n"
        ),
    );
}

fn unproved_pass_runs_again(fixture: &Sample) {
    for _ in 0..2 {
        let (doc, out) = run_with_sample_rate(fixture, "0");
        assert_eq!(code(&out), 0, "{doc}");
        assert_eq!(doc["cache"][0]["decision"], "unkeyable", "{doc}");
        assert!(
            doc["cache"][0]["why"]
                .as_str()
                .unwrap()
                .contains("zero retries"),
            "{doc}"
        );
    }
}

#[test]
#[ignore = "requires node and FG_RETRY_VITEST_MODULES from the pinned Vitest install"]
fn vitest_without_a_fastgate_path_leaves_the_project_report_alone() {
    let fixture = vitest_project();
    write(
        &fixture,
        "vitest.config.mjs",
        "export default { test: { outputFile: { junit: 'project.xml' } } };",
    );
    for path in [None, Some(""), Some("  ")] {
        write(&fixture, "project.xml", "project report\n");
        standalone_vitest(&fixture, path, &[]);
        let project = fs::read_to_string(fixture.dir.path().join("project.xml")).unwrap();
        assert_eq!(project, "project report\n", "FASTGATE_JUNIT={path:?}");
        assert!(!fixture.dir.path().join(".vitest/junit").exists());
    }
}

#[test]
#[ignore = "requires node and FG_RETRY_VITEST_MODULES from the pinned Vitest install"]
fn vitest_retry_properties_are_private_to_the_fastgate_report() {
    let fixture = vitest_project();
    write(
        &fixture,
        "peer-reporter.mjs",
        include_str!("peer-reporter.mjs"),
    );
    standalone_vitest(
        &fixture,
        Some("fastgate.xml"),
        &[
            "--reporter=./peer-reporter.mjs",
            "--reporter=junit",
            "--outputFile.junit=peer.xml",
        ],
    );
    for (file, expected) in [("fastgate.xml", true), ("peer.xml", false)] {
        let xml = fs::read_to_string(fixture.dir.path().join(file)).unwrap();
        assert_eq!(xml.contains("fastgate.retries"), expected, "{file}: {xml}");
    }
}

fn pytest_review_project() -> (Sample, String) {
    let python = std::env::var("FG_RETRY_PYTHON").expect("the pinned fixture Python path");
    let fixture = Sample::new();
    write(&fixture, ".gitignore", "**/__pycache__/\n/.pytest_cache/\n");
    copy_reporter(&fixture, "fastgate_pytest_retries.py");
    (fixture, python)
}

fn pytest_args(python: &str) -> Vec<&str> {
    vec![
        python,
        "-m",
        "pytest",
        "-p",
        "fastgate_pytest_retries",
        "--junitxml={junit}",
    ]
}

fn standalone_vitest(fixture: &Sample, path: Option<&str>, extra: &[&str]) {
    let mut command = Command::new("node");
    command
        .current_dir(fixture.dir.path())
        .args(&vitest_args()[1..])
        .args(extra)
        .env_remove("FASTGATE_JUNIT");
    if let Some(path) = path {
        command.env("FASTGATE_JUNIT", path);
    }
    let out = command.output().expect("run Vitest");
    assert!(
        out.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}
