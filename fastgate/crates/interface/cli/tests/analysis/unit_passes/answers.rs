//! When a pass answers a check, and what ends it.

use super::{ALL, Project, by_sh, languages, row};
use crate::common::{conforms, document, guard_off, stdout};
use std::fs;

#[test]
fn an_unchanged_check_is_answered_by_its_last_pass_and_says_so() {
    let project = Project::new();
    let first = project.all(&ALL, "the first check");
    let second = project.all(&[], "nothing changed");
    conforms(&project.sample, &["run"], &second);
    for unit in ALL {
        let (was, now) = (row(&first, unit), row(&second, unit));
        assert!(now["reused"]["origin"].is_string(), "{second}");
        for key in ["status", "version", "files", "checked", "findings"] {
            assert_eq!(was[key], now[key], "{key}: {second}");
        }
        assert_eq!(now["cache"]["state"], "reused", "{second}");
    }
    let text = stdout(&project.run(&["run", "--only", "types", "--delta", "HEAD"]));
    let verdict = "green · 2 checks · reused from the last pass, nothing ran";
    assert!(text.contains(verdict), "{text}");
}

#[test]
fn a_switch_that_turns_reuse_off_runs_the_tool() {
    let project = Project::new();
    project.settled("ts", "reuse is on");
    let off = "gate: { without: [lint] }\nchecks: { reuse: false }\n";
    project.write(".fastgate/fastgate.yaml", off);
    for _ in 0..2 {
        project.fresh("ts", "`checks: { reuse: false }`");
    }
}

/// Every command here ends with an error, because its files moved. What counts is the next one.
#[test]
fn a_file_that_moved_while_the_tool_ran_leaves_no_pass() {
    let project = Project::new();
    let moving = |unit: &str, during: &str| {
        project.write(".git/during", during);
        let (doc, exit) = project.check(unit);
        assert_eq!(exit, 3, "{doc}");
        project.write(".git/during", "true\n");
    };
    moving("ts", "echo '// two' >> ../web/a.ts\n");
    project.write("web/a.ts", "export const a = 1\n");
    project.fresh("ts", "its source was another one");
    project.write("web/a.ts", "export const a = 2\n");
    moving("ts", "echo > ../new.ts\n");
    fs::remove_file(project.root().join("new.ts")).unwrap();
    project.fresh("ts", "a name was there");
    // The check itself watches no installed package. Only the key holds them.
    let lock = "node_modules/.package-lock.json";
    project.write(lock, "{}\n");
    moving("ts", &format!("echo '{{ }}' > ../{lock}\n"));
    project.write(lock, "{}\n");
    project.fresh("ts", "the packages were other ones");
}

#[test]
fn a_check_that_found_anything_leaves_no_pass() {
    let project = Project::new();
    project.write(".git/note", "");
    for _ in 0..2 {
        let doc = project.fresh("py", "a person reads the note again");
        let row = &doc["targets"][0];
        assert_eq!(row["findings"][0]["level"], "note", "{doc}");
        assert_eq!(row["status"], "passed");
        let why = row["cache"]["why"].as_str().unwrap();
        assert!(!why.contains("failed"), "{why}");
        assert!(why.contains("show its findings again"), "{why}");
        assert!(
            row["proof"]["checked_why"]
                .as_str()
                .unwrap()
                .contains("show its findings again"),
            "{row}"
        );
    }
    project.write(".git/fail", "");
    for _ in 0..2 {
        let before = project.checks("ts");
        let (doc, exit) = project.check("ts");
        assert_eq!((exit, project.checks("ts")), (1, before + 1), "{doc}");
    }
}

/// The key cannot hold `.git/fail`, so a pass is there when the fresh check fails. ty finds nothing,
/// so its own pass stays.
#[test]
fn no_cache_runs_each_unit_fresh_and_a_finding_takes_its_pass() {
    for (project, gone) in [
        (Project::new(), &["ts", "py"][..]),
        (Project::with_ty(), &["ts"]),
    ] {
        let units = project.units();
        project.all(&units, "the first check");
        assert_eq!(all_without_passes(&project), 0);
        project.all(&[], "a clean fresh check says nothing against the pass");
        project.write(".git/fail", "");
        assert_eq!(all_without_passes(&project), 1);
        fs::remove_file(project.root().join(".git/fail")).unwrap();
        project.all(gone, "their passes are gone");
        project.all(&[], "their new passes");
    }
}

#[test]
fn a_finding_takes_the_pass_of_a_mypy_with_a_cache_of_its_own() {
    let project = Project::new();
    let [_, (name, python)] = languages("mypy", by_sh);
    let python = format!("{python}mypy-incremental: true\n");
    project.write(&format!(".fastgate/{name}"), &python);
    project.all(&ALL, "the first check");
    project.all(&[], "nothing changed");
    project.write(".git/fail", "");
    assert_eq!(all_without_passes(&project), 1);
    fs::remove_file(project.root().join(".git/fail")).unwrap();
    project.all(&ALL, "their passes are gone");
}

/// One check of all units with `--no-cache`, in which every tool starts, and its exit code.
#[track_caller]
fn all_without_passes(project: &Project) -> i32 {
    let units = project.units();
    let before = units.map(|unit| project.checks(unit));
    let (doc, exit) = document(&project.run(&[
        "run",
        "--only",
        "types",
        "--delta",
        "HEAD",
        "--no-cache",
        "--json",
    ]));
    let ran = units.map(|unit| project.checks(unit));
    assert_eq!(ran, before.map(|checks| checks + 1), "{doc}");
    for unit in units {
        assert!(row(&doc, unit)["reused"].is_null(), "{doc}");
    }
    exit
}

/// The key cannot hold `.git/fail`, so the pass is wrong, and only a sample can find that out.
#[test]
fn a_pass_drawn_for_a_sample_runs_fresh_and_a_wrong_one_is_deleted() {
    let mut project = Project::new();
    let marks = tempfile::tempdir().unwrap();
    let draw = marks.path().join("draw");
    project.env.push(("FG_TEST_DRAW_SAMPLES", draw.clone()));
    project.settled("ts", "no sample is drawn");
    fs::write(&draw, "").unwrap();
    let doc = project.fresh("ts", "a sample is drawn");
    assert_eq!(doc["targets"][0]["cache"]["state"], "sampled", "{doc}");
    project.write(".git/fail", "");
    let (doc, exit) = project.check("ts");
    assert_eq!(exit, 1, "{doc}");
    let said = doc["diagnostics"].as_array().expect("diagnostics").iter();
    let mut said = said.filter(|said| said["code"] == "FG6037");
    let cause = said.next().and_then(|said| said["cause"].as_str());
    assert!(
        cause.is_some_and(|cause| cause.contains("`ts.typecheck` ran fresh")),
        "{doc}"
    );
    fs::remove_file(&draw).unwrap();
    let (doc, exit) = project.check("ts");
    assert_eq!(exit, 1, "the pass is gone: {doc}");
}

#[test]
fn a_gate_answers_its_typecheck_and_covers_the_changed_files_with_it() {
    if guard_off() {
        return;
    }
    let project = Project::new();
    let gate = |args: &[&str]| {
        let out = project.run(&[&["run", "--delta", "HEAD"], args].concat());
        (stdout(&out), out.status.code())
    };
    let (text, exit) = gate(&[]);
    assert_eq!(exit, Some(0), "{text}");
    let ran = ALL.map(|unit| project.checks(unit));
    let (text, exit) = gate(&[]);
    assert_eq!(exit, Some(0), "{text}");
    assert_eq!(ALL.map(|unit| project.checks(unit)), ran, "{text}");
    let mut lines = text.lines();
    let said = lines
        .find(|line| line.starts_with("types: "))
        .unwrap_or_default();
    assert!(
        said.contains("reused from the last pass, nothing ran"),
        "{text}"
    );
    let (text, exit) = gate(&["--no-cache"]);
    assert_eq!(exit, Some(0), "{text}");
    assert_eq!(
        ALL.map(|unit| project.checks(unit)),
        ran.map(|n| n + 1),
        "{text}"
    );
}

#[test]
fn a_fresh_note_cannot_leave_a_quiet_pass_that_hides_it() {
    let project = Project::new();
    project.fresh("py", "no findings yet");
    project.reused("py", "the quiet pass");
    project.write(".git/note", "");
    let (doc, exit) = document(&project.run(&["run", "py", "--no-cache", "--json"]));
    assert_eq!(exit, 0, "{doc}");
    let next = project.fresh("py", "the note must still be shown");
    let row = &next["targets"][0];
    assert_eq!(row["findings"][0]["level"], "note");
    assert!(
        !row["cache"]["why"].as_str().unwrap().contains("failed"),
        "{row}"
    );
}

#[test]
fn a_fresh_note_leaves_the_pass_of_other_files_in_another_worktree() {
    let project = Project::new();
    crate::common::commit(project.root(), "the change");
    let places = tempfile::tempdir().unwrap();
    let peer = places.path().join("peer");
    project.worktree(&peer);
    assert!(!project.answered_in(&peer, "py"));
    assert!(project.answered_in(&peer, "py"));

    project.write("app/a.py", "a = 3\n");
    project.settled("py", "a different file");
    project.write(".git/note", "");
    let (doc, exit) = document(&project.run(&["run", "py", "--no-cache", "--json"]));
    assert_eq!(exit, 0, "{doc}");
    assert!(project.answered_in(&peer, "py"), "{doc}");
    project.fresh("py", "the quiet pass of these files is gone");
}

#[test]
fn a_fresh_note_stays_green_when_the_graph_cannot_withdraw_a_pass() {
    let project = Project::new();
    project.settled("py", "a quiet pass");
    let graphs = project.sample.home.path().join("fastgate/run-graphs");
    fs::rename(&graphs, graphs.with_file_name("saved")).unwrap();
    fs::write(&graphs, "not a directory").unwrap();
    project.write(".git/note", "");
    let (doc, exit) = document(&project.run(&["run", "py", "--no-cache", "--json"]));
    assert_eq!(exit, 0, "{doc}");
    let row = &doc["targets"][0];
    assert_eq!(row["status"], "passed", "{doc}");
    assert_eq!(row["findings"][0]["level"], "note", "{doc}");
    let warnings = doc["diagnostics"].as_array().unwrap();
    assert!(warnings.iter().any(|d| d["code"] == "FG6047"), "{doc}");
}
