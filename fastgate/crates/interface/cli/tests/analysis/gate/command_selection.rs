//! Which command units the gate selects on each rung: from the plan, with the files Git does not
//! show, from the tree as each rung finds it, and with a rung that has no native unit at all.

use super::command_units::{commands, unit, unit_at};
use super::{CONFIG, fifo, fixture, gate, guard_off, statuses, with_test_command};
use crate::common::{Sample, commit};
use std::fs;
use std::io::Write;

/// The gate fixture's test target with a command unit as the only unit of the lint and the
/// typecheck rung.
fn command_only() -> Sample {
    let sample = fixture();
    let root = sample.dir.path();
    let tests = &CONFIG[..CONFIG.find("[target.app-lint]").unwrap()];
    let config = format!(
        "{tests}{}{}",
        unit("app-style", "lint", "style.txt"),
        unit("app-shapes", "typecheck", "shapes.txt"),
    );
    for file in ["style.txt", "shapes.txt"] {
        fs::write(root.join("app").join(file), "ok\n").unwrap();
    }
    crate::common::write(root, "fastgate.toml", &config);
    commit(root, "command units alone on lint and typecheck");
    sample
}

#[test]
fn a_rung_with_only_command_units_runs_them_in_every_mode() {
    if guard_off() {
        return;
    }
    let sample = command_only();
    let root = sample.dir.path();
    let doc = gate(&sample, &["--all"], 0);
    assert_eq!(statuses(&doc)[..2], ["passed", "passed"], "{doc:#}");
    assert_eq!(commands(&doc, 0), ["app-style"], "{doc:#}");
    assert_eq!(commands(&doc, 1), ["app-shapes"], "{doc:#}");

    fs::write(root.join("app/style.txt"), "bad\n").unwrap();
    let doc = gate(&sample, &["--changed"], 1);
    assert_eq!(statuses(&doc)[0], "failed", "{doc:#}");
    assert_eq!(commands(&doc, 0), ["app-style"], "{doc:#}");
    fs::write(root.join("app/style.txt"), "ok\n").unwrap();

    fs::write(root.join("app/shapes.txt"), "bad\n").unwrap();
    commit(root, "a shape the typecheck command refuses");
    let doc = gate(&sample, &["--delta", "HEAD~1"], 1);
    assert_eq!(statuses(&doc)[..2], ["no-work", "failed"], "{doc:#}");
    assert_eq!(commands(&doc, 1), ["app-shapes"], "{doc:#}");
}

#[test]
fn a_source_with_no_native_checker_still_fails_coverage() {
    if guard_off() {
        return;
    }
    let sample = command_only();
    fs::write(sample.dir.path().join("app/lint.py"), "value = 2\n").unwrap();
    let doc = gate(&sample, &["--changed"], 3);
    assert_eq!(statuses(&doc)[0], "could-not-run", "{doc:#}");
}

/// The gate fixture with a lint command that reads `app/gen/schema.txt`, which Git ignores and
/// the unit names in its own `include-ignored`.
fn with_ignored_input() -> Sample {
    let sample = fixture();
    let root = sample.dir.path();
    let schema = unit_at("app-schema", "lint", "app/gen/schema.txt")
        + "include-ignored = [\"app/gen/**\"]\n";
    crate::common::write(root, "fastgate.toml", &format!("{CONFIG}{schema}"));
    crate::common::write(root, ".gitignore", "app/gen/\n");
    commit(root, "a lint command over an ignored schema");
    sample
}

#[test]
fn a_changed_ignored_input_selects_its_command() {
    if guard_off() {
        return;
    }
    let sample = with_ignored_input();
    let root = sample.dir.path();
    fs::create_dir_all(root.join("app/gen")).unwrap();
    fs::write(root.join("app/gen/schema.txt"), "ok\n").unwrap();
    let doc = gate(&sample, &["--all"], 0);
    assert!(
        commands(&doc, 0).contains(&"app-schema".to_owned()),
        "{doc:#}"
    );

    fs::write(root.join("app/gen/schema.txt"), "bad\n").unwrap();
    let status = std::process::Command::new("git")
        .args(["status", "--porcelain"])
        .current_dir(root)
        .output()
        .unwrap();
    assert!(status.stdout.is_empty(), "Git shows no change");
    let doc = gate(&sample, &["--changed"], 1);
    assert_eq!(statuses(&doc)[0], "failed", "{doc:#}");
    assert_eq!(commands(&doc, 0), ["app-schema"], "{doc:#}");
}

#[test]
fn a_new_ignored_input_selects_its_command() {
    if guard_off() {
        return;
    }
    let sample = with_ignored_input();
    let root = sample.dir.path();
    fs::create_dir_all(root.join("app/gen")).unwrap();
    fs::write(root.join("app/gen/schema.txt"), "bad\n").unwrap();
    let doc = gate(&sample, &["--changed"], 1);
    assert_eq!(statuses(&doc)[0], "failed", "{doc:#}");
    assert_eq!(commands(&doc, 0), ["app-schema"], "{doc:#}");
}

#[test]
fn the_check_rung_selects_from_the_tree_it_finds() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let root = sample.dir.path();
    let release = root.join(".git/release");
    fifo(&release);
    let tests =
        with_test_command("cat .git/release > /dev/null; test \\\"$(cat verdict.txt)\\\" = pass");
    let config = tests + &unit_at("layout", "check", "layout/rules.txt");
    fs::create_dir(root.join("layout")).unwrap();
    fs::write(root.join("layout/rules.txt"), "ok\n").unwrap();
    crate::common::write(root, "fastgate.toml", &config);
    commit(root, "a check command in a boundary of its own");
    // Only the test target's boundary changed when the gate starts.
    fs::write(root.join("app/note.txt"), "a note\n").unwrap();
    let doc = std::thread::scope(|threads| {
        let gate = threads.spawn(|| gate(&sample, &["--changed"], 1));
        // Opening the pipe waits until the test rung reads it.
        let mut barrier = fs::OpenOptions::new().write(true).open(&release).unwrap();
        fs::write(root.join("layout/rules.txt"), "bad\n").unwrap();
        barrier.write_all(b"go\n").unwrap();
        drop(barrier);
        gate.join().unwrap()
    });
    assert_eq!(statuses(&doc)[3], "failed", "{doc:#}");
    assert_eq!(commands(&doc, 3), ["layout"], "{doc:#}");
}

/// Two check commands that one file selects, the narrow one covered by the broad one.
fn with_covered_check() -> Sample {
    let sample = fixture();
    let root = sample.dir.path();
    let broad = unit_at("broad", "check", "layout/rules.txt");
    let narrow = "\n[target.narrow]\nboundary = 'lane-broad'\nrunner = \"command\"\nrung = \"check\"\ncommand = [\"/bin/sh\", \"-c\", \"exit 1\"]\ncache-inputs = \"declared\"\nreads = [\"layout/rules.txt\"]\ncovered-by = [\"broad\"]\n";
    fs::create_dir(root.join("layout")).unwrap();
    fs::write(root.join("layout/rules.txt"), "ok\n").unwrap();
    crate::common::write(root, "fastgate.toml", &format!("{CONFIG}{broad}{narrow}"));
    commit(root, "a check command another covers");
    sample
}

#[test]
fn a_command_gives_way_to_the_command_that_covers_it_in_every_mode() {
    if guard_off() {
        return;
    }
    let sample = with_covered_check();
    let doc = gate(&sample, &["--all"], 0);
    assert_eq!(commands(&doc, 3), ["broad"], "{doc:#}");
    fs::write(sample.dir.path().join("layout/rules.txt"), "ok \n").unwrap();
    let doc = gate(&sample, &["--changed"], 1);
    assert_eq!(commands(&doc, 3), ["broad"], "{doc:#}");
}

#[test]
fn a_rung_takes_the_time_of_its_commands() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let root = sample.dir.path();
    let slow = "\n[target.slow]\nboundary = 'lane-app-tests'\nrunner = \"command\"\nrung = \"check\"\ncommand = [\"/bin/sh\", \"-c\", \"sleep 1\"]\ncache-inputs = \"declared\"\nreads = [\"verdict.txt\"]\n";
    crate::common::write(root, "fastgate.toml", &format!("{CONFIG}{slow}"));
    commit(root, "a slow check command");
    let doc = gate(&sample, &["--all"], 0);
    assert_eq!(commands(&doc, 3), ["slow"], "{doc:#}");
    let took = doc["rungs"][3]["elapsed_ms"].as_u64().unwrap();
    assert!(took >= 1000, "the check rung took {took} ms: {doc:#}");
}
