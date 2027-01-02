//! The Rust checks of a run share one pool of test slots: each case takes a slot from the run,
//! whatever check it belongs to, and each check keeps its own verdict, limits and report.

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
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(300);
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

/// The file of the boundary `rust`, which holds the whole project and has these groups of tests, one
/// on each line, such as `wide: { packages: [wide] }`. It has no other check.
pub(crate) fn boundary(groups: &str) -> String {
    let groups: String = groups.lines().map(|group| format!("  {group}\n")).collect();
    format!(
        "language: rust\npaths: ['**']\nlint: false\nformat: false\ntypecheck: false\ntest:\n{groups}"
    )
}

/// A workspace of the named crates with their test sources, each depending on `marks`, and the
/// `groups` of [`boundary`].
pub(crate) fn workspace(groups: &str, crates: &[(&str, &str)]) -> Sample {
    workspace_of(&[("boundaries/rust.yaml", &boundary(groups))], crates)
}

/// [`workspace`] with these files as its config.
pub(crate) fn workspace_of(config: &[(&str, &str)], crates: &[(&str, &str)]) -> Sample {
    let sample = Sample::with_config(config);
    let root = sample.dir.path();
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
    let script = format!(
        "fn main() {{\n    std::fs::write(\"../{package}-builds\", \"\").unwrap();\n    \
         let there = |name: &&str| std::path::Path::new(\"..\").join(name).exists();\n    \
         for _ in 0..3000 {{\n        if {files:?}.iter().all(there) {{ return; }}\n        \
         std::thread::sleep(std::time::Duration::from_millis(20));\n    }}\n    \
         panic!(\"the cases it waits for never started\");\n}}\n"
    );
    write(root, &format!("{package}/build.rs"), &script);
}

/// Says that the crate `name` has a test program `cases` with a harness of its own.
pub(super) fn own_harness(root: &Path, name: &str) {
    let manifest = root.join(name).join("Cargo.toml");
    let mut text = fs::read_to_string(&manifest).expect("the manifest");
    text.push_str("[[test]]\nname = 'cases'\nharness = false\n");
    fs::write(&manifest, text).expect("the manifest");
}

/// A recipe that ends once the workspace has every file of `files`, which cases of the run write. It
/// fails without them, so a run whose order is not the one its test needs is red.
pub(super) fn recipe_until(files: &[&str]) -> String {
    let there: Vec<String> = files.iter().map(|file| format!("[ -e {file} ]")).collect();
    format!(
        "run: [sh, -c, 'n=0; until {}; do n=$((n+1)); [ $n -lt 6000 ] || exit 1; sleep 0.05; done']\n\
         reuse: false\n",
        there.join(" && ")
    )
}

fn run(sample: &Sample, checks: &[&str]) -> (Value, i32) {
    let args: Vec<&str> = ["run", "--only", "tests"]
        .into_iter()
        .chain(checks.iter().copied())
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
    fs::read_to_string(row["log"].as_str().expect("a log")).expect("the check's log")
}

/// `wide`'s four cases can only end once all four run at once, so they need every thread of the
/// run, the one that `narrow`'s case had included.
#[test]
fn the_cases_of_a_check_run_on_every_slot_that_another_leaves() {
    let sample = workspace(
        "wide: { packages: [wide] }\nnarrow: { packages: [narrow], parallel: false }\n",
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
    sample.machine("cpu=4");
    let (doc, exit) = run(&sample, &["rust.wide", "rust.narrow"]);
    assert_eq!(exit, 0, "{doc}");
    let (wide, narrow) = (target(&doc, "rust.wide"), target(&doc, "rust.narrow"));
    assert_eq!(wide["status"], "passed", "{doc}");
    assert_eq!(narrow["status"], "passed", "{doc}");
    // Each check's report holds only its own cases.
    assert_eq!(wide["cases"]["passed"], 4, "{doc}");
    assert_eq!(wide["cases"]["selected"], 4, "{doc}");
    assert_eq!(narrow["cases"]["passed"], 1, "{doc}");
    assert_eq!(narrow["cases"]["selected"], 1, "{doc}");
}

/// Each of `capped`'s cases holds a mark while it runs and fails if another holds it, so
/// `capped` passes only when it never runs two cases at once, though the run has free slots.
#[test]
fn a_check_never_runs_more_cases_at_once_than_its_threads() {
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
        "capped: { packages: [capped], parallel: false }\nspare: { packages: [spare] }\n",
        &[
            ("capped", capped.as_str()),
            ("spare", "#[test] fn spare() {}\n"),
        ],
    );
    sample.machine("cpu=4");
    let (doc, exit) = run(&sample, &["rust.capped", "rust.spare"]);
    let (capped, spare) = (target(&doc, "rust.capped"), target(&doc, "rust.spare"));
    assert_eq!(exit, 0, "{doc}\n{}", log(capped));
    assert_eq!(capped["cases"]["passed"], 4, "{doc}");
    assert_eq!(spare["cases"]["passed"], 1, "{doc}");
}

/// A case of `slow` reaches its time cap. `quick`'s cases, which may run on `slow`'s slot once
/// `slow` is done, are judged against `quick`'s own limits and pass.
#[test]
fn a_timeout_in_one_check_leaves_the_cases_of_the_other_running() {
    let sample = workspace(
        "quick: { packages: [quick], case-limit: 30s }\n\
         slow: { packages: [slow], parallel: false, case-limit: 1s }\n",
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
    sample.machine("cpu=2");
    let (doc, exit) = run(&sample, &["rust.quick", "rust.slow"]);
    assert_ne!(exit, 0, "{doc}");
    let (quick, slow) = (target(&doc, "rust.quick"), target(&doc, "rust.slow"));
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

/// Any case may call Cargo itself, and every case of the run may do so at once. So a case is told its
/// check's even part of the run's threads, and that of a run's only check is told all of them.
#[test]
fn a_case_is_told_its_checks_part_of_the_runs_threads() {
    let case = r#"#[test] fn told() {
    let of = |name| std::env::var(name).unwrap();
    let said = format!("{} {}", of("CARGO_BUILD_JOBS"), of("RUST_TEST_THREADS"));
    std::fs::write(concat!("../told-", env!("CARGO_PKG_NAME")), said).unwrap();
}
"#;
    let sample = workspace(
        "one: { packages: [one] }\ntwo: { packages: [two] }\n",
        &[("one", case), ("two", case)],
    );
    sample.machine("cpu=4");
    let told = |name: &str| {
        let file = sample.dir.path().join(format!("told-{name}"));
        fs::read_to_string(file).expect("the case ran")
    };
    let (doc, exit) = run(&sample, &["rust.one", "rust.two"]);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!((told("one"), told("two")), ("2 2".into(), "2 2".into()));
    let (doc, exit) = run(&sample, &["rust.one", "--no-cache"]);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(told("one"), "4 4");
}

/// `slow`'s build script gives Cargo three seconds to link `quick`'s tests, and then tells `slow`'s
/// test whether `quick`'s case ran. No case of a check starts before its build ended: a case may
/// call Cargo itself, and it would wait for that build's lock with its own time running.
#[test]
fn the_cases_of_a_check_start_once_its_build_has_ended() {
    let sample = workspace(
        "all: { packages: [quick, slow] }\n",
        &[
            (
                "quick",
                "#[test] fn quick() { marks::mark_and_wait(\"quick\", 1); }\n",
            ),
            (
                "slow",
                "#[test] fn alone() { assert_eq!(env!(\"SAW_QUICK\"), \"no\"); }\n",
            ),
        ],
    );
    sample.machine("cpu=4");
    fs::write(
        sample.dir.path().join("slow/build.rs"),
        r#"fn main() {
    let marks = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../case-marks/quick");
    std::thread::sleep(std::time::Duration::from_secs(3));
    let saw = if marks.exists() { "yes" } else { "no" };
    println!("cargo::rustc-env=SAW_QUICK={saw}");
}
"#,
    )
    .expect("build script");
    let (doc, exit) = run(&sample, &["rust.all"]);
    let all = target(&doc, "rust.all");
    assert_eq!(exit, 0, "{doc}\n{}", log(all));
    assert_eq!(all["cases"]["passed"], 2, "{doc}");
}

/// `count` cases that each leave a mark as they start. At most two wait until the doctest has run,
/// leaving two of the four slots free so `docs` can always run `quick` and reach half of its width
/// (two slots) for its doctests. Every case then sleeps for a second.
fn sleepers(count: usize) -> String {
    let rest = r#"fn rest() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let marks = root.join("case-marks");
    let waiters = root.join("doc-waiters");
    std::fs::create_dir_all(&waiters).unwrap();
    let waits = (0..2).any(|n| std::fs::File::create_new(waiters.join(format!("{n}"))).is_ok());
    let mut looks = 0;
    while waits && !marks.join("doc").exists() {
        assert!(looks < 3000, "the doctest got no slot");
        looks += 1;
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    std::thread::sleep(std::time::Duration::from_secs(1));
}
"#;
    let cases = (0..count).map(|n| {
        format!("#[test] fn sleep_{n}() {{ marks::mark_and_wait(\"sleep-{n}\", 1); rest(); }}\n")
    });
    rest.to_owned() + &cases.collect::<String>()
}

/// A case that ends once another check's case has started, so the other check has built and
/// still has cases waiting when this one is done.
const AFTER_ONE: &str = "#[test] fn quick() { marks::wait_for(1); }\n";

/// The cases of `busy` wait for every slot. Room is kept for the doctest of `docs`, so it runs before
/// all of them are through, and `docs` is over once its own cases are. Its report holds only its own
/// time, and nothing of it stays for the others. The tests of the run's table hold which of two asks
/// gets the next free slot.
#[test]
fn a_check_gets_a_slot_for_its_doctests_and_ends_while_another_still_has_cases() {
    let busy = sleepers(16);
    let docs = "/// ```\n/// marks::mark_and_wait(\"doc\", 1);\n/// ```\npub fn f() {}\n";
    let sample = workspace(
        "docs: { packages: [docs] }\nbusy: { packages: [busy] }\n",
        &[
            ("docs", &(docs.to_owned() + AFTER_ONE)),
            ("busy", busy.as_str()),
        ],
    );
    sample.machine("cpu=4");
    let (doc, exit) = run(&sample, &["rust.docs", "rust.busy"]);
    let (docs, busy) = (target(&doc, "rust.docs"), target(&doc, "rust.busy"));
    assert_eq!(exit, 0, "{doc}\n{}", log(docs));
    assert_eq!(docs["cases"]["passed"], 2, "a case and a doctest: {doc}");
    assert_eq!(busy["cases"]["passed"], 16, "{doc}");
    let marked = |name: &str| {
        let mark = sample.dir.path().join("case-marks").join(name);
        fs::metadata(mark).and_then(|mark| mark.modified()).unwrap()
    };
    let last = (0..16).map(|n| marked(&format!("sleep-{n}"))).max();
    assert!(Some(marked("doc")) < last, "after the last case: {doc}");
    let wall = |row: &Value| row["wall_ms"].as_f64().expect("a wall time");
    // Twelve cases still had their second to sleep on four slots when the doctest ran.
    assert!(wall(docs) + 1_000.0 <= wall(busy), "{doc}");
}

/// The checks of the run, in the order their workers started.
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

/// With two threads the shortest check runs in the second wave. Compare with the
/// recorded wall times because even two identical cases can have different build times.
#[test]
fn the_check_with_the_longest_test_starts_first_once_its_time_is_known() {
    let quick = "#[test] fn quick() {}\n";
    let long = "#[test] fn long() { std::thread::sleep(std::time::Duration::from_secs(1)); }\n";
    let sample = workspace(
        "a: { packages: [a] }\nb: { packages: [b] }\nz: { packages: [z] }\n",
        &[("a", quick), ("b", quick), ("z", long)],
    );
    sample.machine("cpu=2");
    let checks = ["rust.a", "rust.b", "rust.z"];
    let (first, exit) = run(&sample, &checks);
    assert_eq!(exit, 0, "{first}");
    assert_eq!(started(&first).last(), Some(&"rust.z"), "{first}");
    let (second, exit) = run(&sample, &checks);
    assert_eq!(exit, 0, "{second}");
    let mut by_time = checks;
    by_time.sort_by(|a, b| {
        let wall = |name| target(&first, name)["wall_ms"].as_f64().unwrap();
        wall(b).total_cmp(&wall(a))
    });
    let actual = started(&second);
    assert_eq!(actual.len(), checks.len(), "{second}");
    assert_eq!(actual.last(), by_time.last(), "{first}\n{second}");
}

/// The case of `docs` ends once that of `slow` runs, so `slow` holds a slot when the doctest is due,
/// and holds it until the doctest ran. The doctests must start on the slots that are free, or both
/// wait until their bound.
#[test]
fn doctests_run_while_a_slow_case_of_another_check_holds_a_slot() {
    let sample = workspace(
        "docs: { packages: [docs] }\nslow: { packages: [slow] }\n",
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
    sample.machine("cpu=4");
    let (doc, exit) = run(&sample, &["rust.docs", "rust.slow"]);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(doc["cases"]["passed"], 3, "{doc}");
}
