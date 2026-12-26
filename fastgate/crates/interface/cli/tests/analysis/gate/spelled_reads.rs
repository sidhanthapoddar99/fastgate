//! A file that parts of the gate spell out in their `reads`, and that Git does not track. An edit to
//! it while the gate runs leaves the parts on two states, as an edit to a tracked file does.

use super::command_selection::{WAITS, paused};
use super::command_units::boundary;
use super::{APP, app_with, fixture, gate, guard_off, statuses, word};
use crate::common::{Sample, commit};
use serde_json::Value;
use std::fs;
use std::path::Path;

const SETTINGS: &str = "notes/settings.json";

/// The option of a check that waits for the recipe, which makes the file.
const NEEDS: &str = "    recipes: [make]\n";

/// The gate fixture whose lint command `first.ok` wants `ok` in `file`, whose test runs `tests` with
/// the options `more`, and whose check command `last.ok` runs `check`. Each of them names `file`,
/// which Git does not track, and which it ignores for `ignored`.
fn sample(file: &str, tests: (&str, &str), check: &str, ignored: bool) -> Sample {
    sample_in(fixture(), (file, file), tests, check, ignored)
}

/// The same in a fixture that can have links already, and where each part names the file by the glob
/// `reads`.
fn sample_in(
    sample: Sample,
    (file, reads): (&str, &str),
    (tests, more): (&str, &str),
    check: &str,
    ignored: bool,
) -> Sample {
    // Whoever reads what a recipe makes waits for it.
    let waits = more == NEEDS;
    let options = |more: &str| format!("    reads: ['{reads}']\n{more}");
    // A file that the test writes is no input of it.
    let own = match more.contains("writes") {
        true => format!("    reads: []\n{more}"),
        false => options(more),
    };
    let tests = app_with(tests).replace("    reads: []\n", &own);
    sample.write(APP, &tests);
    let part = |name: &str, (kind, paths): (&str, &str), command: &str| {
        let command = word(command);
        let options = options(if waits { NEEDS } else { "" });
        let text = format!(
            "paths: ['{paths}']\ncustom:\n  ok:\n    type: {kind}\n    \
             run: [/bin/sh, -c, {command}]\n{options}"
        );
        sample.write(&boundary(name), &text);
    };
    let first = format!(r#"test "$(head -n1 {file})" = ok"#);
    part("first", ("lint", file), &first);
    part("last", ("check", "layout/**"), check);
    if waits {
        let makes = word(&format!("echo ok > {file}; date +%s%N >> {file}"));
        let recipe =
            format!("run: [sh, -c, {makes}]\nreads: [layout/rules.txt]\nwrites: [{file}]\n");
        sample.write(".fastgate/recipes/make.yaml", &recipe);
    }
    let root = sample.dir.path();
    fs::create_dir_all(root.join("notes")).unwrap();
    sample.write("layout/rules.txt", "ok\n");
    if ignored {
        sample.write(".gitignore", "/notes/\n");
    }
    commit(root, "parts that name one file");
    fs::write(root.join(file), "ok\n").unwrap();
    sample
}

fn holds(word: &str) -> String {
    format!(r#"test "$(cat {SETTINGS})" = {word}"#)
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
            let (doc, _) = sample.json(&["run", "app.tests"]);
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
    let glob = "notes/*.json";
    for ignored in [false, true] {
        for (tests, more) in [
            (&other[..], &format!("    writes: [{SETTINGS}]\n")[..]),
            (&same, ""),
        ] {
            let sample = sample(SETTINGS, (tests, more), "true", ignored);
            let doc = gate(&sample, &["--all"], 0);
            assert_eq!(statuses(&doc), ["passed"; 4], "{more}: {doc:#}");
        }
        let sample = sample_in(fixture(), (SETTINGS, glob), (&other, ""), "true", ignored);
        let doc = gate(&sample, &["--all"], 0);
        assert_eq!(statuses(&doc), ["passed"; 4], "{doc:#}");
    }
}

/// Each part that names the file waits for the recipe that makes it, also the last command, which the
/// gate selects after the tests. The type check, which waits for none, opens no such file.
#[test]
fn a_file_that_a_recipe_makes_is_no_edit() {
    if guard_off() {
        return;
    }
    for ignored in [false, true] {
        let sample = sample("notes/settings.txt", ("true", NEEDS), "true", ignored);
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
            let names = (SETTINGS, SETTINGS);
            let sample = sample_in(sample, names, (&tests, ""), "true", ignored);
            let root = sample.dir.path();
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
            let (doc, _) = sample.json(&["run", "app.tests"]);
            assert_eq!(doc["ok"], false, "{what}: {doc:#}");
        }
    }
}

#[test]
fn a_gate_must_recheck_an_untracked_input_named_by_a_glob() {
    if guard_off() {
        return;
    }
    for ignored in [false, true] {
        let check = format!("{WAITS} {}", holds("other"));
        let sample = sample_in(
            fixture(),
            (SETTINGS, "notes/*.json"),
            (&holds("ok"), ""),
            &check,
            ignored,
        );
        let (warm, _) = sample.json(&["run", "app.tests"]);
        assert_eq!(warm["ok"], true, "{warm:#}");
        let doc = paused(&sample, &["--all"], edit);
        assert!(
            doc["rungs"][2]["details"]["targets"][0]["reused"].is_object(),
            "ignored={ignored}: {doc:#}"
        );
        refused(&doc, SETTINGS, "checks after the tests");
    }
}

/// A reader that ran in this gate may rewrite an untracked, non-code file below its own `reads`
/// glob as its own report, matching 0.9.1.
#[test]
fn a_reader_that_ran_may_rewrite_an_untracked_file_under_its_own_glob() {
    if guard_off() {
        return;
    }
    let rewrite = format!("echo other > {SETTINGS}");
    let sample = sample_in(
        fixture(),
        (SETTINGS, "notes/*.json"),
        (&rewrite, ""),
        "true",
        false,
    );
    let doc = gate(&sample, &["--all"], 0);
    assert_eq!(statuses(&doc), ["passed"; 4], "{doc:#}");
}

/// When a reader is reused and another check of the gate rewrites an untracked file under its
/// `reads` glob without naming it in `writes`, the gate refuses and tells how `writes` helps.
#[test]
fn a_reused_reader_refuses_when_another_check_rewrites_a_file_under_its_glob() {
    if guard_off() {
        return;
    }
    let rewrite = format!("echo other > {SETTINGS}");
    let sample = sample_in(
        fixture(),
        (SETTINGS, "notes/*.json"),
        (&holds("ok"), ""),
        &rewrite,
        false,
    );
    let (warm, _) = sample.json(&["run", "app.tests"]);
    assert_eq!(warm["ok"], true, "{warm:#}");
    let doc = gate(&sample, &["--all"], 3);
    assert!(
        doc["rungs"][2]["details"]["targets"][0]["reused"].is_object(),
        "{doc:#}"
    );
    refused(&doc, SETTINGS, "checks after the tests");
    let notes = doc["diagnostics"][0]["notes"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str())
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default();
    assert!(
        notes.contains("`writes` of the check that makes it"),
        "{doc:#}"
    );
}
