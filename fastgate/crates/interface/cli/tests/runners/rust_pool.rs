//! A run's Rust targets share one pool of test slots: a target whose cases are done lends its
//! slots to another that still has cases waiting, and each target keeps its own verdict, limits
//! and report.

use crate::common::cargo::{generate_lockfile, write_workspace};
use crate::common::{Sample, fixture, target, write};
use serde_json::Value;
use std::fs;
use std::path::Path;

/// Waits until `count` cases hold a mark in the workspace's `case-marks` folder, so a case can prove
/// how many ran at once. A case never removes its mark, so the last of `count` cases sees them
/// all only when the others are still running, waiting for it.
const MARKS: &str = r#"
pub fn mark_and_wait(name: &str, count: usize) {
    let marks = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../case-marks");
    std::fs::create_dir_all(&marks).unwrap();
    std::fs::write(marks.join(name), "").unwrap();
    wait_for(count);
}
pub fn wait_for(count: usize) {
    let marks = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../case-marks");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        let seen = std::fs::read_dir(&marks).map(|marks| marks.count()).unwrap_or(0);
        if seen >= count {
            return;
        }
        assert!(std::time::Instant::now() < deadline, "only {seen} of {count} cases ran at once");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}
"#;

/// A workspace of the named crates with their test sources, each depending on `marks`.
pub(super) fn workspace(config: &str, crates: &[(&str, &str)]) -> Sample {
    let sample = Sample::new();
    let root = sample.dir.path();
    write(root, "fastgate.toml", &crate::common::bounded(config));
    let uses_marks = "[dependencies]\nmarks = { path = '../marks' }\n";
    let mut all = vec![("marks", "", MARKS)];
    all.extend(
        crates
            .iter()
            .map(|(name, source)| (*name, uses_marks, *source)),
    );
    write_workspace(root, &all);
    generate_lockfile(root);
    sample
}

/// Gives `package` a `build.rs` that writes `<package>-builds` in the workspace, then waits until
/// the workspace has every file of `files`, which cases of the run write. It fails without them.
pub(super) fn builds_until(root: &Path, package: &str, files: &[&str]) {
    builds_until_then(root, package, files, "");
}

/// [`builds_until`], whose script then goes on with the statements `then`.
fn builds_until_then(root: &Path, package: &str, files: &[&str], then: &str) {
    let script = format!(
        "fn main() {{\n    std::fs::write(\"../{package}-builds\", \"\").unwrap();\n    \
         let there = |name: &&str| std::path::Path::new(\"..\").join(name).exists();\n    \
         for _ in 0..3000 {{\n        if {files:?}.iter().all(there) {{ {then} return; }}\n        \
         std::thread::sleep(std::time::Duration::from_millis(20));\n    }}\n    \
         panic!(\"the cases it waits for never started\");\n}}\n"
    );
    write(root, &format!("{package}/build.rs"), &script);
}

/// The step `name`, which ends once the workspace has every file of `files`, which cases of the run
/// write. It fails without them, so a run whose order is not the one its test needs is red.
pub(super) fn step_until(name: &str, files: &[&str]) -> String {
    let there: Vec<String> = files.iter().map(|file| format!("[ -e {file} ]")).collect();
    format!(
        "[step.{name}]\ncommand = ['sh', '-c', 'n=0; until {}; do n=$((n+1)); \
         [ $n -lt 1200 ] || exit 1; sleep 0.05; done']\n",
        there.join(" && ")
    )
}

fn run(sample: &Sample, targets: &[&str]) -> (Value, i32) {
    let args: Vec<&str> = ["run"]
        .into_iter()
        .chain(targets.iter().copied())
        .chain(["--json", "--no-fail-fast"])
        .collect();
    let home = sample.home.path().join("fastgate");
    fixture::run_json(
        sample.dir.path(),
        &home,
        &args,
        &[crate::common::FIXED_QUEUE, crate::common::RUN_MEMORY],
    )
}

pub(super) fn log(row: &Value) -> String {
    fs::read_to_string(row["log"].as_str().expect("a log")).expect("the target's log")
}

/// `wide` gets three of the run's four threads and `narrow` one. `wide`'s four cases can only
/// end once all four run at once, so one must run on the slot `narrow` lends once its own case is
/// done. Each target runs its own Cargo, which holds the target's slots, so none of `wide`'s cases
/// can start early on `narrow`'s slot and then wait, past Cargo's end, for cases that start only
/// after it.
#[test]
fn a_targets_cases_run_on_the_slot_another_target_lends_up_to_the_runs_width() {
    let sample = workspace(
        "[rust]\nbuild-once = false\n[share]\ncpu = '4'\n\
         [target.wide]\nrunner = 'rust'\npackages = ['wide']\n\
         [target.narrow]\nrunner = 'rust'\npackages = ['narrow']\nthreads = 1\n",
        &[
            (
                "wide",
                "#[test] fn one() { marks::mark_and_wait(\"one\", 4); }\n\
                 #[test] fn two() { marks::mark_and_wait(\"two\", 4); }\n\
                 #[test] fn three() { marks::mark_and_wait(\"three\", 4); }\n\
                 #[test] fn four() { marks::mark_and_wait(\"four\", 4); }\n",
            ),
            // Ends once three of `wide`'s cases run, so `wide` still has one waiting.
            ("narrow", "#[test] fn narrow() { marks::wait_for(3); }\n"),
        ],
    );
    let (doc, exit) = run(&sample, &["wide", "narrow"]);
    assert_eq!(exit, 0, "{doc}");
    let (wide, narrow) = (target(&doc, "wide"), target(&doc, "narrow"));
    assert_eq!(wide["status"], "passed", "{doc}");
    assert_eq!(narrow["status"], "passed", "{doc}");
    // Each target's report holds only its own cases.
    assert_eq!(wide["cases"]["passed"], 4, "{doc}");
    assert_eq!(wide["cases"]["selected"], 4, "{doc}");
    assert_eq!(narrow["cases"]["passed"], 1, "{doc}");
    assert_eq!(narrow["cases"]["selected"], 1, "{doc}");
    let wide_log = log(wide);
    assert!(
        wide_log.contains("of the cases ran on slots the run lent"),
        "{wide_log}"
    );
}

/// Each of `capped`'s cases holds a mark while it runs and fails if another holds it, so
/// `capped` passes only when it never runs two cases at once: not on its own slot, not on the
/// slots `spare` lends, and not while it moves from lent slots to its own.
#[test]
fn a_target_never_runs_more_cases_at_once_than_its_threads_on_lent_slots_too() {
    const ALONE: &str = r#"
fn alone() {
    let marks = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../case-marks");
    std::fs::create_dir_all(&marks).unwrap();
    let running = marks.join("capped-running");
    std::fs::File::create_new(&running).expect("another case of `capped` was running");
    std::thread::sleep(std::time::Duration::from_millis(300));
    std::fs::remove_file(&running).unwrap();
}
"#;
    let capped = format!(
        "{ALONE}#[test] fn one() {{ alone(); }}\n#[test] fn two() {{ alone(); }}\n\
         #[test] fn three() {{ alone(); }}\n#[test] fn four() {{ alone(); }}\n"
    );
    let sample = workspace(
        "[share]\ncpu = '4'\n\
         [target.capped]\nrunner = 'rust'\npackages = ['capped']\nthreads = 1\n\
         [target.spare]\nrunner = 'rust'\npackages = ['spare']\n",
        &[
            ("capped", capped.as_str()),
            ("spare", "#[test] fn spare() {}\n"),
        ],
    );
    let (doc, exit) = run(&sample, &["capped", "spare"]);
    let (capped, spare) = (target(&doc, "capped"), target(&doc, "spare"));
    assert_eq!(exit, 0, "{doc}\n{}", log(capped));
    assert_eq!(capped["cases"]["passed"], 4, "{doc}");
    assert_eq!(spare["cases"]["passed"], 1, "{doc}");
}

/// A case of `slow` reaches its time cap. `quick`'s cases, which may run on `slow`'s slot once
/// `slow` is done, are judged against `quick`'s own limits and pass.
#[test]
fn a_timeout_in_one_target_leaves_the_other_targets_cases_running() {
    let sample = workspace(
        "[share]\ncpu = '2'\n\
         [target.quick]\nrunner = 'rust'\npackages = ['quick']\nbudget = '30s'\n\
         [target.slow]\nrunner = 'rust'\npackages = ['slow']\nthreads = 1\nbudget = '1s'\n",
        &[
            (
                "quick",
                "#[test] fn one() { std::thread::sleep(std::time::Duration::from_millis(1500)); }\n\
                 #[test] fn two() { std::thread::sleep(std::time::Duration::from_millis(1500)); }\n\
                 #[test] fn three() { std::thread::sleep(std::time::Duration::from_millis(1500)); }\n",
            ),
            (
                "slow",
                "#[test] fn stuck() { std::thread::sleep(std::time::Duration::from_secs(60)); }\n",
            ),
        ],
    );
    let (doc, exit) = run(&sample, &["quick", "slow"]);
    assert_ne!(exit, 0, "{doc}");
    let (quick, slow) = (target(&doc, "quick"), target(&doc, "slow"));
    assert_eq!(quick["status"], "passed", "{doc}");
    assert_eq!(quick["cases"]["passed"], 3, "{doc}");
    assert_eq!(slow["cases"]["selected"], 1, "{doc}");
    // On a machine that others fill, the case is stopped there too, and gets no verdict.
    let cases = &slow["cases"];
    let judged = [
        (&cases["failed"], "failed"),
        (&cases["unjudged"], "not_run"),
    ];
    let ended = judged.iter().find(|(count, _)| **count == 1);
    assert_eq!(slow["status"], ended.expect("one case ended").1, "{doc}");
    assert!(
        log(slow).contains("the test process reached its time cap"),
        "{doc}"
    );
}

/// `linked`'s build script waits for a mark that only `quick`'s case writes, and fails without it.
/// So `linked` builds only when `quick`'s case ran while Cargo was still building the group: as
/// soon as Cargo linked `quick`'s tests, on a slot the run lent, before the build ended. Cargo gets as many jobs as the target that builds has threads,
/// so each target has two: Cargo then builds `quick` while the build script waits, not after it.
#[test]
fn a_test_binary_s_cases_start_once_cargo_links_it_before_the_build_ends() {
    let sample = workspace(
        "[share]\ncpu = '4'\n\
         [target.quick]\nrunner = 'rust'\npackages = ['quick']\nthreads = 2\n\
         [target.linked]\nrunner = 'rust'\npackages = ['linked']\nthreads = 2\n",
        &[
            (
                "quick",
                "#[test] fn quick() { marks::mark_and_wait(\"quick\", 1); }\n",
            ),
            ("linked", "#[test] fn linked() {}\n"),
        ],
    );
    builds_until(sample.dir.path(), "linked", &["case-marks/quick"]);
    let (doc, exit) = run(&sample, &["quick", "linked"]);
    let (quick, linked) = (target(&doc, "quick"), target(&doc, "linked"));
    assert_eq!(exit, 0, "{doc}\n{}\n{}", log(quick), log(linked));
    assert_eq!(quick["status"], "passed", "{doc}");
    assert_eq!(quick["cases"]["passed"], 1, "{doc}");
    assert_eq!(linked["status"], "passed", "{doc}");
    assert_eq!(linked["cases"]["passed"], 1, "{doc}");
    let quick_log = log(quick);
    assert!(
        quick_log.contains("native pool: 1 of the cases started before the target's build ended"),
        "{quick_log}"
    );
    // The early case counted: its binary was the one the build gave, so it did not run again.
    assert!(!quick_log.contains("runs again"), "{quick_log}");
}

/// Each target of a group starts its own case as soon as Cargo links it, and both cases end
/// while the group's build still waits for their marks. So whichever target builds has run a case
/// of its own on a supervisor that is idle when Cargo exits, and the proof that Cargo's whole tree
/// retired must not fail on it.
#[test]
fn a_target_that_ran_its_own_cases_during_its_build_still_proves_the_build_retired() {
    let sample = workspace(
        "[share]\ncpu = '4'\n\
         [target.first]\nrunner = 'rust'\npackages = ['quick', 'linked']\nthreads = 2\n\
         [target.second]\nrunner = 'rust'\npackages = ['other']\nthreads = 2\n",
        &[
            (
                "quick",
                "#[test] fn quick() { marks::mark_and_wait(\"quick\", 1); }\n",
            ),
            (
                "other",
                "#[test] fn other() { marks::mark_and_wait(\"other\", 1); }\n",
            ),
            ("linked", "#[test] fn linked() {}\n"),
        ],
    );
    // The cases that left the marks have ended by the time Cargo finishes this crate.
    builds_until_then(
        sample.dir.path(),
        "linked",
        &["case-marks/quick", "case-marks/other"],
        "std::thread::sleep(std::time::Duration::from_millis(500));",
    );
    let (doc, exit) = run(&sample, &["first", "second"]);
    let (first, second) = (target(&doc, "first"), target(&doc, "second"));
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(first["cases"]["passed"], 2, "{doc}");
    assert_eq!(second["cases"]["passed"], 1, "{doc}");
    for row in [first, second] {
        let log = log(row);
        assert!(
            log.contains("of the cases started before the target's build ended"),
            "{log}"
        );
        // `quick` linked before `linked` did, and what Cargo said later changed nothing for it.
        assert!(!log.contains("run again"), "{log}");
    }
}

/// `count` cases that each leave a mark as they start, then sleep `seconds`.
fn sleepers(count: usize, seconds: u64) -> String {
    (0..count)
        .map(|n| {
            format!(
                "#[test] fn sleep_{n}() {{ marks::mark_and_wait(\"sleep-{n}\", 1); \
                 std::thread::sleep(std::time::Duration::from_secs({seconds})); }}\n"
            )
        })
        .collect()
}

/// A case that ends once another target's case has started, so the other target has built and
/// still has cases waiting when this one is done.
const AFTER_ONE: &str = "#[test] fn quick() { marks::wait_for(1); }\n";

/// The seconds a target's log says it lent its slots after its own cases, if it did.
fn lingered(log: &str) -> Option<f64> {
    let line = log
        .lines()
        .find(|line| line.contains("lent this target's slots to the run's other targets for"))?;
    line.rsplit(' ').next()?.strip_suffix('s')?.parse().ok()
}

/// `docs` lends its slots to `busy`, whose queue outlasts `docs`'s time cap. `docs` needs them
/// back for its doctests, so `busy` must start no further case on them once `docs` takes them
/// back, or `docs` waits for `busy`'s whole queue and reaches its cap.
#[test]
fn a_target_takes_its_lent_slots_back_for_its_doctests_while_another_still_has_cases() {
    let busy = sleepers(16, 3);
    let sample = workspace(
        "[rust]\nbuild-once = false\n[share]\ncpu = '4'\n\
         [target.docs]\nrunner = 'rust'\npackages = ['docs']\ntimeout = '15s'\n\
         [target.busy]\nrunner = 'rust'\npackages = ['busy']\n",
        &[
            (
                "docs",
                "/// ```\n/// assert_eq!(1, 1);\n/// ```\npub fn f() {}\n\
                 #[test] fn quick() { std::thread::sleep(std::time::Duration::from_secs(1)); }\n",
            ),
            ("busy", busy.as_str()),
        ],
    );
    let (doc, exit) = run(&sample, &["docs", "busy"]);
    let (docs, busy) = (target(&doc, "docs"), target(&doc, "busy"));
    assert_eq!(exit, 0, "{doc}\n{}", log(docs));
    assert_eq!(docs["status"], "passed", "{doc}");
    assert_eq!(
        docs["cases"]["passed"], 2,
        "the unit case and the doctest: {doc}"
    );
    assert_eq!(busy["cases"]["passed"], 16, "{doc}");
}

/// `capped` runs one case at a time, so it can never use a slot `quick` lends. `quick` must
/// leave once its own case is done, not stay to lend while `capped` works through its queue. It
/// starts once `capped` runs a case, so it never runs its own on the one slot `capped` has.
#[test]
fn a_finished_target_does_not_stay_for_a_target_that_cannot_borrow() {
    let capped = sleepers(4, 2);
    let sample = workspace(
        "[rust]\nbuild-once = false\n[share]\ncpu = '4'\n\
         [step.wait]\ncommand = ['sh', '-c', 'until [ -e case-marks/sleep-0 ]; do sleep 0.05; done']\n\
         [target.quick]\nrunner = 'rust'\npackages = ['quick']\nneeds = ['wait']\n\
         [target.capped]\nrunner = 'rust'\npackages = ['capped']\nthreads = 1\n",
        &[("quick", AFTER_ONE), ("capped", capped.as_str())],
    );
    let (doc, exit) = run(&sample, &["quick", "capped"]);
    let (quick, capped) = (target(&doc, "quick"), target(&doc, "capped"));
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(capped["cases"]["passed"], 4, "{doc}");
    let quick_log = log(quick);
    assert_eq!(lingered(&quick_log), None, "{quick_log}");
}

/// `busy` may run two cases at once and starts with one slot, so it reaches its cap on the slot
/// `quick` lends. It wants no third slot then, but `quick` must stay: were it to leave, `busy` would
/// run the rest of its queue one case at a time. `busy` starts once `quick`'s case runs, on the one
/// thread that `quick` leaves, and that case ends once `busy` runs one, so `busy` has its cases
/// listed and waiting before `quick` is done.
#[test]
fn a_target_at_its_thread_cap_keeps_the_lent_slot_it_runs_on() {
    let busy = sleepers(12, 1);
    let sample = workspace(
        &format!(
            "[rust]\nbuild-once = false\n[share]\ncpu = '2'\n{}\
             [target.quick]\nrunner = 'rust'\npackages = ['quick']\nthreads = 1\n\
             [target.busy]\nrunner = 'rust'\npackages = ['busy']\nthreads = 2\nneeds = ['wait']\n",
            step_until("wait", &["case-marks/quick"]),
        ),
        &[
            (
                "quick",
                "#[test] fn quick() { marks::mark_and_wait(\"quick\", 2); }\n",
            ),
            ("busy", busy.as_str()),
        ],
    );
    let (doc, exit) = run(&sample, &["quick", "busy"]);
    let (quick, busy) = (target(&doc, "quick"), target(&doc, "busy"));
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(busy["cases"]["passed"], 12, "{doc}");
    let (quick_log, busy_log) = (log(quick), log(busy));
    // `busy` has over five seconds of cases left for its two slots when `quick`'s case ends.
    let lent = lingered(&quick_log).unwrap_or(0.0);
    assert!(
        lent >= 3.0,
        "quick lent for {lent} s: {quick_log}\n{busy_log}"
    );
}

/// `quick` ends long before `busy` and lends its slot while `busy` still has cases waiting. That
/// time is the run's, not `quick`'s, so `quick`'s report leaves it out: the two together fit the run.
#[test]
fn a_targets_report_leaves_out_the_time_it_lends_its_slots_after_its_cases() {
    let busy = sleepers(16, 2);
    let sample = workspace(
        "[rust]\nbuild-once = false\n[share]\ncpu = '4'\n\
         [target.quick]\nrunner = 'rust'\npackages = ['quick']\nthreads = 1\n\
         [target.busy]\nrunner = 'rust'\npackages = ['busy']\n",
        &[("quick", AFTER_ONE), ("busy", busy.as_str())],
    );
    let began = std::time::Instant::now();
    let (doc, exit) = run(&sample, &["quick", "busy"]);
    let whole = began.elapsed().as_secs_f64() * 1000.0;
    let (quick, busy) = (target(&doc, "quick"), target(&doc, "busy"));
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(busy["cases"]["passed"], 16, "{doc}");
    let quick_log = log(quick);
    let lent = lingered(&quick_log).unwrap_or_else(|| panic!("quick lent nothing: {quick_log}"));
    assert!(lent >= 2.0, "{quick_log}");
    let wall = quick["wall_ms"]
        .as_f64()
        .unwrap_or_else(|| panic!("no wall: {doc}"));
    assert!(
        wall + lent * 1000.0 <= whole,
        "wall {wall} ms of {whole} ms holds the {lent} s lent: {doc}"
    );
}

/// The targets of the run, in the order their workers started.
fn started(doc: &Value) -> Vec<&str> {
    let mut starts: Vec<(f64, &str)> = doc["stages"]
        .as_array()
        .expect("stages")
        .iter()
        .filter(|stage| stage["name"] == "worker_start")
        .filter_map(|stage| Some((stage["start_ms"].as_f64()?, stage["target"].as_str()?)))
        .collect();
    starts.sort_by(|a, b| a.0.total_cmp(&b.0));
    starts.into_iter().map(|(_, target)| target).collect()
}

/// With two threads the shortest full target runs in the second wave. Compare with the
/// recorded wall times because even two identical cases can have different build times.
#[test]
fn the_target_with_the_longest_test_starts_first_once_its_time_is_known() {
    let quick = "#[test] fn quick() {}\n";
    let long = "#[test] fn long() { std::thread::sleep(std::time::Duration::from_secs(1)); }\n";
    let sample = workspace(
        "[share]\ncpu = '2'\n\
         [target.a]\nrunner = 'rust'\npackages = ['a']\n\
         [target.b]\nrunner = 'rust'\npackages = ['b']\n\
         [target.z]\nrunner = 'rust'\npackages = ['z']\n",
        &[("a", quick), ("b", quick), ("z", long)],
    );
    let targets = ["a", "b", "z"];
    let (first, exit) = run(&sample, &targets);
    assert_eq!(exit, 0, "{first}");
    assert_eq!(started(&first).last(), Some(&"z"), "{first}");
    let (second, exit) = run(&sample, &targets);
    assert_eq!(exit, 0, "{second}");
    let mut by_time = targets;
    by_time.sort_by(|a, b| {
        let wall = |name| target(&first, name)["wall_ms"].as_f64().unwrap();
        wall(b).total_cmp(&wall(a))
    });
    let actual = started(&second);
    assert_eq!(actual.len(), targets.len(), "{second}");
    assert_eq!(actual.last(), by_time.last(), "{first}\n{second}");
}
