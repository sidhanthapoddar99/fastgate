//! A scan window that could not start, or could not be read, gives the command no pass, whether or
//! not a unit took an earlier unit's version answer. A refusal can suggest project ignore rules.

use super::{RUFF, fixture, fs};
use crate::common::{Sample, code, git};
use serde_json::Value;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Output, Stdio};

/// The fixture with edits its unit passes, and a file in the project the scan window cannot read.
fn an_unreadable_file() -> Sample {
    let sample = fixture();
    let root = sample.dir.path();
    let unreadable = root.join("unreadable.txt");
    fs::write(&unreadable, "a fixture input\n").unwrap();
    fs::set_permissions(&unreadable, fs::Permissions::from_mode(0o000)).unwrap();
    fs::write(root.join("app/a.py"), "edited\n").unwrap();
    fs::write(root.join("app/b.py"), "clean\n").unwrap();
    sample
}

/// [`an_unreadable_file`] with a second Ruff unit that starts the same launch from the same
/// folder, so it takes the first unit's version answer.
fn two_units_and_an_unreadable_file() -> Sample {
    let sample = an_unreadable_file();
    let root = sample.dir.path();
    let config = root.join("fastgate.toml");
    let units = crate::common::project_text(&config).unwrap();
    let first = units.find("[target.python]").expect("the fixture's unit");
    let second = units[first..].replace("[target.python]", "[target.python-again]");
    crate::common::write_project(&config, format!("{units}{second}")).unwrap();
    git(root, &["add", "fastgate.toml", ".fastgate"]);
    git(
        root,
        &["commit", "-qm", "a second unit over the same launch"],
    );
    sample
}

fn version_probes(sample: &Sample) -> usize {
    let calls = fs::read_to_string(sample.dir.path().join(".git/calls.log")).unwrap_or_default();
    calls
        .lines()
        .filter(|call| call.ends_with(" --version"))
        .count()
}

/// The cause FG9013 gives, or an empty text.
fn refusal(doc: &Value) -> &str {
    let said = doc["diagnostics"].as_array().into_iter().flatten();
    let mut said = said.filter(|said| said["code"] == "FG9013");
    let cause = said.next().and_then(|said| said["cause"].as_str());
    cause.unwrap_or_default()
}

/// The refusal, with the path and the two ways out.
fn scan_refused(doc: &Value) -> bool {
    let cause = refusal(doc);
    cause.contains("scan refused: permission denied at ")
        && cause.contains("unreadable.txt")
        && cause.contains("read access")
        && cause.contains("If no test reads it, add `/unreadable.txt` to `.fastignore`.")
        && cause.contains("If a test reads it, add `!/unreadable.txt`")
}

#[test]
fn a_nested_warning_names_only_the_unreadable_path() {
    let sample = an_unreadable_file();
    let root = sample.dir.path();
    fs::create_dir_all(root.join("bench/logs")).unwrap();
    fs::rename(
        root.join("unreadable.txt"),
        root.join("bench/logs/unreadable.txt"),
    )
    .unwrap();
    let (doc, out) = sample.json(&["lint"]);
    assert_eq!(code(&out), 3, "{doc}");
    let cause = refusal(&doc);
    assert!(cause.contains("`/bench/logs/unreadable.txt`"), "{doc}");
    assert!(cause.contains("`!/bench/logs/unreadable.txt`"), "{doc}");
}

#[test]
fn an_explicit_keep_silences_the_suggestion_but_cannot_make_a_file_readable() {
    let sample = an_unreadable_file();
    declare(&sample, "!/unreadable.txt");
    let (doc, out) = sample.json(&["lint"]);
    assert_eq!(code(&out), 3, "{doc}");
    let cause = refusal(&doc);
    assert!(cause.contains("permission denied at "), "{doc}");
    assert!(cause.contains("read access"), "{doc}");
    assert!(!cause.contains(".fastignore"), "{doc}");
}

#[test]
fn a_kept_version_with_an_unreadable_scan_window_fails_the_command() {
    let sample = two_units_and_an_unreadable_file();
    let (doc, out) = sample.json(&["lint"]);
    assert_eq!(version_probes(&sample), 1, "{doc}");
    assert_eq!(code(&out), 3, "{doc}");
    assert!(scan_refused(&doc), "{doc}");
}

#[test]
fn without_a_kept_version_an_unreadable_scan_window_fails_the_command() {
    let sample = an_unreadable_file();
    let (doc, out) = sample.json(&["lint"]);
    assert_eq!(version_probes(&sample), 1, "{doc}");
    assert_eq!(code(&out), 3, "{doc}");
    assert!(doc.to_string().contains("FG9013"), "{doc}");
    assert!(!doc.to_string().contains("FG5005"), "{doc}");
    assert!(scan_refused(&doc), "{doc}");
}

#[test]
fn a_scan_window_that_cannot_start_fails_the_command() {
    let sample = fixture();
    let root = sample.dir.path();
    // The window binds `package.json` in the checkout before the check, and a link to itself has no
    // place to bind.
    std::os::unix::fs::symlink("package.json", root.join("package.json")).unwrap();
    fs::write(root.join("app/a.py"), "edited\n").unwrap();
    fs::write(root.join("app/b.py"), "clean\n").unwrap();
    let (doc, out) = sample.json(&["lint"]);
    assert_eq!(code(&out), 3, "{doc}");
    assert!(doc.to_string().contains("FG9013"), "{doc}");
    assert!(!doc.to_string().contains("FG5005"), "{doc}");
    assert!(doc.to_string().contains("package.json: "), "{doc}");
    assert_eq!(version_probes(&sample), 0, "no unit runs unwatched: {doc}");
}

/// The fixture with edits its unit passes, and `pgdata/base/data` in a folder Git ignores, as a
/// database container's volume would be.
fn a_database_volume() -> Sample {
    let sample = fixture();
    let root = sample.dir.path();
    fs::create_dir_all(root.join("pgdata/base")).unwrap();
    fs::write(root.join("pgdata/base/data"), "rows\n").unwrap();
    let exclude = root.join(".git/info/exclude");
    let ignored = fs::read_to_string(&exclude).unwrap() + "pgdata/\n";
    fs::write(exclude, ignored).unwrap();
    fs::write(root.join("app/a.py"), "edited\n").unwrap();
    fs::write(root.join("app/b.py"), "clean\n").unwrap();
    sample
}

/// Sets `folder`'s mode, and says whether this user is still let through a folder it may not
/// search, as root is, so the test has nothing to show.
fn close(folder: &Path, mode: u32) -> bool {
    fs::set_permissions(folder, fs::Permissions::from_mode(mode)).unwrap();
    let bypassed = if mode & 0o100 == 0 {
        fs::metadata(folder.join("base")).is_ok()
    } else {
        mode & 0o400 == 0 && fs::read_dir(folder).is_ok()
    };
    if bypassed {
        fs::set_permissions(folder, fs::Permissions::from_mode(0o700)).unwrap();
    }
    bypassed
}

/// The fixture's Ruff with `step` run in its check call, from its folder `app`, before it answers.
fn ruff_that(sample: &Sample, step: &str) {
    let tool = RUFF.replace("out='[]'", &format!("{step}\nout='[]'"));
    fs::write(sample.dir.path().join("app/ruff"), tool).unwrap();
    git(sample.dir.path(), &["add", "app/ruff"]);
    git(
        sample.dir.path(),
        &["commit", "-qm", "a tool that acts during the check"],
    );
}

fn declare(sample: &Sample, rules: &str) {
    let root = sample.dir.path();
    fs::write(root.join(".fastignore"), format!("{rules}\n")).unwrap();
    git(root, &["add", ".fastignore"]);
    git(root, &["commit", "-qm", "declare scan rules"]);
}

/// Runs `lint` with `pgdata` at `mode`, while the database writes to its file after the tool has
/// started. `None` when this user is let through a closed folder anyway.
fn while_the_database_writes(sample: &Sample, mode: u32) -> Option<(Value, Output)> {
    let root = sample.dir.path();
    let volume = root.join("pgdata");
    // The database holds its file open, and writes to it while the check runs.
    let mut database = fs::OpenOptions::new()
        .append(true)
        .open(volume.join("base/data"))
        .unwrap();
    let started = root.join(".git/started");
    let written = root.join(".git/written");
    ruff_that(
        sample,
        &format!(
            "touch '{}'\ni=0\nwhile [ ! -e '{}' ] && [ $i -lt 1000 ]; do sleep 0.01; i=$((i + 1)); done",
            started.display(),
            written.display()
        ),
    );
    if close(&volume, mode) {
        return None;
    }
    let child = sample
        .command()
        .args(["lint", "--json"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let during = once_started(&started, || database.write_all(b"more rows\n").unwrap());
    fs::write(&written, "").unwrap();
    let out = child.wait_with_output().unwrap();
    fs::set_permissions(&volume, fs::Permissions::from_mode(0o700)).unwrap();
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(during, "the check started its tool: {doc}");
    assert_eq!(
        fs::read_to_string(volume.join("base/data")).unwrap(),
        "rows\nmore rows\n"
    );
    Some((doc, out))
}

/// Does `act` once the tool has marked `started`, or after a minute; says whether it had.
fn once_started(started: &Path, act: impl FnOnce()) -> bool {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while !started.exists() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    act();
    started.exists()
}

#[test]
fn a_declared_folder_is_left_out_even_while_a_file_in_it_changes() {
    for mode in [0o700, 0o000] {
        let sample = a_database_volume();
        declare(&sample, "pgdata");
        let Some((doc, out)) = while_the_database_writes(&sample, mode) else {
            return;
        };
        assert_eq!(code(&out), 0, "{mode:o}: {doc}");
    }
}

#[test]
fn a_declared_folder_is_left_out_even_if_git_tracks_a_file_in_it() {
    let sample = a_database_volume();
    let root = sample.dir.path();
    fs::write(root.join("pgdata/README"), "the volume\n").unwrap();
    git(root, &["add", "-f", "pgdata/README"]);
    git(root, &["commit", "-qm", "a tracked file in the volume"]);
    declare(&sample, "pgdata");
    let Some((doc, out)) = while_the_database_writes(&sample, 0o700) else {
        return;
    };
    assert_eq!(code(&out), 0, "{doc}");
}

#[test]
fn a_restored_folder_is_still_scanned() {
    let sample = a_database_volume();
    declare(&sample, "pgdata\n!/pgdata");
    let Some((doc, out)) = while_the_database_writes(&sample, 0o700) else {
        return;
    };
    assert_eq!(code(&out), 3, "{doc}");
    let cause = refusal(&doc);
    assert!(cause.contains("pgdata/base/data"), "{doc}");
    assert!(cause.contains("changed during the check"), "{doc}");
}

#[test]
fn an_undeclared_folder_the_user_cannot_search_fails_and_names_the_line_that_leaves_it_out() {
    let sample = a_database_volume();
    let volume = sample.dir.path().join("pgdata");
    if close(&volume, 0o000) {
        return;
    }
    let (doc, out) = sample.json(&["lint"]);
    fs::set_permissions(&volume, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(code(&out), 3, "{doc}");
    let cause = refusal(&doc);
    assert!(cause.contains("permission denied at "), "{doc}");
    assert!(cause.contains("pgdata"), "{doc}");
    assert!(cause.contains("`/pgdata` to `.fastignore`"), "{doc}");
    assert!(cause.contains("`!/pgdata`"), "{doc}");
}

#[test]
fn a_folder_the_user_can_search_but_not_list_fails_the_command() {
    let sample = a_database_volume();
    let volume = sample.dir.path().join("pgdata");
    if close(&volume, 0o100) {
        return;
    }
    let (doc, out) = sample.json(&["lint"]);
    fs::set_permissions(&volume, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(code(&out), 3, "{doc}");
    assert!(doc.to_string().contains("FG9013"), "{doc}");
    let text = doc.to_string();
    assert!(
        text.contains("scan refused: permission denied at "),
        "{doc}"
    );
    assert!(text.contains("pgdata"), "{doc}");
}

#[test]
fn a_folder_closed_while_the_check_runs_fails_the_command() {
    for mode in [0o700, 0o000] {
        let sample = a_database_volume();
        let volume = sample.dir.path().join("pgdata");
        ruff_that(&sample, &format!("chmod 000 '{}'", volume.display()));
        if close(&volume, mode) {
            return;
        }
        let (doc, out) = sample.json(&["lint"]);
        fs::set_permissions(&volume, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(code(&out), 3, "{mode:o}: {doc}");
        assert!(doc.to_string().contains("FG9013"), "{mode:o}: {doc}");
        assert!(doc.to_string().contains("pgdata"), "{mode:o}: {doc}");
        assert!(
            doc.to_string().contains("changed during the check"),
            "{mode:o}: {doc}"
        );
    }
}

/// The fixture's check while a test run of the same checkout builds: `step` runs in `target`, the
/// build folder of the Cargo project there, once the tool has started. `before` runs first.
fn while_a_run_builds(before: impl FnOnce(&Path), step: &str) -> (Value, Output) {
    let sample = fixture();
    let root = sample.dir.path();
    fs::write(root.join("Cargo.toml"), "[workspace]\nmembers = []\n").unwrap();
    git(root, &["add", "Cargo.toml"]);
    let exclude = root.join(".git/info/exclude");
    let ignored = fs::read_to_string(&exclude).unwrap() + "target/\n";
    fs::write(exclude, ignored).unwrap();
    fs::create_dir_all(root.join("target/.fastgate-build-guard")).unwrap();
    fs::create_dir_all(root.join("target/debug")).unwrap();
    fs::write(root.join("target/.rustc_info.json"), "{}").unwrap();
    before(root);
    ruff_that(&sample, &format!("(cd ../target && {step})"));
    fs::write(root.join("app/a.py"), "edited\n").unwrap();
    fs::write(root.join("app/b.py"), "clean\n").unwrap();
    sample.json(&["lint"])
}

#[test]
fn a_run_that_builds_beside_the_check_does_not_stop_it() {
    let cases = [
        ("fastgate's record", "echo > .fastgate-build-guard/u-1.rec"),
        ("fastgate's first record", "mkdir .fastgate-old-builds"),
        ("Cargo's output", "echo > debug/app.d"),
        ("a new profile", "mkdir release"),
    ];
    let stopped: Vec<_> = cases
        .into_iter()
        .filter_map(|(what, step)| {
            let (doc, out) = while_a_run_builds(|_| (), step);
            (code(&out) != 0).then(|| format!("{what}: {}", refusal(&doc)))
        })
        .collect();
    assert!(stopped.is_empty(), "{stopped:#?}");
}

#[test]
fn a_target_folder_that_is_not_only_cargos_is_still_scanned() {
    let build = "echo > debug/app.d";
    let (doc, out) = while_a_run_builds(
        |root| fs::remove_file(root.join("target/.rustc_info.json")).unwrap(),
        build,
    );
    assert_eq!(code(&out), 3, "a folder of that name: {doc}");
    assert!(refusal(&doc).contains("target/debug"), "{doc}");
    let (doc, out) = while_a_run_builds(
        |root| {
            fs::write(root.join("target/kept"), "").unwrap();
            git(root, &["add", "-f", "target/kept"]);
        },
        build,
    );
    assert_eq!(code(&out), 3, "a tracked file in it: {doc}");
    assert!(refusal(&doc).contains("target/debug"), "{doc}");
}
