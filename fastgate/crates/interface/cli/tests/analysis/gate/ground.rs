//! A gate is green only when each of its parts read the same files, whoever moves one of them and
//! whenever. A file that no part reads may move at any time.

use super::command_selection::{WAITS, paused};
use super::command_units::{commands, unit_at};
use super::worker::{edit_at, git_calls, recording_git};
use super::{fixture, gate, gate_with_env, guard_off, statuses, with_test_command};
use crate::common::{LIGHT_JOBS, Sample, commit};
use serde_json::Value;
use std::fs;

/// What the test target of the fixture runs.
const PASSES: &str = r#"test \"$(cat verdict.txt)\" = pass"#;

/// The gate fixture whose test target runs `tests`, with a command unit on the lint rung that reads
/// `notes/style.txt`, a check command `layout` that judges `layout/rules.txt` after `before`, and
/// `notes/log.txt`, which nothing reads.
fn sample(tests: &str, before: &str) -> Sample {
    let sample = fixture();
    let root = sample.dir.path();
    let layout = unit_at("layout", "check", "layout/rules.txt");
    let layout = layout.replace("\"test ", &format!("\"{before} test "));
    let style = unit_at("style", "lint", "notes/style.txt");
    for folder in ["layout", "notes"] {
        fs::create_dir(root.join(folder)).unwrap();
    }
    fs::write(root.join("layout/rules.txt"), "ok\n").unwrap();
    fs::write(root.join("notes/style.txt"), "ok\n").unwrap();
    fs::write(root.join("notes/log.txt"), "a line\n").unwrap();
    let config = with_test_command(tests) + &style + &layout;
    crate::common::write(root, "fastgate.toml", &config);
    commit(root, "a part of the gate on each rung");
    sample
}

/// Why the gate of `doc` says nothing.
fn cause(doc: &Value) -> &str {
    assert_eq!(doc["exit_code"], 3, "{doc:#}");
    let said = &doc["diagnostics"][0];
    assert_eq!(said["code"], "FG9013", "{doc:#}");
    said["cause"].as_str().unwrap()
}

/// Stored passes answer every rung of this gate but the last, whose command always runs. The edit
/// breaks the lint rung. It lands before one Git call after another: before a rung, during one that
/// passes answer or that starts no program, between two rungs and during the last one.
#[test]
fn an_edit_at_any_moment_of_a_gate_is_never_green() {
    if guard_off() {
        return;
    }
    let sample = sample(PASSES, "");
    let root = sample.dir.path();
    let calls = tempfile::tempdir().unwrap();
    let path = recording_git(calls.path());
    let env = [("PATH", path.as_str())];
    gate_with_env(&sample, &["--all"], 0, &env);
    let (style, log) = (root.join("notes/style.txt"), root.join("notes/log.txt"));
    let mut round = 1;
    let mut run = |nth: usize, edit: &str| {
        // Another text of the same rules, so the last command has no stored pass.
        round += 1;
        fs::write(
            root.join("layout/rules.txt"),
            "ok".to_owned() + &"\n".repeat(round),
        )
        .unwrap();
        edit_at(calls.path(), nth, edit);
        let (doc, _) = sample.json_env(&["gate", "--all"], &[LIGHT_JOBS, env[0]]);
        (doc, git_calls(calls.path()))
    };
    let (doc, asked) = run(usize::MAX, "");
    assert_eq!(statuses(&doc), ["passed"; 4], "{doc:#}");
    let tests = &doc["rungs"][2]["details"]["targets"][0];
    assert!(tests["reused"].is_object(), "{tests:#}");
    assert_eq!(commands(&doc, 3), ["layout"], "{doc:#}");
    // The gate lists the files here to look at each of them, and an edit after it is a later one.
    let lists = |call: &String| call.contains(" --stage --cached --others ");
    let last = asked.iter().rposition(lists).expect("Git lists the files") + 1;
    let breaks = format!("echo bad > '{}'", style.display());
    let writes = format!("echo 'a line' >> '{}'", log.display());
    // Moments apart, back from the last one, because each is a whole gate.
    let mut told = 0;
    for nth in (1..=last).rev().step_by(4) {
        let (doc, _) = run(nth, &breaks);
        let call = &asked[nth - 1];
        assert_eq!(fs::read_to_string(&style).unwrap(), "bad\n", "call {nth}");
        assert_ne!(doc["exit_code"], 0, "call {nth}, {call}: {doc:#}");
        told += usize::from(doc["exit_code"] == 3);
        fs::write(&style, "ok\n").unwrap();
        let (doc, _) = run(nth, &writes);
        // What the gate chose holds the whole diff, until its worker has chosen the same.
        let waited = doc
            .to_string()
            .contains("changed while waiting for its lease");
        assert!(
            doc["exit_code"] == 0 || waited,
            "call {nth}, {call}: {doc:#}"
        );
    }
    assert!(told > 1, "{told} of the edits came while the gate ran");
}

/// Another process edits a file while the tests run. A part of the gate that ended before read it,
/// or one that runs.
#[test]
fn an_edit_during_the_tests_matters_when_a_part_reads_the_file() {
    if guard_off() {
        return;
    }
    let sample = sample(&format!("{WAITS} {PASSES}"), "");
    let root = sample.dir.path();
    // Code that Git does not track yet is code all the same.
    fs::write(root.join("app/new.go"), "package app\n").unwrap();
    for (file, text, reader) in [
        ("notes/style.txt", "ok \n", "style"),
        ("app/a.ts", "export const value = 2;\n", "app-types"),
        ("app/new.go", "package app //\n", "app-tests"),
    ] {
        let was = fs::read_to_string(root.join(file)).unwrap();
        // The test runs each time.
        fs::write(root.join("app/note.txt"), format!("before {file}\n")).unwrap();
        let doc = paused(&sample, &["--all"], |root| {
            fs::write(root.join(file), text).unwrap();
        });
        let want = format!("`{file}`, which `{reader}` reads, changed while the tests ran");
        assert!(cause(&doc).starts_with(&want), "{want}: {doc:#}");
        assert_eq!(
            statuses(&doc),
            ["passed", "passed", "passed", "not-run"],
            "{doc:#}"
        );
        fs::write(root.join(file), was).unwrap();
    }
    // Nobody reads the log, and a test may leave a file that Git does not track.
    fs::write(root.join("app/note.txt"), "at last\n").unwrap();
    let doc = paused(&sample, &["--all"], |root| {
        fs::write(root.join("notes/log.txt"), "another line\n").unwrap();
        fs::write(root.join("app/report.json"), "{}\n").unwrap();
        fs::write(root.join("notes/style.txt"), "ok\n").unwrap();
    });
    assert_eq!(doc["exit_code"], 0, "{doc:#}");
}

#[test]
fn an_edit_during_the_last_rung_matters_when_a_part_read_the_file() {
    if guard_off() {
        return;
    }
    let sample = sample(PASSES, WAITS);
    let doc = paused(&sample, &["--all"], |root| {
        fs::write(root.join("verdict.txt"), "fail\n").unwrap();
    });
    let want =
        "`verdict.txt`, which `app-tests` reads, changed while the checks after the tests ran";
    assert!(cause(&doc).starts_with(want), "{doc:#}");
    assert_eq!(statuses(&doc), ["passed"; 4], "{doc:#}");
    assert_eq!(doc["ok"], false, "{doc:#}");
    fs::write(sample.dir.path().join("verdict.txt"), "pass\n").unwrap();
    fs::write(sample.dir.path().join("layout/rules.txt"), "ok\n\n").unwrap();
    let doc = paused(&sample, &["--all"], |root| {
        fs::write(root.join("notes/log.txt"), "another line\n").unwrap();
    });
    assert_eq!(doc["exit_code"], 0, "{doc:#}");
}

/// Stored passes answer this whole gate. A file that is written again with the bytes that it had may
/// have held others while the gate read its passes, so the gate's worker reads them again.
#[test]
fn a_file_written_again_during_the_look_is_read_again() {
    if guard_off() {
        return;
    }
    let sample = sample(PASSES, "");
    let calls = tempfile::tempdir().unwrap();
    let path = recording_git(calls.path());
    let env = [("PATH", path.as_str())];
    gate_with_env(&sample, &["--all"], 0, &env);
    fs::write(calls.path().join("git.calls"), "").unwrap();
    let doc = gate_with_env(&sample, &["--all"], 0, &env);
    assert!(doc["lease"].is_null(), "{doc:#}");
    let last = git_calls(calls.path()).len();
    let root = sample.dir.path().display();
    for (file, waits) in [("log", false), ("style", true)] {
        let file = format!("'{root}/notes/{file}.txt'");
        let again = format!("cp {file} '{root}/.git/kept'; cat '{root}/.git/kept' > {file}");
        edit_at(calls.path(), last, &again);
        let doc = gate_with_env(&sample, &["--all"], 0, &env);
        assert!(!calls.path().join("at").exists(), "{file} was not written");
        assert_eq!(doc["lease"].is_string(), waits, "{file}: {doc:#}");
    }
}

/// The test writes a file that Git tracks and that it reads. Its config says so, or the gate stands
/// on a file that no part read as it is now.
#[test]
fn a_file_that_the_test_rewrites_is_named_in_its_config() {
    if guard_off() {
        return;
    }
    let sample = sample(&format!("date +%s%N > app/seen.txt; {PASSES}"), "");
    let root = sample.dir.path();
    fs::write(root.join("app/seen.txt"), "0\n").unwrap();
    commit(root, "what the test writes");
    let doc = gate(&sample, &["--all"], 3);
    let want = "`app/seen.txt`, which `app-tests` reads, changed while the tests ran";
    assert!(cause(&doc).starts_with(want), "{doc:#}");
    let config = crate::common::project_text(root.join("fastgate.toml")).unwrap();
    let test = "[target.app-tests]\n";
    assert!(config.contains(test), "{config}");
    let config = config.replace(test, &format!("{test}rewrites = [\"app/seen.txt\"]\n"));
    crate::common::write(root, "fastgate.toml", &config);
    commit(root, "the config names it");
    gate(&sample, &["--all"], 0);
    gate(&sample, &["--all"], 0);
}

/// The gate does its work all the same, and says what it cannot tell.
#[test]
fn a_checkout_that_takes_too_long_to_look_at_gives_a_warning() {
    if guard_off() {
        return;
    }
    let late = [("FG_TEST_GATE_LOOK_LATE", "1")];
    let doc = gate_with_env(&sample(PASSES, ""), &["--all"], 0, &late);
    let said = doc["diagnostics"].as_array().unwrap();
    let warned = said.iter().find(|said| said["code"] == "FG9013");
    let warned = warned.unwrap_or_else(|| panic!("{doc:#}"));
    assert_eq!(warned["severity"], "warning", "{warned:#}");
    let cause = warned["cause"].as_str().unwrap();
    assert!(cause.contains("cannot tell whether one changed"), "{cause}");
}
