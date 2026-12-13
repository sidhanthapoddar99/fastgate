//! A run's Rust targets share one pool of test slots: a target whose cases are done lends its
//! slots to another that still has cases waiting, and each target keeps its own verdict, limits
//! and report.

use crate::common::{Sample, code, fixture, stdout};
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
pub(super) fn workspace(config: &str, crates: &[(&str, &str)]) -> Sample {
    let sample = Sample::new();
    let root = sample.dir.path();
    fs::write(root.join("fastgate.toml"), config).expect("config");
    let members: Vec<String> = ["marks"]
        .iter()
        .chain(crates.iter().map(|(name, _)| name))
        .map(|name| format!("'{name}'"))
        .collect();
    fs::write(
        root.join("Cargo.toml"),
        format!(
            "[workspace]\nresolver = '3'\nmembers = [{}]\n",
            members.join(", ")
        ),
    )
    .expect("workspace");
    let mut all = vec![("marks", "", MARKS.to_owned())];
    for (name, source) in crates {
        all.push((
            name,
            "[dependencies]\nmarks = { path = '../marks' }\n",
            (*source).to_owned(),
        ));
    }
    for (name, extra, source) in all {
        let folder = root.join(name);
        fs::create_dir_all(folder.join("src")).expect("crate folder");
        fs::write(
            folder.join("Cargo.toml"),
            format!("[package]\nname = '{name}'\nversion = '0.1.0'\nedition = '2024'\n{extra}"),
        )
        .expect("crate manifest");
        fs::write(folder.join("src/lib.rs"), source).expect("crate source");
    }
    let lock = std::process::Command::new("cargo")
        .args(["generate-lockfile", "--offline"])
        .current_dir(root)
        .output()
        .expect("cargo");
    assert!(lock.status.success(), "{lock:?}");
    sample
}

fn run(sample: &Sample, targets: &[&str]) -> (Value, i32) {
    let args: Vec<&str> = ["run"]
        .into_iter()
        .chain(targets.iter().copied())
        .chain(["--json", "--no-fail-fast"])
        .collect();
    let out = fixture::run(
        sample.dir.path(),
        &sample.home.path().join("fastgate"),
        &args,
        &[],
    );
    let doc =
        serde_json::from_slice(&out.stdout).unwrap_or_else(|err| panic!("{err}: {}", stdout(&out)));
    (doc, code(&out))
}

pub(super) fn target<'a>(doc: &'a Value, name: &str) -> &'a Value {
    doc["targets"]
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["name"] == name))
        .unwrap_or_else(|| panic!("no row for {name}: {doc}"))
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
        wide_log.contains("of the cases ran on slots other targets of the run lent"),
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
         [target.quick]\nrunner = 'rust'\npackages = ['quick']\n\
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
    assert_eq!(slow["status"], "failed", "{doc}");
    assert_eq!(slow["cases"]["failed"], 1, "{doc}");
    assert_eq!(slow["cases"]["selected"], 1, "{doc}");
    assert!(
        log(slow).contains("the test process reached its time cap"),
        "{doc}"
    );
}

/// `linked`'s build script waits up to 45 seconds for a mark that only `quick`'s case writes, and
/// tells `linked`'s test whether it saw one. So `linked` passes only when `quick`'s case ran while
/// Cargo was still building the group: as soon as Cargo linked `quick`'s tests, on a slot the run
/// lent, before the build ended. Cargo gets as many jobs as the target that builds has threads,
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
/// leave once its own case is done, not stay to lend while `capped` works through its queue.
#[test]
fn a_finished_target_does_not_stay_for_a_target_that_cannot_borrow() {
    let capped = sleepers(4, 2);
    let sample = workspace(
        "[rust]\nbuild-once = false\n[share]\ncpu = '4'\n\
         [target.quick]\nrunner = 'rust'\npackages = ['quick']\n\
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
/// run the rest of its queue one case at a time. `quick`'s build script waits for `busy`'s first
/// case, so `busy` has its cases listed and waiting before `quick`'s own case can end.
#[test]
fn a_target_at_its_thread_cap_keeps_the_lent_slot_it_runs_on() {
    let busy = sleepers(16, 1);
    let sample = workspace(
        "[share]\ncpu = '2'\n\
         [target.quick]\nrunner = 'rust'\npackages = ['quick']\nthreads = 2\n\
         [target.busy]\nrunner = 'rust'\npackages = ['busy']\nthreads = 2\n",
        &[
            (
                "quick",
                "#[test] fn quick() { std::thread::sleep(std::time::Duration::from_secs(2)); }\n",
            ),
            ("busy", busy.as_str()),
        ],
    );
    fs::write(
        sample.dir.path().join("quick/build.rs"),
        r#"fn main() {
    let marks = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../case-marks");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(45);
    while !marks.join("sleep-0").exists() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}
"#,
    )
    .expect("build script");
    let (doc, exit) = run(&sample, &["quick", "busy"]);
    let (quick, busy) = (target(&doc, "quick"), target(&doc, "busy"));
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(busy["cases"]["passed"], 16, "{doc}");
    let (quick_log, busy_log) = (log(quick), log(busy));
    // `busy` has over ten seconds of cases left for its two slots when `quick`'s case ends.
    let lent = lingered(&quick_log).unwrap_or(0.0);
    assert!(
        lent >= 3.0,
        "quick lent for {lent} s: {quick_log}\n{busy_log}"
    );
}

/// `quick` ends long before `busy` and lends its slot while `busy` still has cases waiting. That
/// time is the run's, not `quick`'s, so `quick`'s report leaves it out.
#[test]
fn a_targets_report_leaves_out_the_time_it_lends_its_slots_after_its_cases() {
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
    let quick_log = log(quick);
    let lent = lingered(&quick_log).unwrap_or_else(|| panic!("quick lent nothing: {quick_log}"));
    assert!(lent >= 2.0, "{quick_log}");
    let wall = quick["wall_ms"]
        .as_f64()
        .unwrap_or_else(|| panic!("no wall: {doc}"));
    assert!(
        wall < lent * 1000.0,
        "wall {wall} ms holds the {lent} s lent: {doc}"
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

/// With more targets than threads, some start only when others have ended. The longest test of the
/// run is in the last target by name, so from the second run on that target starts first.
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
    assert_eq!(started(&second).last(), Some(&"b"), "{second}");
}
