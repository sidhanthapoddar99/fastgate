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
