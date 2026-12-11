use crate::common::{LIGHT_JOBS, Sample, code};
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

const REPORTERS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../reporters");

mod review;

#[test]
#[ignore = "requires user systemd and FG_RETRY_PYTHON with pinned pytest, rerunfailures and xdist"]
fn pytest_reports_a_retry_in_serial_and_on_workers() {
    let python = std::env::var("FG_RETRY_PYTHON").expect("the pinned fixture Python path");
    let fixture = Sample::new();
    write(&fixture, ".gitignore", "/__pycache__/\n/.pytest_cache/\n");
    write(
        &fixture,
        "test_retry.py",
        include_str!("retry_reporters/pytest_fixture.py"),
    );
    copy_reporter(&fixture, "fastgate_pytest_retries.py");
    let mut args = vec![
        python.as_str(),
        "-m",
        "pytest",
        "-p",
        "fastgate_pytest_retries",
        "--junitxml={junit}",
        "--fail-on-flaky",
    ];
    configure(&fixture, &args);
    flakes_run_again(&fixture, "test_retry", 2);
    args.extend(["-n", "2"]);
    configure(&fixture, &args);
    flakes_run_again(&fixture, "test_retry", 2);
    args.extend(["-k", "test_clean"]);
    configure(&fixture, &args);
    a_clean_pass_proves_zero_retries(&fixture);
}

#[test]
#[ignore = "requires user systemd, node and FG_RETRY_VITEST_MODULES from a pinned Vitest install"]
fn vitest_reports_a_retry_and_distinguishes_repeats() {
    let fixture = vitest_project();
    let mut args = vitest_args();
    configure(&fixture, &args);
    flakes_run_again(&fixture, "passes on retry", 1);
    args.extend(["--testNamePattern", "clean"]);
    configure(&fixture, &args);
    a_clean_pass_proves_zero_retries(&fixture);
}

fn vitest_project() -> Sample {
    let modules = PathBuf::from(
        std::env::var_os("FG_RETRY_VITEST_MODULES").expect("the pinned node_modules path"),
    );
    let fixture = Sample::new();
    let copied = Command::new("cp")
        .arg("-a")
        .arg(&modules)
        .arg(fixture.dir.path().join("node_modules"))
        .status()
        .expect("copy the fixture dependencies");
    assert!(copied.success(), "copying dependencies failed");
    fs::copy(
        modules.with_file_name("package-lock.json"),
        fixture.dir.path().join("package-lock.json"),
    )
    .expect("copy the fixture's dependency lockfile");
    write(&fixture, ".gitignore", "/node_modules/\n");
    write(
        &fixture,
        "package.json",
        r#"{"private":true,"type":"module"}"#,
    );
    write(
        &fixture,
        "retry.test.js",
        include_str!("retry_reporters/vitest_fixture.js"),
    );
    copy_reporter(&fixture, "vitest-retries.mjs");
    fixture
}

fn vitest_args() -> Vec<&'static str> {
    vec![
        "node",
        "./node_modules/vitest/vitest.mjs",
        "run",
        "--reporter=./vitest-retries.mjs",
    ]
}

fn flakes_run_again(fixture: &Sample, name: &str, retries: u64) {
    for _ in 0..2 {
        let (doc, out) = run_reporter(fixture);
        assert_eq!(code(&out), 1, "{doc}");
        let failure = &doc["failures"][0];
        assert!(failure["case"].as_str().unwrap().contains(name), "{doc}");
        assert_eq!(failure["why"], "flaky", "{doc}");
        assert_eq!(failure["retries"], retries, "{doc}");
    }
}

fn a_clean_pass_proves_zero_retries(fixture: &Sample) {
    let (doc, out) = run_reporter(fixture);
    assert_eq!(code(&out), 0, "{doc}");
    let rows = report_rows(&doc);
    assert!(rows.iter().any(|row| row["reported"] == "passed"), "{doc}");
    assert!(
        rows.iter().all(|row| row["reported"] == "skipped"
            || row["reported"] == "passed" && row["retries"] == 0),
        "{rows:?}"
    );
}

fn run_reporter(fixture: &Sample) -> (Value, std::process::Output) {
    fixture.json_with_closed_inheritance(&["run", "t"], &[LIGHT_JOBS])
}

fn report_rows(doc: &Value) -> Vec<Value> {
    let dir = Path::new(doc["run_dir"].as_str().unwrap());
    serde_json::from_slice(&fs::read(dir.join("t").join("report.json")).unwrap()).unwrap()
}

fn configure(fixture: &Sample, args: &[&str]) {
    write(
        fixture,
        "fastgate.toml",
        &format!(
            r#"[target.t]
runner = "command"
junit = true
command = {}
owns = ["*.py", "*.js", "*.mjs", "package.json", "package-lock.json", "tests/**"]
"#,
            serde_json::to_string(args).unwrap()
        ),
    );
}

fn write(fixture: &Sample, relative: &str, content: &str) {
    fs::write(fixture.dir.path().join(relative), content).unwrap();
}

fn copy_reporter(fixture: &Sample, name: &str) {
    fs::copy(
        Path::new(REPORTERS).join(name),
        fixture.dir.path().join(name),
    )
    .unwrap();
}
