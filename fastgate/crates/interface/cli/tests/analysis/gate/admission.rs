use super::{APP, Sample, app_with, fixture, gate, guard_off, statuses, word};
use crate::common::{assert_reused, commit, conforms};
use std::{fs, path::Path};

#[test]
fn an_unrelated_broken_output_does_not_block_the_next_gate_target() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let external = tempfile::tempdir().unwrap();
    let output = external.path().join("first-target");
    configure(&sample, &output);
    let report = gate(&sample, &["--all"], 0);
    let targets = &report["rungs"][2]["details"]["targets"];
    assert_eq!(targets[0]["name"], "two.first", "{report}");
    assert_eq!(targets[1]["name"], "two.second", "{report}");
    assert_eq!(targets[0]["status"], "passed", "{report}");
    assert_eq!(targets[1]["status"], "passed", "{report}");
    assert!(!output.exists() && output.is_symlink());
}

/// Two tests one after another. The first leaves a broken link in the place of its own build folder.
fn configure(sample: &Sample, output: &Path) {
    fs::create_dir(output).unwrap();
    let breaks = r#"mv "$CARGO_TARGET_DIR" "$CARGO_TARGET_DIR.saved"; ln -s "$CARGO_TARGET_DIR" "$CARGO_TARGET_DIR""#;
    let text = format!(
        "paths: [app/**]
custom:
  first:
    type: test
    run: [/bin/sh, -ec, {}]
    parallel: false
    env: {{ CARGO_TARGET_DIR: {output:?} }}
  second: {{ type: test, run: [/bin/true], parallel: false }}
",
        word(breaks)
    );
    sample.config(&[("boundaries/two.yaml", &text)]);
    let home = "reserve:\n  disk-floor: 1KiB\n";
    crate::common::write(sample.home.path(), "fastgate/fastgate.yaml", home);
    sample.machine("cpu=1 memory=1GiB");
}

/// The test rung is answered before the gate asks the queue, so the gate's grant needs to fund the
/// other rungs alone, and the worker reports the rung without starting anything for it.
#[test]
fn a_whole_gate_runs_its_other_rungs_when_stored_passes_answer_its_tests() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let root = sample.dir.path();
    let report = r#"<testsuite name="s"><testcase name="one" time="0"><properties><property name="fastgate.retries" value="0"/></properties></testcase></testsuite>"#;
    fs::write(root.join("app/report.xml"), report).unwrap();
    let command = r#"echo ran >> .git/tests; cp app/report.xml "$FASTGATE_JUNIT""#;
    let options = "    report: junit\n    parallel: false\n";
    sample.write(APP, &(app_with(command) + options));
    commit(root, "a test rung that stores its pass");
    let ran = |log: &str| {
        let text = fs::read_to_string(root.join(".git").join(log)).unwrap();
        text.lines().count()
    };
    let first = gate(&sample, &["--all", "--cache"], 0);
    assert_eq!(statuses(&first), ["passed"; 4], "{first}");
    let checks = ran("tsc.checks");
    // The linter counts every file, and nothing else reads this one.
    fs::write(root.join("notes.txt"), "a note\n").unwrap();
    let second = gate(&sample, &["--all", "--cache"], 0);
    assert_eq!(statuses(&second), ["passed"; 4], "{second}");
    conforms(&sample, &["gate"], &second);
    let tests = &second["rungs"][2]["details"];
    assert_reused(tests, &["app.tests"]);
    assert_eq!(tests["width"], 0, "{second}");
    assert_eq!(ran("tests"), 1, "{second}");
    assert!(ran("tsc.checks") >= checks, "{second}");
    assert!(second["lease"].is_string(), "{second}");
}

/// A tool of another rung writes what the answered test reads. The gate tells it, and runs the test.
#[test]
fn a_gate_runs_a_test_whose_files_another_rung_wrote_after_its_answer() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let root = sample.dir.path();
    // Keep the input in the pass but out of Git's change list. Otherwise a changed
    // gate plan stops the rung before it can revoke its earlier answer.
    fs::write(root.join(".gitignore"), "/app/input.txt\n").unwrap();
    fs::write(root.join(".fastignore"), "!/app/input.txt\n").unwrap();
    fs::write(root.join("app/input.txt"), "one").unwrap();
    let tool = fs::read_to_string(root.join("app/ruff")).unwrap();
    let writes = "\n[ -e ../.git/writes ] && date +%N > input.txt\n";
    let (first, rest) = tool.split_once('\n').unwrap();
    fs::write(root.join("app/ruff"), format!("{first}{writes}{rest}")).unwrap();
    commit(root, "an ignored input of the test rung");
    let tests = |report: &serde_json::Value| report["rungs"][2]["details"].clone();
    gate(&sample, &["--all"], 0);
    let report = gate(&sample, &["--all"], 0);
    assert_reused(&tests(&report), &["app.tests"]);

    fs::write(root.join(".git/writes"), "").unwrap();
    // The linter counts every file, so it runs, and nothing else reads this one.
    fs::write(root.join("notes.txt"), "a note\n").unwrap();
    // The linter's own rung ends with FG9013, because it changed a file while it ran.
    let report = gate(&sample, &["--all"], 3);
    assert!(report.to_string().contains("FG6036"), "{report}");
    let target = &tests(&report)["targets"][0];
    assert_eq!(target["status"], "passed", "{report}");
    assert!(target["reused"].is_null(), "{report}");
    // The files are as they were, and the deleted pass does not answer for them.
    fs::remove_file(root.join(".git/writes")).unwrap();
    fs::write(root.join("app/input.txt"), "one").unwrap();
    let report = gate(&sample, &["--all"], 0);
    let target = &tests(&report)["targets"][0];
    assert!(target["reused"].is_null(), "{report}");
}
