//! The run owns its test slots. A slot that a finished target leaves, and one that no target took,
//! is free for every Rust target of the run that still runs or starts later, whatever the order,
//! and the run never uses more slots than its share has threads.

use super::rust_pool::{log, workspace};
use crate::common::{Sample, fixture, target, write};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

/// The threads of the run's share.
const SHARE: usize = 4;

/// A case's seat: one of the share's [`SHARE`] threads. It fails when every seat is taken, so a run
/// passes only when it never runs more cases at once than its share has threads.
const SEATS: &str = r#"
struct Seat(std::path::PathBuf);
impl Seat {
    fn take() -> Self {
        let seats = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../seats");
        std::fs::create_dir_all(&seats).unwrap();
        let free = (0..4).map(|seat| seats.join(seat.to_string()));
        let mut mine = free.filter(|seat| std::fs::File::create_new(seat).is_ok());
        Self(mine.next().expect("more cases ran at once than the share has threads"))
    }
}
impl Drop for Seat {
    fn drop(&mut self) {
        std::fs::remove_file(&self.0).unwrap();
    }
}
"#;

/// Four cases that each take a seat and end only once all four run, and `more` that each hold a
/// seat for a moment. The four pass only on every thread of the share.
fn filling(more: usize) -> String {
    let four = (0..SHARE).map(|n| {
        format!(
            "#[test] fn a_{n}() {{ let _seat = Seat::take(); marks::mark_and_wait(\"a-{n}\", 4); }}\n"
        )
    });
    format!("{SEATS}{}{}", four.collect::<String>(), moments("b", more))
}

/// `count` cases that each hold a seat for a moment.
fn moments(name: &str, count: usize) -> String {
    (0..count)
        .map(|n| {
            format!(
                "#[test] fn {name}_{n}() {{ let _seat = Seat::take(); \
                 std::thread::sleep(std::time::Duration::from_millis(150)); }}\n"
            )
        })
        .collect()
}

/// Three cases that end once another target leaves a mark.
fn waiting() -> String {
    let three = 0..SHARE - 1;
    let case = |n| format!("#[test] fn wait_{n}() {{ marks::wait_for(1); }}\n");
    three.map(case).collect()
}

fn spawned(sample: &Sample, args: &[&str]) -> (std::process::Child, tempfile::TempDir) {
    spawned_with(sample, args, &[])
}

/// [`spawned`], with `extra` set in the run's environment as well.
fn spawned_with(
    sample: &Sample,
    args: &[&str],
    extra: &[(&str, &str)],
) -> (std::process::Child, tempfile::TempDir) {
    let home = sample.home.path().join("fastgate");
    let (mut command, runtime) = fixture::command(sample.dir.path(), &home);
    command
        .envs([crate::common::FIXED_QUEUE, crate::common::RUN_MEMORY])
        .envs(extra.iter().copied())
        .args(args)
        .stdout(Stdio::piped());
    (command.spawn().expect("fastgate"), runtime)
}

fn run(sample: &Sample, targets: &[&str]) -> (Value, i32) {
    run_with(sample, targets, &[])
}

/// [`run`], with `extra` set in the run's environment as well.
fn run_with(sample: &Sample, targets: &[&str], extra: &[(&str, &str)]) -> (Value, i32) {
    let mut args = vec!["run", "--json", "--no-fail-fast"];
    args.extend(targets);
    let (child, _runtime) = spawned_with(sample, &args, extra);
    judged(child)
}

fn judged(child: std::process::Child) -> (Value, i32) {
    let out = child.wait_with_output().expect("the run's report");
    let doc = serde_json::from_slice(&out.stdout).expect("a report");
    (doc, out.status.code().expect("an exit code"))
}

/// The first file under `dir` whose name ends with `end`.
fn find(dir: &Path, end: &str) -> Option<PathBuf> {
    let entries = fs::read_dir(dir).ok()?.flatten();
    entries.into_iter().find_map(|entry| {
        let path = entry.path();
        if entry.file_name().to_string_lossy().ends_with(end) {
            return Some(path);
        }
        entry.file_type().ok()?.is_dir().then(|| find(&path, end))?
    })
}

/// A test program with a harness of its own. It leaves a mark when it is asked for its cases, and
/// lists them only once the file `go` is in the workspace, so a test decides when its target asks
/// for slots. Its four cases end only once all four run.
const LISTS_LATE: &str = r##"
use std::io::Write;
fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|arg| arg == "--list") {
        marks::mark_and_wait("listing", 1);
        let go = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../go");
        while !go.exists() {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        if !args.iter().any(|arg| arg == "--ignored") {
            (0..4).for_each(|n| println!("late_{n}: test"));
        }
        return;
    }
    let at = args.iter().position(|arg| arg == "--logfile").unwrap();
    let name = args.last().unwrap();
    marks::mark_and_wait(name, 5);
    let mut log = std::fs::File::create(&args[at + 1]).unwrap();
    write!(log, "\nrunning 1 test\ntest {name} ... ok\n\ntest result: ok. 1 passed; 0 failed; \
        0 ignored; 0 measured; 3 filtered out; finished in 0.00s\n\n").unwrap();
}
"##;

/// Gives the crate `name` a program that its target's build leaves out, so its cases start only once
/// Cargo ended, on its own slots, and never early on another target's. `more` ends its manifest.
fn starts_after_its_build(root: &Path, name: &str, more: &str) {
    let manifest = root.join(name).join("Cargo.toml");
    let mut text = fs::read_to_string(&manifest).expect("the manifest");
    text.push_str(
        "[features]\nprogram = []\n\
         [[bin]]\nname = 'program'\npath = 'src/program.rs'\nrequired-features = ['program']\n",
    );
    text.push_str(more);
    fs::write(&manifest, text).expect("the manifest");
    write(root, &format!("{name}/src/program.rs"), "fn main() {}\n");
}

/// `first` runs a case on each of three threads until `late` is asked for its cases, and has left
/// the run before `late` answers. So nobody asked for its slots while it was there, and `late`,
/// with one thread of its own, still runs its four cases at once. `late` has a program that this
/// build leaves out, so its tests are listed only once Cargo ended, on its own thread and not on
/// one of `first`'s. The targets of these tests have a build folder each, because one that waits
/// for another's build lends its slots meanwhile.
#[test]
fn a_target_takes_the_slots_of_one_that_ended_before_it_asked() {
    let first = waiting();
    let sample = workspace(
        "[share]\ncpu = '4'\n\
         [target.first]\nrunner = 'rust'\npackages = ['first']\nlib = true\n\
         [target.late]\nrunner = 'rust'\npackages = ['late']\ntarget-dir = 'target-late'\n",
        &[("first", first.as_str()), ("late", "")],
    );
    let root = sample.dir.path();
    starts_after_its_build(root, "late", "[[test]]\nname = 'cases'\nharness = false\n");
    write(root, "late/tests/cases.rs", LISTS_LATE);

    let (child, _runtime) = spawned(&sample, &["run", "first", "late", "--json"]);
    // `first` makes this file as it leaves the pool, and lends nothing from then on.
    let deadline = Instant::now() + Duration::from_secs(100);
    while find(sample.home.path(), ".left").is_none() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    write(root, "go", "");
    let (doc, exit) = judged(child);
    assert_eq!(exit, 0, "{doc}\n{}", log(target(&doc, "late")));
    assert_eq!(target(&doc, "late")["cases"]["passed"], 4, "{doc}");
}

/// `first` runs a case on each of three threads, and they end only once `later` runs one, so
/// `later` has its cases listed by then. `later`'s first four cases then need the whole share at
/// once. So it is for two parts of one target, and for two targets that each run a step of their
/// own first. `first` runs its cases on its own threads alone, because one of them on the only
/// thread of `later` would wait for a target that cannot start. Each builds with one compiler job,
/// whose memory fits beside four cases. A build that waits for memory lets no further case start, so
/// a wider build of the target that builds last would keep the last of the four from starting.
#[test]
fn a_part_and_a_target_after_a_step_take_the_slots_another_leaves() {
    let first = waiting();
    let later = filling(8);
    let rust = |name: &str, more: &str| {
        format!(
            "[target.{name}]\nrunner = 'rust'\npackages = ['{name}']\nlib = true\n\
             env = {{ CARGO_BUILD_JOBS = '1' }}\n{more}"
        )
    };
    let part = "selection = 'opt-in'\n";
    let own_folder = "target-dir = 'target-later'\n";
    let parts = format!(
        "[target.suite]\nrunner = 'parts'\nparts = ['first', 'later']\n{}{}",
        rust("first", &format!("{part}threads = 3\n")),
        rust("later", &format!("{part}{own_folder}"))
    );
    let after_steps = format!(
        "[step.one]\ncommand = ['true']\n[step.two]\ncommand = ['true']\n{}{}",
        rust("first", "needs = ['one']\nthreads = 3\n"),
        rust("later", &format!("needs = ['two']\n{own_folder}"))
    );
    for (config, targets) in [
        (parts, &["suite"][..]),
        (after_steps, &["first", "later"][..]),
    ] {
        let sample = workspace(
            &format!("[share]\ncpu = '4'\n{config}"),
            &[("first", first.as_str()), ("later", later.as_str())],
        );
        starts_after_its_build(sample.dir.path(), "first", "");
        let (doc, exit) = run(&sample, targets);
        assert_eq!(exit, 0, "{targets:?}: {doc}");
    }
}

/// `first`'s worker is killed while `later` runs a case. Once its processes are gone, its three
/// threads are `later`'s, whose first four cases need the whole share at once. `later` builds until
/// `first` runs a case on each of them, so none of `later`'s cases starts on one before.
///
/// `first`'s three cases run beside `later`'s build at its full width of four compiler jobs, so the
/// run asks for that memory from its start, 4 × 2 GiB and 3 × 1.5 GiB, and waits for it rather
/// than start with less: with less, the build leaves room for one case and the two wait on each
/// other.
#[test]
fn a_target_takes_the_slots_of_one_whose_worker_was_killed() {
    let first = r#"
fn shown(what: &str, pid: &str) -> String {
    let out = std::process::Command::new("ps").args(["-ww", "-o", what, "-p", pid]).output().unwrap();
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}
fn runs(case: &str) {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    std::fs::write(root.join(format!("runs-{case}")), "").unwrap();
}
#[test]
fn kills_its_worker() {
    runs("a");
    marks::wait_for(1);
    let mut worker = std::process::id().to_string();
    while !shown("args=", &worker).contains("\"role\":\"worker\"") {
        worker = shown("ppid=", &worker);
        assert!(worker.parse::<u32>().unwrap() > 1, "the case runs below no worker");
    }
    std::process::Command::new("kill").args(["-9", &worker]).status().unwrap();
    std::thread::sleep(std::time::Duration::from_secs(60));
}
#[test] fn b() { runs("b"); std::thread::sleep(std::time::Duration::from_secs(60)); }
#[test] fn c() { runs("c"); std::thread::sleep(std::time::Duration::from_secs(60)); }
"#;
    let later = filling(8);
    let sample = workspace(
        "[share]\ncpu = '4'\n\
         [target.first]\nrunner = 'rust'\npackages = ['first']\nlib = true\n\
         [target.later]\nrunner = 'rust'\npackages = ['later']\nlib = true\ntarget-dir = 'target-later'\n",
        &[("first", first), ("later", later.as_str())],
    );
    write(
        sample.dir.path(),
        "later/build.rs",
        r#"fn main() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let runs = || ["a", "b", "c"].iter().all(|case| root.join(format!("runs-{case}")).exists());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while !runs() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}
"#,
    );
    let room = ("FG_TEST_COLD_MEMORY_MIB", "12800");
    let (doc, exit) = run_with(&sample, &["first", "later"], &[room]);
    let memory = doc["admission"]["memory_bytes"].as_u64();
    assert!(
        memory >= Some(12_800 << 20),
        "the run started with less: {doc}"
    );
    assert_eq!(exit, 3, "{doc}");
    assert_eq!(target(&doc, "first")["status"], "not_run", "{doc}");
    assert_eq!(target(&doc, "later")["status"], "passed", "{doc}");
    assert_eq!(target(&doc, "later")["cases"]["passed"], 12, "{doc}");
}

/// Two parts whose packages Cargo builds with one call. `first`'s threads fund that call too, and
/// still go to `later` once no build needs them.
#[test]
fn a_part_takes_the_slots_of_one_it_built_with() {
    let later = format!("{SEATS}{}", moments("b", 40));
    let sample = workspace(
        "[share]\ncpu = '4'\n\
         [target.suite]\nrunner = 'parts'\nparts = ['first', 'later']\n\
         [target.first]\nrunner = 'rust'\npackages = ['first']\nlib = true\nselection = 'opt-in'\n\
         [target.later]\nrunner = 'rust'\npackages = ['later']\nlib = true\nselection = 'opt-in'\n",
        &[
            ("first", "#[test] fn first() {}\n"),
            ("later", later.as_str()),
        ],
    );
    let (doc, exit) = run(&sample, &["suite"]);
    assert_eq!(exit, 0, "{doc}");
    let log = find(sample.home.path(), "later.log").expect("the part's log");
    let log = fs::read_to_string(log).expect("the part's log");
    assert!(log.contains("ran on slots the run lent"), "{log}");
}

/// `first`'s source changed while its time did not, so Cargo must build it a second time, and it
/// lends its slots while it waits for the lock of such builds. It takes them back before its cases
/// run, so its cases and `later`'s together never need more than the share's threads.
#[test]
fn a_target_takes_its_slots_back_after_it_waited_to_build_again() {
    let source = |note: &str| format!("{SEATS}// {note}\n{}", moments("a", 12));
    let (first, later) = (source("one"), format!("{SEATS}{}", moments("b", 60)));
    let sample = workspace(
        "[share]\ncpu = '4'\n\
         [target.first]\nrunner = 'rust'\npackages = ['first']\nlib = true\n\
         [target.later]\nrunner = 'rust'\npackages = ['later']\nlib = true\n\
         target-dir = 'target-later'\n",
        &[("first", first.as_str()), ("later", later.as_str())],
    );
    let root = sample.dir.path();
    let (doc, exit) = run(&sample, &["first"]);
    assert_eq!(exit, 0, "{doc}");
    let path = root.join("first/src/lib.rs");
    let built = fs::metadata(&path).and_then(|data| data.modified());
    fs::write(&path, source("two")).expect("an edit");
    let file = fs::File::options().write(true).open(&path).expect("source");
    file.set_modified(built.expect("a time")).expect("its time");
    let lock = root.join("target/.fastgate-build-guard/retry.lock");
    let lock = fs::File::options().create(true).append(true).open(lock);
    let lock = lock.expect("the lock of second builds");
    lock.lock().expect("the lock");

    let args = ["run", "first", "later", "--json", "--no-fail-fast"];
    let (child, _runtime) = spawned(&sample, &args);
    let deadline = Instant::now() + Duration::from_secs(60);
    let taken = || fs::read_dir(root.join("seats")).map_or(0, Iterator::count);
    while taken() < SHARE && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(taken(), SHARE, "`later` runs on `first`'s slots too");
    drop(lock);
    let (doc, exit) = judged(child);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(doc["cases"]["passed"], 72, "{doc}");
}

/// A run with no Rust target has nobody to lend a slot to.
#[test]
fn a_run_of_commands_makes_no_slots() {
    let sample = workspace(
        "[target.a]\nrunner = 'command'\ncommand = ['true']\n\
         [target.b]\nrunner = 'command'\ncommand = ['true']\n",
        &[("unused", "")],
    );
    let (doc, exit) = run(&sample, &["a", "b"]);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(find(sample.home.path(), ".rust-case-slots"), None);
}

/// A command requests up to `threads` seats. Every granted seat must be
/// free for the command to take, even as the Rust worker tries to borrow it.
fn seated(name: &str, threads: usize, seconds: &str, first: &str) -> String {
    format!(
        "[target.{name}]\nrunner = 'command'\nthreads = {threads}\ntimeout = '30s'\ncommand = ['sh', '-c', \"\"\"\n\
         {first}\nset -C\n[ $FASTGATE_LEASE_THREADS -ge 1 ] && [ $FASTGATE_LEASE_THREADS -le {threads} ] || exit 1\nmkdir -p seats\nfor seat in 0 1 2 3; do\n  \
         if [ $# -lt $FASTGATE_LEASE_THREADS ] && (: > seats/$seat) 2>/dev/null; then set -- $* seats/$seat; fi\n\
         done\n[ $# = $FASTGATE_LEASE_THREADS ] || exit 1\nsleep {seconds}\nrm $*\n\"\"\", 'sh']\n"
    )
}

/// The run funds `wide` as soon as a seat becomes available. Only then can
/// `busy` borrow the remaining seats. A double grant fails the seat check.
#[test]
fn a_target_that_waits_for_threads_gets_them_before_the_run_lends_them() {
    let until = |seat: &str| format!("until [ -e {seat} ]; do sleep 0.02; done");
    let config = format!(
        "[share]\ncpu = '4'\n[target.busy]\nrunner = 'rust'\npackages = ['busy']\n{}{}{}{}",
        seated("a", 1, "0.3", &until("case-marks/busy")),
        seated("b", 1, "0.6", &until("case-marks/busy")),
        seated("c", 1, "0.9", &until("case-marks/busy")),
        seated("wide", 3, "1", "")
    );
    let busy = format!(
        "{SEATS}#[test] fn a() {{ marks::mark_and_wait(\"busy\", 1); }}\n{}",
        moments("b", 60)
    );
    let sample = workspace(&config, &[("busy", busy.as_str())]);
    let (doc, exit) = run(&sample, &["a", "b", "c", "busy", "wide"]);
    assert_eq!(exit, 0, "{doc}");
    let busy_log = log(target(&doc, "busy"));
    assert!(
        busy_log.contains("cases with 1 workers") && busy_log.contains("ran on slots the run lent"),
        "{busy_log}"
    );
}

/// `long` has cases that end only once `third` ran, more than its one slot, so it wants a second
/// slot all along. It starts once `quick` built, so it holds none of `quick`'s slot then, and
/// `quick`'s case ends well after `long` runs its first, when `third` waits. `third` can start only
/// on a thread that comes back to the run, and as a command it lends none of its own. So `quick` must give its thread back to the run, not lend it
/// to `long`, or `third` never starts and `long` waits for it until its cases fail.
#[test]
fn a_finished_target_gives_its_thread_to_a_waiting_target_not_to_a_borrower() {
    let rust = |name: &str, more: &str| {
        format!("[target.{name}]\nrunner = 'rust'\npackages = ['{name}']\nlib = true\n{more}")
    };
    let config = format!(
        "[share]\ncpu = '2'\n\
         [step.built]\ncommand = ['sh', '-c', 'until [ -e case-marks/quick ]; do sleep 0.05; done']\n\
         [step.wanted]\ncommand = ['sh', '-c', 'until [ -e case-marks/long ]; do sleep 0.05; done']\n\
         {}{}[target.third]\nrunner = 'command'\nneeds = ['wanted']\n\
         command = ['sh', '-c', 'touch case-marks/third']\n",
        rust("long", "threads = 2\nneeds = ['built']\n"),
        rust("quick", "threads = 1\ntarget-dir = 'target-quick'\n"),
    );
    let long: String = (0..4)
        .map(|n| format!("#[test] fn waits_{n}() {{ marks::mark_and_wait(\"long\", 3); }}\n"))
        .collect();
    let quick = "#[test] fn done() {\n\
                 marks::mark_and_wait(\"quick\", 2);\n\
                 std::thread::sleep(std::time::Duration::from_secs(3));\n}\n";
    let sample = workspace(&config, &[("long", long.as_str()), ("quick", quick)]);
    let (doc, exit) = run(&sample, &["long", "quick", "third"]);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(doc["cases"]["passed"], 6, "{doc}");
}

/// `atail` has every case claimed while its slow case still runs, and `third` waits for threads all
/// along: on three threads `atail` starts on two, `borrower` on one, and `third`, which
/// needs two, waits. `atail`'s quick case ends
/// first, and its slot is lent while the slow case runs: `borrower` runs its two cases at once only
/// on it, and the slow case ends only once both of them ran. A slot kept for the waiting target
/// would sit idle until the slow case ended, which here is never.
#[test]
fn a_drained_target_lends_its_free_slot_while_its_slow_case_runs() {
    let rust = |name: &str, more: &str| {
        format!(
            "[target.{name}]\nrunner = 'rust'\npackages = ['{name}']\nlib = true\ntarget-dir = 'target-{name}'\n{more}"
        )
    };
    let config = format!(
        "[share]\ncpu = '3'\n{}{}\
         [target.third]\nrunner = 'command'\nthreads = 4\ncommand = ['true']\n",
        rust("atail", "threads = 4\n"),
        rust("borrower", ""),
    );
    let tail = "#[test] fn quick() {}\n#[test] fn slow() { marks::wait_for(2); }\n";
    let borrower = "#[test] fn b0() { marks::mark_and_wait(\"b0\", 2); }\n\
                    #[test] fn b1() { marks::mark_and_wait(\"b1\", 2); }\n";
    let sample = workspace(&config, &[("atail", tail), ("borrower", borrower)]);
    let (doc, exit) = run(&sample, &["atail", "borrower", "third"]);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(doc["cases"]["passed"], 5, "{doc}");
    let started = |name: &str| target(&doc, name)["in_run_queue_reason"].clone();
    assert_eq!(started("atail"), "setup", "{doc}");
    assert_eq!(started("borrower"), "setup", "{doc}");
    assert_eq!(started("third"), "threads", "{doc}");
}

/// Gives `package` a `build.rs` that writes `<package>-builds` in the workspace, then waits until
/// the workspace has every file of `files`, which cases of the run write.
fn builds_until(root: &Path, package: &str, files: &[&str]) {
    let script = format!(
        "fn main() {{\n    std::fs::write(\"../{package}-builds\", \"\").unwrap();\n    \
         let there = |name: &&str| std::path::Path::new(\"..\").join(name).exists();\n    \
         for _ in 0..3000 {{\n        if {files:?}.iter().all(there) {{ return; }}\n        \
         std::thread::sleep(std::time::Duration::from_millis(20));\n    }}\n    \
         panic!(\"the cases it waits for never started\");\n}}\n"
    );
    write(root, &format!("{package}/build.rs"), &script);
}

/// A Rust target with a build folder of its own, whose build runs `jobs` compiler jobs, so the run's
/// memory has room for the cases beside it.
fn apart(name: &str, packages: &str, jobs: u32, more: &str) -> String {
    format!(
        "[target.{name}]\nrunner = 'rust'\npackages = [{packages}]\nlib = true\n\
         target-dir = 'target-{name}'\nenv = {{ CARGO_BUILD_JOBS = '{jobs}' }}\n{more}"
    )
}

/// The step ends once `late` builds, so a target that needs it asks for its turn to build only
/// while another has it. It holds half the run's threads, which that target then starts on.
const LATE_BUILDS: &str = "[step.late]\n\
     command = ['sh', '-c', 'until [ -e late-builds ]; do sleep 0.05; done']\n";

/// `borrower` lends both its slots while it waits for its turn to build, and the two slow cases of
/// `atail` start there while the other package of `atail` still builds. They end only once both
/// cases of `borrower` ran at once. So `borrower` must list and run on the two slots `atail` has
/// free, or they all wait until their bound.
#[test]
fn a_target_whose_own_slots_are_in_use_goes_on_on_the_free_slots_of_another() {
    let config = format!(
        "[share]\ncpu = '4'\n{LATE_BUILDS}{}{}",
        apart("atail", "'atail', 'late'", 2, "threads = 2\n"),
        apart("borrower", "'borrower'", 1, "needs = ['late']\n"),
    );
    let slow = |name: &str| {
        format!(
            "#[test] fn {name}() {{\n    std::fs::write(\"../{name}\", \"\").unwrap();\n    \
             marks::wait_for(2);\n}}\n"
        )
    };
    let slow = slow("slow0") + &slow("slow1");
    let borrower = "#[test] fn b0() { marks::mark_and_wait(\"b0\", 2); }\n\
                    #[test] fn b1() { marks::mark_and_wait(\"b1\", 2); }\n";
    let crates = [
        ("atail", slow.as_str()),
        ("borrower", borrower),
        ("late", "#[test] fn done() {}\n"),
    ];
    let sample = workspace(&config, &crates);
    builds_until(sample.dir.path(), "late", &["slow0", "slow1"]);
    let (doc, exit) = run(&sample, &["atail", "borrower"]);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(doc["cases"]["passed"], 5, "{doc}");
    let ran = log(target(&doc, "borrower"));
    assert!(
        ran.contains("2 of the cases ran on slots"),
        "they ran on slots of its own: {ran}"
    );
    // Its cases can also start in the moment before its build ends. Then they may end, and `atail`
    // give the slots back, before the log counts its workers.
    let before_the_end = ran.contains("2 of the cases started before the target's build ended");
    assert!(
        before_the_end || ran.contains("cases with 0 workers"),
        "a slot of its own was back: {ran}"
    );
}

/// Four threads: both cases of `first` run on the slots that `second` and `waiter` lend while they
/// wait for their turn to build, and both cases of `second`, which builds next, run on the slots of
/// `first`. All four go on for longer after `waiter` began to build than it may take in all. So
/// `waiter` has built and no slot is free, and that wait is not a part of its own time.
#[test]
fn a_target_that_waits_for_a_slot_keeps_its_time_limit() {
    let config = format!(
        "[share]\ncpu = '4'\n{LATE_BUILDS}{}{}{}",
        apart("first", "'first', 'late'", 2, "threads = 2\n"),
        apart("second", "'second'", 1, "needs = ['late']\n"),
        apart(
            "waiter",
            "'waiter'",
            1,
            "needs = ['late']\ntimeout = '10s'\n"
        ),
    );
    let long = |name: &str| {
        format!(
            "#[test] fn {name}() {{\n    std::fs::write(\"../{name}\", \"\").unwrap();\n    \
             while !std::path::Path::new(\"../waiter-builds\").exists() {{\n        \
             std::thread::sleep(std::time::Duration::from_millis(20));\n    }}\n    \
             std::thread::sleep(std::time::Duration::from_secs(12));\n}}\n"
        )
    };
    let (first, second) = (long("c0") + &long("c1"), long("o0") + &long("o1"));
    let crates = [
        ("first", first.as_str()),
        ("late", ""),
        ("second", second.as_str()),
        ("waiter", "#[test] fn quick() {}\n"),
    ];
    let sample = workspace(&config, &crates);
    builds_until(sample.dir.path(), "late", &["c0", "c1"]);
    builds_until(sample.dir.path(), "waiter", &["o0", "o1"]);
    let (doc, exit) = run(&sample, &["first", "second", "waiter"]);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(doc["cases"]["passed"], 5, "{doc}");
    let wall = target(&doc, "waiter")["wall_ms"].as_f64();
    assert!(wall > Some(12_000.0), "it waited past its limit: {doc}");
}

/// Four threads held, two free, and a ready command that needs three to
/// start. `a4` ends at once and leaves its two threads to the run while `borrower` runs on one
/// and each `hold` on one. No ready target can start on two, so the run lends them: `borrower`
/// runs its two cases at once only on a lent slot, and each `hold` ends only once both ran, so
/// without the loan they all wait until their bound. Once they end, the run takes its slots back
/// and `wide` starts.
#[test]
fn free_threads_are_lent_while_the_ready_target_needs_more_than_are_free() {
    let hold = |name: &str| {
        format!(
            "[target.{name}]\nrunner = 'command'\nthreads = 1\ntimeout = '30s'\ncommand = ['sh', '-c', \
             'n=0; until [ -e case-marks/b0 ] && [ -e case-marks/b1 ]; do n=$((n+1)); \
             [ $n -lt 500 ] || exit 1; sleep 0.02; done']\n"
        )
    };
    let config = format!(
        "[share]\ncpu = '6'\n{}{}{}\
         [target.a4]\nrunner = 'command'\nthreads = 2\ncommand = ['true']\n\
         [target.borrower]\nrunner = 'rust'\npackages = ['borrower']\nlib = true\n\
         [target.wide]\nrunner = 'command'\nthreads = 6\ncommand = ['true']\n",
        hold("a1"),
        hold("a2"),
        hold("a3"),
    );
    let borrower = "#[test] fn b0() { marks::mark_and_wait(\"b0\", 2); }\n\
                    #[test] fn b1() { marks::mark_and_wait(\"b1\", 2); }\n";
    let sample = workspace(&config, &[("borrower", borrower)]);
    let (doc, exit) = run(&sample, &["a1", "a2", "a3", "a4", "borrower", "wide"]);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(doc["cases"]["passed"], 7, "{doc}");
    let borrower_log = log(target(&doc, "borrower"));
    assert!(
        borrower_log.contains("ran on slots the run lent"),
        "{borrower_log}"
    );
    assert_eq!(
        target(&doc, "wide")["in_run_queue_reason"],
        "threads",
        "{doc}"
    );
}
