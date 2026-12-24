//! A target's doctests beside its native cases, from the second run on: the same cases and results
//! as after them, within the target's own threads, and ended with them.

use crate::common::cargo::{generate_lockfile, write_crate};
use crate::common::{Sample, build_notes, code, document, fixture, interrupt, write};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};

const BESIDE: &str = "fastgate: the doctests ran beside the cases";
const AGAIN: &str = "fastgate: the doctests run again after the cases";
/// Only a call that can be stopped and shown gone alone runs beside the cases, so without the guard
/// the doctests run after them.
const GUARDS: [(&str, &str); 1] = [("FASTGATE_GUARD", "required")];
const OFF: (&str, &str) = ("FASTGATE_GUARD", "off");

/// Six cases and two doctests. What each does comes from the run's variables: how long it sleeps,
/// and whether the first case and the first doctest wait for each other.
const LIBRARY: &str = r#"
use std::{env, fs, path::PathBuf, thread, time::{Duration, Instant}};
fn marks() -> PathBuf {
    let marks = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../marks"));
    fs::create_dir_all(&marks).unwrap();
    marks
}
fn sleep(variable: &str, most: u64) {
    let asked = env::var(variable).ok().map_or(most, |ms| ms.parse().unwrap());
    thread::sleep(Duration::from_millis(asked));
}
/// Leaves the mark `own` with this process's ID, and waits for the mark `other`.
pub fn meet(own: &str, other: &str) {
    let Ok(asked) = env::var("FIXTURE_MEET") else { return };
    let other = if asked == "never" { "never" } else { other };
    fs::write(marks().join(own), std::process::id().to_string()).unwrap();
    let late = Instant::now() + Duration::from_secs(40);
    while !marks().join(other).exists() {
        assert!(Instant::now() < late, "`{other}` never ran beside `{own}`");
        thread::sleep(Duration::from_millis(10));
    }
}
/// Fails when more than the target's two threads run a case or a doctest.
fn counted(name: &str, work: impl FnOnce()) {
    if env::var_os("FIXTURE_COUNT").is_none() { return work(); }
    let running = marks().join("running");
    fs::create_dir_all(&running).unwrap();
    fs::write(running.join(name), "").unwrap();
    work();
    let seen = fs::read_dir(&running).unwrap().count();
    fs::remove_file(running.join(name)).unwrap();
    assert!(seen <= 2, "{seen} ran at once");
}
pub fn doctest(name: &str) {
    counted(name, || {
        if name == "doc-a" { meet("doc", "case"); }
        sleep("FIXTURE_DOC_MS", 100);
    });
}
/// ```
/// beside::doctest("doc-a");
/// ```
pub fn a() {}
/// ```
/// beside::doctest("doc-b");
/// assert!(std::env::var_os("FIXTURE_DOC_FAIL").is_none());
/// ```
pub fn b() {}
#[cfg(test)]
mod tests {
    use super::*;
    fn case(name: &str) { counted(name, || sleep("FIXTURE_CASE_MS", 300)); }
    #[test]
    fn one() {
        meet("case", "doc");
        if env::var_os("FIXTURE_CARGO").is_some() {
            let built = std::process::Command::new("cargo")
                .args(["test", "--no-run", "--offline", "--workspace"])
                .current_dir(env!("CARGO_MANIFEST_DIR"))
                .output().unwrap();
            assert!(built.status.success(), "{built:?}");
        }
        assert!(env::var_os("FIXTURE_FAIL").is_none(), "the case failed as asked");
        case("one");
    }
    #[test] fn two() { case("two"); }
    #[test] fn three() { case("three"); }
    #[test] fn four() { case("four"); }
    #[test] fn five() { case("five"); }
    #[test] fn six() { case("six"); }
}
"#;

struct Project(Sample);

impl Project {
    fn new(extra: &str) -> Self {
        let sample = Sample::new();
        let root = sample.dir.path();
        let config =
            format!("[share]\ncpu = '2'\n[target.all]\nrunner = 'rust'\nbudget = '20s'\n{extra}");
        write(root, "fastgate.toml", &crate::common::bounded(config));
        write(
            root,
            "Cargo.toml",
            "[workspace]\nresolver = '3'\nmembers = ['beside']\n",
        );
        write_crate(root, "beside", "", LIBRARY);
        // Each doctest of this edition is a process of its own, like one that takes long.
        let manifest = "[package]\nname = 'beside'\nversion = '0.1.0'\nedition = '2021'\n";
        write(root, "beside/Cargo.toml", manifest);
        generate_lockfile(root);
        Self(sample)
    }

    /// A project whose first run has passed, with its doctests after its cases. They then take
    /// `alone` milliseconds, as far as its record says.
    fn known(extra: &str, alone: u32) -> Self {
        let project = Self::new(extra);
        let (doc, exit, log) = project.run(&["--no-fail-fast"], &[]);
        assert_eq!(exit, 0, "{doc}");
        assert_eq!(doc["cases"]["passed"], 8, "{doc}");
        assert!(!log.contains(BESIDE), "{log}");
        let record = project.record();
        let text = fs::read_to_string(&record).expect("the record of the doctests' time");
        let lines: Vec<&str> = text.lines().collect();
        let time = |line: &str| line.parse::<u32>().expect("milliseconds");
        assert!(time(lines[1]) > 0 && time(lines[2]) > 0, "{text}");
        assert_eq!(lines[3..], ["beside"]);
        project.remember(alone);
        project
    }

    /// Writes the record of doctests that take `alone` milliseconds on one thread, under the token
    /// of the build folder.
    fn remember(&self, alone: u32) {
        let token = build_notes::token(&self.record());
        fs::write(self.record(), format!("{token}\n{alone}\n1\nbeside")).unwrap();
    }

    /// The record of the doctests' time, in the notes that fastgate's home keeps of the build
    /// folder, there or not.
    fn record(&self) -> PathBuf {
        let home = self.0.home.path();
        let folders = build_notes::notes(home, "doctests");
        let folder = folders
            .first()
            .cloned()
            .unwrap_or_else(|| home.join("no notes"));
        folder.join("all")
    }

    fn run(&self, args: &[&str], env: &[(&str, &str)]) -> (Value, i32, String) {
        self.run_at(self.0.dir.path(), args, env)
    }

    /// A run of the project's checkout at `root`.
    fn run_at(&self, root: &Path, args: &[&str], env: &[(&str, &str)]) -> (Value, i32, String) {
        let _ = fs::remove_dir_all(self.marks());
        let args = [&["run", "--json"], args].concat();
        let home = self.0.home.path().join("fastgate");
        let out = fixture::run(root, &home, &args, env);
        let (doc, exit) = document(&out);
        let log = doc["targets"][0]["log"].as_str().expect("a log");
        let log = fs::read_to_string(log).expect("the target's log");
        (doc, exit, log)
    }

    fn marks(&self) -> PathBuf {
        self.0.dir.path().join("marks")
    }

    /// Whether the doctest that left its mark has ended.
    fn doctest_is_gone(&self) -> bool {
        let pid = fs::read_to_string(self.marks().join("doc")).expect("the doctest ran");
        !PathBuf::from(format!("/proc/{pid}")).exists()
    }
}

#[test]
fn doctests_run_beside_the_cases_within_the_targets_threads_and_report_the_same() {
    let project = Project::known("", 3_600_000);
    let after = project.run(&["--no-fail-fast"], &[]).0["cases"].clone();
    for guard in GUARDS {
        project.remember(1);
        // The case and the doctest each wait until the other runs.
        let (doc, exit, log) = project.run(&[], &[guard, ("FIXTURE_MEET", "1")]);
        assert_eq!(exit, 0, "{doc}\n{log}");
        assert_eq!(doc["cases"], after, "{doc}");
        assert!(log.contains(BESIDE), "{log}");
        project.remember(1);
        let (doc, exit, log) = project.run(&[], &[guard, ("FIXTURE_COUNT", "1")]);
        assert_eq!(exit, 0, "{doc}\n{log}");
        assert!(log.contains(BESIDE), "{log}");
    }
    project.remember(1);
    let (doc, exit, log) = project.run(&[], &[OFF]);
    assert_eq!(exit, 0, "{doc}\n{log}");
    assert_eq!(doc["cases"], after, "{doc}");
    assert!(!log.contains(BESIDE) && log.contains("Doc-tests"), "{log}");
    project.remember(1);
    // A failing doctest fails the run, and stops no case.
    let (doc, exit, log) = project.run(&[], &[("FIXTURE_DOC_FAIL", "1")]);
    assert_eq!(exit, 1, "{doc}");
    assert_eq!(doc["cases"]["passed"], 7, "{doc}");
    let case = doc["failures"][0]["case"].as_str().unwrap();
    assert!(case.starts_with("rustdoc/beside "), "{case}");
    assert!(log.contains(BESIDE), "{log}");
}

#[test]
fn doctests_that_outlast_the_cases_a_filter_or_one_thread_run_after_them() {
    let project = Project::known("", 3_600_000);
    for (args, env) in [(&[][..], &[][..]), (&["--filter", "o"], &[])] {
        let (doc, exit, log) = project.run(args, env);
        assert_eq!(exit, 0, "{doc}");
        assert!(!log.contains(BESIDE), "{log}");
        assert!(log.contains("Doc-tests"), "{log}");
        project.remember(1);
    }
    let project = Project::known("parallel = false\n", 1);
    let (doc, exit, log) = project.run(&[], &[]);
    assert_eq!(exit, 0, "{doc}");
    assert!(!log.contains(BESIDE), "{log}");
}

#[test]
fn a_failed_case_ends_the_doctests_beside_it_and_reports_none_of_them() {
    let project = Project::known("", 1);
    let known = fs::read_to_string(project.record()).unwrap();
    for guard in GUARDS {
        fs::remove_file(project.record()).unwrap();
        let fail = [guard, ("FIXTURE_FAIL", "1")];
        let (after, exit, _) = project.run(&[], &fail);
        assert_eq!(exit, 1, "{after}");
        fs::write(project.record(), &known).unwrap();
        let began = std::time::Instant::now();
        let slow = [("FIXTURE_MEET", "1"), ("FIXTURE_DOC_MS", "60000")];
        let (doc, exit, log) = project.run(&[], &[&fail[..], &slow].concat());
        assert_eq!(exit, 1, "{doc}\n{log}");
        assert!(began.elapsed().as_secs() < 40, "{doc}");
        assert!(project.doctest_is_gone());
        assert_eq!(doc["cases"], after["cases"], "{doc}\n{after}");
        assert_eq!(doc["failures"].as_array().unwrap().len(), 1, "{doc}");
        assert!(!log.contains("Doc-tests"), "{log}");
        // The stop says nothing of how long the doctests take.
        assert_eq!(fs::read_to_string(project.record()).unwrap(), known);
    }
}

#[test]
fn the_targets_time_limit_ends_doctests_beside_the_cases_as_after_them() {
    let project = Project::known("timeout = '12s'\n", 1);
    let known = fs::read_to_string(project.record()).unwrap();
    let slow = ("FIXTURE_DOC_MS", "60000");
    for guard in GUARDS {
        fs::remove_file(project.record()).unwrap();
        let (after, exit, _) = project.run(&["--no-fail-fast"], &[guard, slow]);
        fs::write(project.record(), &known).unwrap();
        let env = [guard, slow, ("FIXTURE_MEET", "1")];
        let (doc, beside, log) = project.run(&["--no-fail-fast"], &env);
        assert_eq!(exit, beside, "{doc}\n{after}");
        assert_eq!(doc["cases"], after["cases"], "{doc}\n{after}");
        assert!(log.contains(BESIDE), "{log}");
        assert!(project.doctest_is_gone());
    }
}

#[test]
fn a_case_that_starts_cargo_in_the_same_build_folder_does_not_wait_for_the_doctests() {
    let project = Project::known("", 1);
    let env = [
        ("FIXTURE_MEET", "1"),
        ("FIXTURE_CARGO", "1"),
        ("FIXTURE_DOC_MS", "1500"),
    ];
    let (doc, exit, log) = project.run(&[], &env);
    assert_eq!(exit, 0, "{doc}\n{log}");
    assert_eq!(doc["cases"]["passed"], 8, "{doc}");
}

#[test]
fn doctests_whose_answer_beside_the_cases_is_not_whole_run_again_after_them() {
    let project = Project::known("", 1);
    let tools = tempfile::tempdir().unwrap();
    let path = fixture::cargo_shim(tools.path(), "unset RUSTDOC FASTGATE_DOCTEST_PACKAGES\n");
    let (doc, exit, log) = project.run(&[], &[("PATH", &path)]);
    assert_eq!(exit, 0, "{doc}\n{log}");
    assert_eq!(doc["cases"]["passed"], 8, "{doc}");
    assert!(log.contains(AGAIN) && !log.contains(BESIDE), "{log}");
    // The next run does not try it again.
    assert!(!project.record().exists());
}

#[test]
fn a_stop_ends_the_doctests_and_the_cases_beside_them() {
    let project = Project::known("", 1);
    let home = project.0.home.path().join("fastgate");
    let _ = fs::remove_dir_all(project.marks());
    let (mut command, _runtime) = fixture::command(project.0.dir.path(), &home);
    command
        .args(["run", "--json"])
        .envs([("FIXTURE_MEET", "never")]);
    let marks = project.marks();
    let both = || marks.join("doc").exists() && marks.join("case").exists();
    let out = interrupt::interrupt_when(&mut command, both);
    assert_eq!(code(&out), 130);
    assert!(project.doctest_is_gone());
}

/// The records of a run are in fastgate's home and the run's own folder: in the project, a run
/// leaves files of its own only inside Cargo's own folder, beside the builds they guard.
#[test]
fn a_run_leaves_no_file_of_fastgates_in_the_project_outside_cargos_folder() {
    let project = Project::new("");
    let root = project.0.dir.path();
    let before = build_notes::own_names(root, &[]);
    let (doc, exit, _) = project.run(&["--no-fail-fast"], &[]);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(build_notes::own_names(root, &["target"]), before);
    let guards = [
        "target/.fastgate-build-guard",
        "target/.fastgate-old-builds",
    ];
    let after = build_notes::own_names(root, &[]);
    let new = after.difference(&before);
    let left: Vec<_> = new
        .filter(|name| !guards.contains(&name.as_str()))
        .collect();
    assert!(left.is_empty(), "records in Cargo's folder: {left:?}");
    let home = project.0.home.path();
    assert!(
        project.record().exists(),
        "the doctests' time is in the home"
    );
    assert!(
        !build_notes::notes(home, "held").is_empty(),
        "the held build is in the home"
    );
}

/// A build folder that Cargo cleaned, or a checkout that moved, has no record: its next run is
/// a first run, with the doctests after the cases.
#[test]
fn a_clean_build_folder_or_a_moved_checkout_has_no_record_of_the_doctests() {
    let project = Project::known("", 1);
    let root = project.0.dir.path();
    let (doc, exit, log) = project.run(&[], &[]);
    assert_eq!(exit, 0, "{doc}");
    assert!(log.contains(BESIDE), "the record holds: {log}");
    fs::remove_dir_all(root.join("target")).expect("cargo clean");
    let (doc, exit, log) = project.run(&[], &[]);
    assert_eq!(exit, 0, "{doc}");
    assert!(!log.contains(BESIDE), "after cargo clean: {log}");
    project.remember(1);
    let moved = root.with_extension("moved");
    fs::rename(root, &moved).expect("the checkout moves");
    let (doc, exit, log) = project.run_at(&moved, &[], &[]);
    fs::rename(&moved, root).expect("the checkout moves back");
    assert_eq!(exit, 0, "{doc}");
    assert!(!log.contains(BESIDE), "after a move: {log}");
}
