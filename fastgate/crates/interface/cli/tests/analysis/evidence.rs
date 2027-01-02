//! Keep case identity and verdict evidence intact through filtering and redaction.

use crate::common::{Sample, code, fixture, kinds::row, stderr, stdout};
use serde_json::Value;
use std::{fs, path::Path, process::Output};

/// A boundary whose tests are the check `core.unit`.
const BOUNDARY: &str = "language: rust\npaths: ['**']\ntest:\n  unit: {}\n";
const PACKAGE: &str = "[package]\nname = 'evidence-fixture'\nversion = '0.1.0'\nedition = '2024'\n";

fn project(source: &str, boundary: &str) -> Sample {
    let sample = Sample::with_config(&[("boundaries/core.yaml", boundary)]);
    let root = sample.dir.path();
    fs::create_dir(root.join("src")).unwrap();
    fs::write(root.join("Cargo.toml"), PACKAGE).unwrap();
    fs::write(root.join("src/lib.rs"), source).unwrap();
    fixture::lock(root, "evidence-fixture");
    sample
}

fn run(sample: &Sample, args: &[&str], env: &[(&str, &str)]) -> Output {
    fixture::run(
        sample.dir.path(),
        &sample.home.path().join("fastgate"),
        args,
        env,
    )
}

fn json(out: &Output, expected: i32) -> Value {
    assert_eq!(code(out), expected, "{}\n{}", stdout(out), stderr(out));
    serde_json::from_slice(&out.stdout).unwrap()
}

fn names_in(dir: &Path, secret: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut folders = vec![dir.to_owned()];
    while let Some(dir) = folders.pop() {
        for entry in fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                folders.push(path);
            } else if fs::read(&path).is_ok_and(|bytes| {
                bytes
                    .windows(secret.len())
                    .any(|part| part == secret.as_bytes())
            }) {
                found.push(path.display().to_string());
            }
        }
    }
    found
}

#[test]
fn cases_whose_ids_meet_once_masked_are_judged_apart() {
    let sample = project(
        r#"
#[test] fn masked_one() { panic!("the first case failed"); }
#[test] fn masked_two() {}
"#,
        BOUNDARY,
    );
    let out = run(
        &sample,
        &["run", "core.unit", "--no-fail-fast", "--json"],
        &[
            ("FIXTURE_ONE_TOKEN", "masked_one"),
            ("FIXTURE_TWO_TOKEN", "masked_two"),
        ],
    );
    let doc = json(&out, 1);
    assert_eq!(doc["cases"]["selected"], 2, "{doc}");
    assert_eq!(doc["cases"]["passed"], 1, "{doc}");
    assert_eq!(doc["cases"]["failed"], 1, "{doc}");
    let failure = &doc["failures"][0];
    assert_eq!(failure["case"], "evidence-fixture [redacted] #1", "{doc}");
    assert_eq!(failure["rerun"], "fastgate run core.unit", "{doc}");
    let output = format!("{}{}", stdout(&out), stderr(&out));
    for name in ["masked_one", "masked_two"] {
        assert!(!output.contains(name), "{output}");
        let retained = names_in(sample.home.path(), name);
        assert!(retained.is_empty(), "{retained:?}");
    }
}

#[test]
fn a_filter_that_matches_nothing_is_never_shown_raw() {
    let boundary =
        format!("{BOUNDARY}custom:\n  command: {{ type: test, run: ['true'], reads: [] }}\n");
    let sample = project("#[test] fn existing_case() {}\n", &boundary);
    let secret = "fixture-missing-secret";
    for target in ["core.command", "core.unit"] {
        let out = run(
            &sample,
            &["run", target, "--filter", secret],
            &[("DEPLOY_TOKEN", secret)],
        );
        assert_eq!(code(&out), 2, "{}", stderr(&out));
        let output = format!("{}{}", stdout(&out), stderr(&out));
        assert!(!output.contains(secret), "{output}");
        assert!(output.contains("[redacted]"), "{output}");
    }
    assert!(names_in(sample.home.path(), secret).is_empty());
}

#[test]
fn a_masked_filter_keeps_a_selected_failure_beside_a_passing_peer() {
    let boundary = "language: rust\npaths: ['**']\ntest:\n  \
                    unit: { env: { FAIL_FIXTURE: 'yes' } }\n  peer: {}\n";
    let sample = project(
        r#"
#[test]
fn selected_secret_case() {
    assert!(std::env::var_os("FAIL_FIXTURE").is_none(), "fixture failure");
}
"#,
        boundary,
    );
    let secret = "selected_secret_case";
    let out = run(
        &sample,
        &[
            "run",
            "core.unit",
            "core.peer",
            "--filter",
            secret,
            "--no-fail-fast",
            "--json",
        ],
        &[("FIXTURE_TOKEN", secret)],
    );
    let doc = json(&out, 1);
    assert_eq!(row(&doc, "core.unit")["status"], "failed", "{doc}");
    assert_eq!(row(&doc, "core.peer")["status"], "passed", "{doc}");
    assert_eq!(
        doc["failures"][0]["case"], "evidence-fixture [redacted]",
        "{doc}"
    );
    assert!(!stdout(&out).contains(secret), "{doc}");
    assert!(names_in(sample.home.path(), secret).is_empty());
}

/// A file can be named after the account or the key that it is for.
#[test]
fn a_file_name_with_a_secret_is_in_no_run_graph() {
    let sample = project("#[test] fn reads_nothing() {}\n", BOUNDARY);
    let secret = "fixture-account-4711";
    let name = format!("{secret}.txt");
    fs::write(sample.dir.path().join(name), "of the account\n").unwrap();
    let out = run(
        &sample,
        &["run", "core.unit", "--json"],
        &[("FIXTURE_TOKEN", secret)],
    );
    json(&out, 0);
    let graphs = sample.home.path().join("fastgate/run-graphs");
    assert_ne!(names_in(&graphs, "src/lib.rs"), [""; 0]);
    assert_eq!(names_in(&graphs, secret), [""; 0]);
}

#[test]
fn a_failed_inventory_remains_incomplete_and_its_output_is_masked() {
    let sample = project(
        "",
        &BOUNDARY.replace("unit: {}", "unit: { programs: [odd] }"),
    );
    let root = sample.dir.path();
    fs::write(
        root.join("Cargo.toml"),
        format!("{PACKAGE}\n[[test]]\nname = 'odd'\nharness = false\n"),
    )
    .unwrap();
    fs::create_dir(root.join("tests")).unwrap();
    fs::write(
        root.join("tests/odd.rs"),
        r#"
fn main() {
    assert!(std::env::args().any(|arg| arg == "--list"));
    eprintln!("refused inventory with {}", std::env::var("FIXTURE_TOKEN").unwrap());
    std::process::exit(2);
}
"#,
    )
    .unwrap();
    let secret = "fixture-inventory-secret";
    let out = run(
        &sample,
        &["run", "core.unit", "--json"],
        &[("FIXTURE_TOKEN", secret)],
    );
    let doc = json(&out, 3);
    let path = doc["targets"][0]["log"].as_str().unwrap();
    let log = fs::read_to_string(path).unwrap();
    assert!(log.contains("refused inventory with [redacted]"), "{log}");
    assert!(names_in(sample.home.path(), secret).is_empty());
}

#[test]
fn a_failure_with_the_same_case_name_in_three_programs_keeps_its_binary() {
    let sample = project("#[test] fn duplicate() {}\n", BOUNDARY);
    let root = sample.dir.path();
    fs::write(
        root.join("src/main.rs"),
        "fn main() {}\n#[test] fn duplicate() {}\n",
    )
    .unwrap();
    fs::create_dir(root.join("tests")).unwrap();
    fs::write(
        root.join("tests/integration.rs"),
        "#[test] fn duplicate() { panic!(\"integration failed\"); }\n",
    )
    .unwrap();
    let out = run(
        &sample,
        &["run", "core.unit", "--no-fail-fast", "--json"],
        &[],
    );
    let doc = json(&out, 1);
    assert_eq!(doc["cases"]["passed"], 2, "{doc}");
    let case = "evidence-fixture::integration duplicate";
    assert_eq!(doc["failures"][0]["case"], case, "{doc}");
    let rerun = run(
        &sample,
        &["run", "core.unit", "--case", case, "--json"],
        &[],
    );
    let doc = json(&rerun, 1);
    assert_eq!(doc["cases"]["selected"], 1, "{doc}");
    assert_eq!(doc["failures"][0]["case"], case, "{doc}");
}
