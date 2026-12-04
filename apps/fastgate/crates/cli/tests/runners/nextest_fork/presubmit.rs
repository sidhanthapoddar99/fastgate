mod command;

use super::{TARGET, project};
use crate::common::{self, LIGHT_JOBS, code, fixture, stdout};
use serde_json::Value;
use std::fs;

#[test]
fn configured_presubmit_checks_ignored_cases_and_fails_on_a_missing_case() {
    let sample = project("#[test] fn ordinary() {}\n#[test] #[ignore] fn smoke() {}\n");
    let root = sample.dir.path();
    let home = sample.home.path().join("fastgate");
    fs::write(
        root.join("fastgate.toml"),
        format!(
            "{TARGET}
run-ignored = 'all'
owns = ['src/**']

[target.rust.presubmit]
smoke = 'smoke.cases'
mode = 'smoke-only'
"
        ),
    )
    .unwrap();
    fs::write(root.join("smoke.cases"), "fork-fixture smoke\n").unwrap();
    common::git(root, &["add", "."]);
    common::git(root, &["commit", "-qm", "declare the smoke case"]);
    let worker = tempfile::tempdir_in(root.parent().unwrap()).unwrap();
    let checkout = worker.path().join("checkout");
    common::git(
        root,
        &["worktree", "add", "--detach", checkout.to_str().unwrap()],
    );
    let repo = fastgate_git::Repo::open(&checkout).unwrap();
    let base = repo.head().unwrap().unwrap();
    fs::write(
        checkout.join("src/lib.rs"),
        "#[test] fn ordinary() {}\n#[test] #[ignore] fn smoke() {}\n// changed\n",
    )
    .unwrap();
    let run = |extra: &[&str]| {
        let args = ["run", "rust", "--json", "--no-cache"]
            .into_iter()
            .chain(extra.iter().copied())
            .collect::<Vec<_>>();
        fixture::run(&checkout, &home, &args, &[LIGHT_JOBS])
    };
    let presubmit = ["--test-presubmit", &base];
    assert_passes(run(&presubmit), 1);
    assert_passes(run(&[]), 2);

    fs::write(checkout.join("smoke.cases"), "fork-fixture gone\n").unwrap();
    let missing = run(&presubmit);
    assert_eq!(code(&missing), 3, "{}", stdout(&missing));
    assert!(
        stdout(&missing).contains("fork-fixture gone"),
        "{}",
        stdout(&missing)
    );
    assert_passes(run(&[]), 2);
}

fn assert_passes(run: std::process::Output, cases: usize) {
    assert_eq!(code(&run), 0, "{}\n{}", stdout(&run), common::stderr(&run));
    let result: Value = serde_json::from_slice(&run.stdout).unwrap();
    assert_eq!(
        result["targets"][0]["cases"]["passed"].as_u64(),
        Some(cases as u64),
        "{result}"
    );
}

#[test]
fn changed_member_presubmit_limits_the_heavy_binary_but_all_runs_every_case() {
    let sample = project("#[test] fn ordinary_unit() {}\n");
    let root = sample.dir.path();
    heavy_fixture(root);
    let worker = tempfile::tempdir_in(root.parent().unwrap()).unwrap();
    let checkout = worker.path().join("checkout");
    common::git(
        root,
        &["worktree", "add", "--detach", checkout.to_str().unwrap()],
    );
    let base = fastgate_git::Repo::open(&checkout)
        .unwrap()
        .head()
        .unwrap()
        .unwrap();
    edit_heavy_fixture(&checkout);
    let home = sample.home.path().join("fastgate");
    let mut expected = vec![
        "fork-fixture ordinary_unit",
        "fork-fixture::heavy alternate::replacement",
        "fork-fixture::heavy changed::added::new_case",
        "fork-fixture::heavy changed::edited",
        "fork-fixture::heavy generated",
        "fork-fixture::heavy unchanged::smoke",
    ];
    assert_gate_cases(
        &checkout,
        &home,
        &["--test-target", "rust", "--test-presubmit", &base],
        &mut expected,
    );
    expected.push("fork-fixture::heavy unchanged::skipped");
    assert_gate_cases(&checkout, &home, &["--test-all"], &mut expected);
}

fn assert_gate_cases(
    checkout: &std::path::Path,
    home: &std::path::Path,
    extra: &[&str],
    expected: &mut [&str],
) {
    let mut args = vec![
        "gate",
        "--json",
        "--no-cache",
        "--max-threads",
        "2",
        "--max-memory",
        "4GiB",
    ];
    args.extend(extra);
    let gate = fixture::run(checkout, home, &args, &[(LIGHT_JOBS.0, "2048")]);
    assert_eq!(
        code(&gate),
        0,
        "{}\n{}",
        stdout(&gate),
        common::stderr(&gate)
    );
    let result: Value = serde_json::from_slice(&gate.stdout).unwrap();
    let test = &result["rungs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|rung| rung["name"] == "test")
        .unwrap()["details"];
    let dir = std::path::Path::new(test["run_dir"].as_str().unwrap()).join("rust");
    let cases: Vec<Value> =
        serde_json::from_slice(&fs::read(dir.join("fork.junit.json")).unwrap()).unwrap();
    let mut passed = cases
        .iter()
        .filter(|case| case["reported"] == "passed")
        .map(|case| case["id"].as_str().unwrap())
        .collect::<Vec<_>>();
    passed.sort_unstable();
    expected.sort_unstable();
    assert_eq!(passed, expected);
    assert_eq!(test["cases"]["passed"], expected.len(), "{result}");
}

fn edit_heavy_fixture(checkout: &std::path::Path) {
    fs::write(
        checkout.join("tests/changed.rs"),
        "mod added;\n#[test] fn edited() {}\n",
    )
    .unwrap();
    fs::create_dir(checkout.join("tests/changed")).unwrap();
    fs::write(
        checkout.join("tests/changed/added.rs"),
        "#[test] fn new_case() {}\n",
    )
    .unwrap();
    fs::write(
        checkout.join("tests/replacement.rs"),
        "mod alternate { #[test] fn replacement() {} }\n",
    )
    .unwrap();
}

fn heavy_fixture(root: &std::path::Path) {
    let path = root.join("Cargo.toml");
    let manifest = fs::read_to_string(&path).unwrap();
    fs::write(
        path,
        format!(
            "{manifest}autotests = false\n\n[[test]]\nname = 'heavy'\npath = 'tests/main.rs'\n"
        ),
    )
    .unwrap();
    fs::create_dir(root.join("tests")).unwrap();
    fs::write(
        root.join("tests/main.rs"),
        r#"
mod changed;
mod unchanged;
mod alternate;
include!("replacement.rs");
macro_rules! generated_test { () => { #[test] fn generated() {} }; }
generated_test!();
"#,
    )
    .unwrap();
    fs::write(root.join("tests/changed.rs"), "#[test] fn original() {}\n").unwrap();
    fs::write(
        root.join("tests/alternate.rs"),
        "#![cfg(not(test))]\n#[test] fn replacement() {}\n",
    )
    .unwrap();
    fs::write(
        root.join("tests/replacement.rs"),
        "// vacant before the edit\n",
    )
    .unwrap();
    fs::write(
        root.join("tests/unchanged.rs"),
        "#[test] fn smoke() {}\n#[test] fn skipped() {}\n",
    )
    .unwrap();
    fs::write(
        root.join("smoke.cases"),
        "fork-fixture::heavy unchanged::smoke\n",
    )
    .unwrap();
    fs::write(
        root.join("fastgate.toml"),
        r#"
[target.rust]
runner = 'rust'
budget = '30s'
owns = ['src/**', 'tests/**']

[target.rust.presubmit]
smoke = 'smoke.cases'
mode = 'changed-members'
heavy-binaries = ['fork-fixture::heavy']
"#,
    )
    .unwrap();
    common::git(root, &["add", "."]);
    common::git(
        root,
        &["commit", "-qm", "declare the heavy integration binary"],
    );
}
