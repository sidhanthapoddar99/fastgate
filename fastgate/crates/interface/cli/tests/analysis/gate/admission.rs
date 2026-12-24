use super::{CONFIG, Sample, fixture, gate, guard_off, statuses, with_test_command};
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
    configure(&sample, &output, None);
    let report = gate(&sample, &["--all"], 0);
    let targets = &report["rungs"][2]["details"]["targets"];
    assert_eq!(targets[0]["name"], "first", "{report}");
    assert_eq!(targets[1]["name"], "second", "{report}");
    assert_eq!(targets[0]["status"], "passed", "{report}");
    assert_eq!(targets[1]["status"], "passed", "{report}");
    assert!(!output.exists() && output.is_symlink());
}

#[test]
fn an_unrelated_broken_output_does_not_block_a_sibling_part() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let external = tempfile::tempdir().unwrap();
    let output = external.path().join("first-part");
    configure(&sample, &output, Some("combined"));
    let report = gate(&sample, &["--all"], 0);
    let target = &report["rungs"][2]["details"]["targets"][0];
    assert_eq!(target["name"], "combined", "{report}");
    let parts = &target["parts"];
    assert_eq!(parts[0]["name"], "first", "{report}");
    assert_eq!(parts[1]["name"], "second", "{report}");
    assert_eq!(parts[0]["status"], "passed", "{report}");
    assert_eq!(parts[1]["status"], "passed", "{report}");
    assert!(!output.exists() && output.is_symlink());
}

fn configure(sample: &Sample, output: &Path, parent: Option<&str>) {
    fs::create_dir(output).unwrap();
    fs::write(
        sample.home.path().join("fastgate/fastgate.toml"),
        "[reserve]\ndisk-floor = '1KiB'\n",
    )
    .unwrap();
    let (group, selection) = parent.map_or((String::new(), ""), |name| {
        (
            format!("[target.{name}]\nrunner = 'parts'\nparts = ['first', 'second']\n"),
            "selection = 'opt-in'",
        )
    });
    let (_, native) = CONFIG.split_once("[target.app-lint]").unwrap();
    let native = native.replace("lane-app-tests", "fixture").replace(
        "follows = [\"app-tests\"]",
        &format!("follows = ['{}']", parent.unwrap_or("first")),
    );
    let config = format!(
        r#"
[machine]
memory = "1GiB"
cpu = "1"

{group}
[target.first]
{selection}
runner = "command"
parallel = false
command = ["/bin/sh", "-ec", 'mv "$CARGO_TARGET_DIR" "$CARGO_TARGET_DIR.saved"; ln -s "$CARGO_TARGET_DIR" "$CARGO_TARGET_DIR"']
env = {{ CARGO_TARGET_DIR = {output:?} }}

[target.second]
{selection}
runner = "command"
parallel = false
command = ["/bin/true"]

[target.app-lint]{native}
"#
    );
    crate::common::write_project(sample.dir.path().join("fastgate.toml"), config).unwrap();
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
    let command = "echo ran >> .git/tests; cp app/report.xml \\\"$FASTGATE_JUNIT\\\"";
    let config = with_test_command(command).replacen(
        "cache-inputs = \"declared\"\nboundary",
        "cache-inputs = \"declared\"\njunit = true\nparallel = false\npath-independent = true\nboundary",
        1,
    );
    crate::common::write_project(root.join("fastgate.toml"), config).unwrap();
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
    assert_reused(tests, &["app-tests"]);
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
    assert_reused(&tests(&report), &["app-tests"]);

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
