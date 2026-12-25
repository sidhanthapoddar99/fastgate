//! A file that parts of the gate spell out in their `reads`, and that Git does not track. An edit to
//! it while the gate runs leaves the parts on two states, as an edit to a tracked file does.

use super::command_selection::{WAITS, paused};
use super::command_units::unit_at;
use super::{fixture, gate, guard_off, statuses, with_test_command};
use crate::common::{Sample, commit};
use serde_json::Value;
use std::fs;
use std::path::Path;

const SETTINGS: &str = "notes/settings.json";

/// The gate fixture whose lint command `first` wants `ok` in `file`, whose test runs `tests` with
/// the lines `more` in its config, and whose check command `last` runs `check`. Each of them names
/// `file`, which Git does not track, and which it ignores for `ignored`.
fn sample(file: &str, tests: (&str, &str), check: &str, ignored: bool) -> Sample {
    sample_in(fixture(), file, tests, check, ignored)
}

/// The same in a fixture that can have links already.
fn sample_in(
    sample: Sample,
    file: &str,
    (tests, more): (&str, &str),
    check: &str,
    ignored: bool,
) -> Sample {
    let root = sample.dir.path();
    let head = "[target.app-tests]\n";
    let reads = match more.contains("reads") || more.contains("rewrites") {
        true => String::new(),
        false => format!("reads = [\"{file}\"]\n"),
    };
    let tests = with_test_command(tests).replace(head, &format!("{head}{reads}{more}"));
    let first = unit_at("first", "lint", file).replace("cat ", "head -n1 ");
    let last = format!(
        "\n[boundary.lane-last]\npaths = [\"layout/**\"]\n[target.last]\nboundary = 'lane-last'\n\
         runner = \"command\"\nrung = \"check\"\ncommand = [\"/bin/sh\", \"-c\", \"{check}\"]\n\
         cache-inputs = \"declared\"\nreads = [\"{file}\"]\n\
         [step.make]\ncommand = [\"sh\", \"-c\", \"echo ok > {file}; date +%s%N >> {file}\"]\n\
         inputs = [\"layout/rules.txt\"]\noutputs = [\"{file}\"]\n"
    );
    for folder in ["layout", "notes"] {
        fs::create_dir_all(root.join(folder)).unwrap();
    }
    fs::write(root.join("layout/rules.txt"), "ok\n").unwrap();
    crate::common::write(root, "fastgate.toml", &(tests + &first + &last));
    if ignored {
        crate::common::write(root, ".gitignore", "/notes/\n");
    }
    commit(root, "parts that name one file");
    fs::write(root.join(file), "ok\n").unwrap();
    sample
}

fn holds(word: &str) -> String {
    format!(r#"test \"$(cat {SETTINGS})\" = {word}"#)
}

fn edit(root: &Path) {
    fs::write(root.join(SETTINGS), "other\n").unwrap();
}

#[track_caller]
fn refused(doc: &Value, file: &str, stage: &str) {
    assert_eq!(doc["exit_code"], 3, "{doc:#}");
    let said = &doc["diagnostics"][0];
    assert_eq!(said["code"], "FG9013", "{doc:#}");
    let cause = said["cause"].as_str().unwrap();
    let ends = format!("reads, changed while the {stage} ran");
    let told = cause.starts_with(&format!("`{file}`, which `")) && cause.contains(&ends);
    assert!(told, "{said:#}");
}

/// The lint passes on one text and the test on the other, so no state passes both.
#[test]
fn an_edit_to_an_untracked_file_during_the_tests_is_never_green() {
    edited_during_the_tests(false);
}

#[test]
fn an_edit_to_an_ignored_file_during_the_tests_is_never_green() {
    edited_during_the_tests(true);
}

fn edited_during_the_tests(ignored: bool) {
    if guard_off() {
        return;
    }
    let tests = format!("{WAITS} {}", holds("other"));
    let sample = sample(SETTINGS, (&tests, ""), "true", ignored);
    let doc = paused(&sample, &["--all"], edit);
    assert_eq!(statuses(&doc)[..3], ["passed"; 3], "{doc:#}");
    refused(&doc, SETTINGS, "tests");
}

/// The same between a test that ran, or that a pass answered, and the last command.
#[test]
fn an_edit_to_an_untracked_file_during_the_last_rung_is_never_green() {
    edited_during_the_last_rung(false);
}

#[test]
fn an_edit_to_an_ignored_file_during_the_last_rung_is_never_green() {
    edited_during_the_last_rung(true);
}

fn edited_during_the_last_rung(ignored: bool) {
    if guard_off() {
        return;
    }
    for reused in [false, true] {
        let check = format!("{WAITS} {}", holds("other"));
        let sample = sample(SETTINGS, (&holds("ok"), ""), &check, ignored);
        if reused {
            let (doc, _) = sample.json(&["run", "app-tests"]);
            assert_eq!(doc["ok"], true, "{doc:#}");
        }
        let doc = paused(&sample, &["--all"], edit);
        let tests = &doc["rungs"][2]["details"]["targets"][0];
        assert_eq!(tests["reused"].is_object(), reused, "{doc:#}");
        assert_eq!(statuses(&doc), ["passed"; 4], "{doc:#}");
        refused(&doc, SETTINGS, "checks after the tests");
    }
}

/// The gate's own programs may write such a file where the config says so, and may write the bytes
/// again that it had. Where only a glob reaches the file it is a report.
#[test]
fn a_file_that_the_gate_makes_is_no_edit() {
    if guard_off() {
        return;
    }
    let other = format!("echo ok > {SETTINGS}; date +%s%N >> {SETTINGS}");
    let same = format!("echo ok > {SETTINGS}");
    let glob = "reads = ['notes/*.json']\n";
    for ignored in [false, true] {
        for (tests, more) in [
            (&other[..], &format!("rewrites = ['{SETTINGS}']\n")[..]),
            ("true", "needs = ['make']\n"),
            (&same, ""),
        ] {
            let sample = sample(SETTINGS, (tests, more), "true", ignored);
            let doc = gate(&sample, &["--all"], 0);
            assert_eq!(statuses(&doc), ["passed"; 4], "{more}: {doc:#}");
        }
        let sample = sample(SETTINGS, (&other, glob), "true", ignored);
        let root = sample.dir.path();
        let config = crate::common::project_text(root.join("fastgate.toml")).unwrap();
        let spelled = format!("reads = [\"{SETTINGS}\"]\n");
        assert_eq!(config.matches(&spelled).count(), 2, "{config}");
        crate::common::write(root, "fastgate.toml", &config.replace(&spelled, glob));
        let doc = gate(&sample, &["--all"], 0);
        assert_eq!(statuses(&doc), ["passed"; 4], "{doc:#}");
    }
}

/// Nobody but the test says that it writes the file.
#[test]
fn a_test_that_writes_an_input_of_another_part_is_told_how_to_say_so() {
    if guard_off() {
        return;
    }
    let other = format!("echo ok > {SETTINGS}; echo more >> {SETTINGS}");
    let sample = sample(SETTINGS, (&other, ""), "true", true);
    let doc = gate(&sample, &["--all"], 3);
    refused(&doc, SETTINGS, "tests");
}

/// fastgate opens no credential file, so it knows an edit there only by the length.
#[test]
fn a_credential_file_counts_by_its_length() {
    if guard_off() {
        return;
    }
    let file = "notes/.env";
    for (text, exit) in [("ok", 0), ("ok more", 3)] {
        let tests = format!("echo {text} > {file}");
        let sample = sample(file, (&tests, ""), "true", true);
        let doc = gate(&sample, &["--all"], exit);
        if exit == 3 {
            refused(&doc, file, "tests");
        }
    }
}

/// The file is a link, and the edit goes to the file behind it. A pass answers the lint, for the text
/// from before the edit, and the test wants the other text.
#[test]
fn an_edit_behind_a_link_during_the_tests_is_never_green() {
    if guard_off() {
        return;
    }
    let outside = tempfile::tempdir().unwrap();
    let outside = outside.path().canonicalize().unwrap().join("settings.json");
    let tests = format!("{WAITS} {}", holds("other"));
    for (to, ignored) in [
        ("../shared/settings.json", false),
        ("../out/settings.json", true),
        (outside.to_str().unwrap(), false),
    ] {
        for back in [false, true] {
            let sample = fixture();
            let root = sample.dir.path();
            for folder in ["notes", "shared", "out"] {
                fs::create_dir(root.join(folder)).unwrap();
            }
            crate::common::write(root, ".gitignore", "/out/\n");
            fs::write(root.join("notes").join(to), "ok\n").unwrap();
            std::os::unix::fs::symlink(to, root.join(SETTINGS)).unwrap();
            let after = "; if [ -e .git/after ]; then sh .git/after; fi";
            let tests = format!("{tests} || exit 1{after}");
            let sample = sample_in(sample, SETTINGS, (&tests, ""), "true", ignored);
            let root = sample.dir.path();
            // No step may write outside the checkout, and no target here needs the one of the sample.
            let config = fs::read_to_string(root.join("fastgate.toml")).unwrap();
            let (config, _) = config.split_once("[step.make]").unwrap();
            fs::write(root.join("fastgate.toml"), config).unwrap();
            commit(root, "no step");
            let what = format!("{to}, put back: {back}");
            // Nobody lets the test go on here, so it fails and leaves the pass of the lint alone.
            gate(&sample, &["--all"], 1);
            if back {
                fs::write(root.join(".git/after"), format!("echo ok > {SETTINGS}")).unwrap();
            }
            let doc = paused(&sample, &["--all"], edit);
            let lint = &doc["rungs"][0]["details"]["commands"]["targets"][0];
            // A file outside the checkout that the config names itself leaves no pass.
            let answered = to.starts_with("..");
            assert_eq!(lint["reused"].is_object(), answered, "{what}: {doc:#}");
            if !back {
                let named = [SETTINGS, "out/settings.json"][usize::from(ignored)];
                refused(&doc, named, "tests");
            }
            // The test is red on the text that the lint saw, and must start for it, also after the text
            // came back before the end of the gate.
            fs::write(root.join(SETTINGS), "ok\n").unwrap();
            let _ = fs::remove_file(root.join(".git/after"));
            crate::common::write(root, ".git/release", "");
            let (doc, _) = sample.json(&["run", "app-tests"]);
            assert_eq!(doc["ok"], false, "{what}: {doc:#}");
        }
    }
}

/// Task B (new form): a recipe that writes a file read by lint, test, and check-rung commands
/// must not trigger FG9013 in `gate --all`, whether the file is plain or ignored by Git.
#[test]
fn a_file_that_a_recipe_makes_is_no_edit() {
    if guard_off() {
        return;
    }
    for ignored in [false, true] {
        let sample = Sample::new();
        let root = sample.dir.path();
        let _ = fs::remove_dir_all(root.join(".fastgate"));
        let _ = fs::remove_file(root.join("fastgate.toml"));
        sample.write(".fastgate/fastgate.yaml", "checks: { fail-fast: false }\n");
        sample.write(
            ".fastgate/recipes/make.yaml",
            "run: [sh, -c, 'mkdir -p notes && echo ok > notes/settings.txt']\n\
             writes: [notes/settings.txt]\nreuse: false\n",
        );
        sample.write(
            ".fastgate/boundaries/a.yaml",
            "paths: ['**']\ncustom:\n  \
             look: { type: lint, run: [cat, notes/settings.txt], reads: [notes/settings.txt], recipes: [make] }\n  \
             unit: { type: test, run: [cat, notes/settings.txt], reads: [notes/settings.txt], recipes: [make] }\n  \
             last: { type: check, run: [cat, notes/settings.txt], reads: [notes/settings.txt], recipes: [make] }\n",
        );
        if ignored {
            sample.write(".gitignore", "notes/settings.txt\n");
        }
        sample.write("code", "ok\n");
        commit(root, "new-form recipe gate");
        for round in [1, 2] {
            let doc = gate(&sample, &["--all"], 0);
            assert_eq!(
                doc["exit_code"], 0,
                "ignored={ignored} round={round}: {doc:#}"
            );
        }
    }
}
