//! A run's Rust targets share one pool of test slots: each case takes a slot from the run, whatever
//! target it belongs to, and each target keeps its own verdict, limits and report.

use crate::common::cargo::{generate_lockfile, write_workspace};
use crate::common::{Sample, fixture, target, write};
use serde_json::Value;
use std::fs;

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
pub(crate) fn workspace(config: &str, crates: &[(&str, &str)]) -> Sample {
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

/// `wide`'s four cases can only end once all four run at once, so they need every thread of the
/// run, the one that `narrow`'s case had included.
#[test]
fn a_targets_cases_run_on_every_slot_that_another_target_leaves() {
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
}

/// Each of `capped`'s cases holds a mark while it runs and fails if another holds it, so
/// `capped` passes only when it never runs two cases at once, though the run has free slots.
#[test]
fn a_target_never_runs_more_cases_at_once_than_its_threads() {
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

/// `linked`'s build script waits up to 45 seconds for a mark that only `quick`'s case writes, and
/// tells `linked`'s test whether it saw one. So `linked` passes only when `quick`'s case ran while
/// Cargo was still building the group: as soon as Cargo linked `quick`'s tests, before the
/// build ended. Cargo gets as many jobs as the target that builds has threads,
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
            (
                "linked",
                "#[test] fn saw_quick() { assert_eq!(env!(\"SAW_QUICK\"), \"yes\"); }\n",
            ),
        ],
    );
    fs::write(
        sample.dir.path().join("linked/build.rs"),
        r#"fn main() {
    let marks = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../case-marks/quick");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(45);
    while !marks.exists() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let saw = if marks.exists() { "yes" } else { "no" };
    println!("cargo::rustc-env=SAW_QUICK={saw}");
}
"#,
    )
    .expect("build script");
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

/// The first package's cases start while Cargo still builds the second one. Once Cargo ends, the
/// list that its end is judged by goes before the cases that still wait, so the results, a first
/// failure and the second package's cases do not wait until all of them ran.
#[test]
fn a_target_lists_its_programs_before_its_waiting_cases() {
    let cases: String = (0..80)
        .map(|n| {
            format!(
                "#[test] fn case_{n}() {{ marks::mark_and_wait(\"{n}\", 1); \
                 std::thread::sleep(std::time::Duration::from_millis(100)); }}\n"
            )
        })
        .collect();
    let sample = workspace(
        "[share]\ncpu = '4'\n[target.all]\nrunner = 'rust'\npackages = ['first', 'second']\nthreads = 2\n",
        &[("first", &cases), ("second", "#[test] fn second() {}\n")],
    );
    let waits = r#"fn main() {
    let marks = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../case-marks");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(45);
    while !marks.exists() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}
"#;
    fs::write(sample.dir.path().join("second/build.rs"), waits).expect("build script");
    let (doc, exit) = run(&sample, &["all"]);
    let all = target(&doc, "all");
    let log = log(all);
    assert_eq!(exit, 0, "{doc}\n{log}");
    assert_eq!(all["cases"]["passed"], 81, "{doc}");
    let early = log.lines().find_map(|line| {
        let count = line.strip_prefix("native pool: ")?;
        count.strip_suffix(" of the cases started before the target's build ended")
    });
    let early: usize = early.expect(&log).parse().expect("a count");
    assert!(
        early <= 40,
        "{early} of 81 cases went before the list\n{log}"
    );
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
            (
                "linked",
                "#[test] fn saw_both() { assert_eq!(env!(\"SAW_BOTH\"), \"yes\"); }\n",
            ),
        ],
    );
    fs::write(
        sample.dir.path().join("linked/build.rs"),
        r#"fn main() {
    let marks = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../case-marks");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(45);
    let both = || marks.join("quick").exists() && marks.join("other").exists();
    while !both() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    // The cases that left the marks have ended by the time Cargo finishes this crate.
    std::thread::sleep(std::time::Duration::from_millis(500));
    let saw = if both() { "yes" } else { "no" };
    println!("cargo::rustc-env=SAW_BOTH={saw}");
}
"#,
    )
    .expect("build script");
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

/// The cases of `busy` could fill every slot for longer than `docs` may take in all. `docs` comes
/// first in the run's order, so its doctest call gets the next free slot, not one of those cases.
#[test]
fn a_targets_doctests_get_a_slot_while_another_still_has_cases() {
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

/// `quick` is over once its own case is, while `busy` still has many cases waiting, so its report
/// holds only its own time and nothing of it stays for the others.
#[test]
fn a_target_ends_with_its_own_cases_while_another_still_has_some() {
    let busy = sleepers(16, 2);
    let sample = workspace(
        "[rust]\nbuild-once = false\n[share]\ncpu = '4'\n\
         [target.quick]\nrunner = 'rust'\npackages = ['quick']\nthreads = 1\n\
         [target.busy]\nrunner = 'rust'\npackages = ['busy']\n",
        &[("quick", AFTER_ONE), ("busy", busy.as_str())],
    );
    let (doc, exit) = run(&sample, &["quick", "busy"]);
    let (quick, busy) = (target(&doc, "quick"), target(&doc, "busy"));
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(busy["cases"]["passed"], 16, "{doc}");
    let wall = |row: &Value| row["wall_ms"].as_f64().expect("a wall time");
    // Once `quick`'s case ended, `busy` has at least eleven cases of two seconds for four slots.
    assert!(wall(quick) + 4_000.0 <= wall(busy), "{doc}");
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

/// The case of `docs` ends once that of `slow` runs, so `slow` holds a slot when the doctest is due,
/// and holds it until the doctest ran. The doctests must start on the slots that are free, or both
/// wait until their bound.
#[test]
fn doctests_run_while_a_slow_case_of_another_target_holds_a_slot() {
    let sample = workspace(
        "[rust]\nbuild-once = false\n[share]\ncpu = '4'\n\
         [target.docs]\nrunner = 'rust'\npackages = ['docs']\n\
         [target.slow]\nrunner = 'rust'\npackages = ['slow']\n",
        &[
            (
                "docs",
                "/// ```\n/// marks::mark_and_wait(\"doc\", 2);\n/// ```\npub fn documented() {}\n\
                 #[test] fn quick() { marks::wait_for(1); }\n",
            ),
            (
                "slow",
                "#[test] fn slow() { marks::mark_and_wait(\"slow\", 2); }\n",
            ),
        ],
    );
    let (doc, exit) = run(&sample, &["docs", "slow"]);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(doc["cases"]["passed"], 3, "{doc}");
}
