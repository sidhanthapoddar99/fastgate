//! The run owns its test slots. A free one is for every Rust target of the run that has a case
//! waiting, whatever the order in which targets start and end, and the run never uses more slots than
//! its share has threads.

use super::rust_pool::{builds_until, log, own_harness, step_until, workspace};
use crate::common::{Sample, fixture, target, write};
use serde_json::Value;
use std::fs;
use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, Instant};

/// The threads of the run's share.
const MACHINE: usize = 4;

/// A case's seat: one of the share's [`MACHINE`] threads. It fails when every seat is taken, so a run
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
    let four = (0..MACHINE).map(|n| {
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
    let three = 0..MACHINE - 1;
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

/// What `target` of the run that is under way does now, as the queue in `runtime` shows it.
fn state_of(sample: &Sample, runtime: &Path, target: &str) -> Option<String> {
    let home = sample.home.path().join("fastgate");
    let mut command = fixture::command_in(sample.dir.path(), &home, runtime);
    let out = command
        .args(["queue", "--json"])
        .output()
        .expect("fastgate");
    let doc: Value = serde_json::from_slice(&out.stdout).expect("the queue");
    let targets = doc["queue"]["running"][0]["targets"].as_array()?;
    let shown = targets.iter().find(|shown| shown["name"] == target)?;
    shown["state"].as_str().map(str::to_owned)
}

fn judged(child: std::process::Child) -> (Value, i32) {
    let out = child.wait_with_output().expect("the run's report");
    let doc = serde_json::from_slice(&out.stdout).expect("a report");
    (doc, out.status.code().expect("an exit code"))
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

/// `late` has been asked for its cases before `first` starts, and `first` is over before `late`
/// answers. So nobody asked for `first`'s slots while it was there, and `late` still runs its four
/// cases at once, on the whole share. `first` builds with one compiler job, whose memory fits beside
/// the two processes that list `late`'s tests, or its build would wait for them.
#[test]
fn a_target_takes_the_slots_of_one_that_ended_before_it_asked() {
    let config = format!(
        "[machine]\ncpu = '4'\n{}\
         [target.first]\nrunner = 'rust'\npackages = ['first']\nlib = true\nneeds = ['listing']\n\
         env = {{ CARGO_BUILD_JOBS = '1' }}\n\
         [target.late]\nrunner = 'rust'\npackages = ['late']\ntarget-dir = 'target-late'\n",
        step_until("listing", &["case-marks/listing"]),
    );
    let first = moments("b", MACHINE - 1);
    let first = format!("{SEATS}{first}");
    let sample = workspace(&config, &[("first", first.as_str()), ("late", "")]);
    let root = sample.dir.path();
    own_harness(root, "late");
    write(root, "late/tests/cases.rs", LISTS_LATE);

    let (child, runtime) = spawned(&sample, &["run", "first", "late", "--json"]);
    let deadline = Instant::now() + Duration::from_secs(100);
    let over = || state_of(&sample, runtime.path(), "first").as_deref() == Some("passed");
    while !over() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    let over = over();
    // The run ends before the test judges, because `late` waits for this file without a bound.
    write(root, "go", "");
    let (doc, exit) = judged(child);
    assert!(over, "`first` was not over before `late` answered: {doc}");
    assert_eq!(exit, 0, "{doc}\n{}", log(target(&doc, "late")));
    assert_eq!(target(&doc, "late")["cases"]["passed"], 4, "{doc}");
}

/// `first` runs a case on each of three threads, and they end only once `later` runs one, so
/// `later` has its cases listed by then. `later`'s first four cases then need the whole share at
/// once. So it is for two parts of one target, and for two targets that each run a step of their
/// own first. Each builds with one compiler job,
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
        rust("first", &format!("{part}parallel = true\n")),
        rust("later", &format!("{part}{own_folder}"))
    );
    let after_steps = format!(
        "[step.one]\ncommand = ['true']\n[step.two]\ncommand = ['true']\n{}{}",
        rust("first", "needs = ['one']\nparallel = true\n"),
        rust("later", &format!("needs = ['two']\n{own_folder}"))
    );
    for (config, targets) in [
        (parts, &["suite"][..]),
        (after_steps, &["first", "later"][..]),
    ] {
        let sample = workspace(
            &format!("[machine]\ncpu = '4'\n{config}"),
            &[("first", first.as_str()), ("later", later.as_str())],
        );
        let (doc, exit) = run(&sample, targets);
        assert_eq!(exit, 0, "{targets:?}: {doc}");
    }
}

/// `first`'s worker is killed while `later` runs a case. Once its processes are gone, its three
/// threads are `later`'s, whose first four cases need the whole share at once. `later` starts once
/// `first` runs a case on each of them, so none of `later`'s cases starts on one before, and those
/// cases end only with their worker.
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
    let config = format!(
        "[machine]\ncpu = '4'\n{}\
         [target.first]\nrunner = 'rust'\npackages = ['first']\nlib = true\nparallel = true\n\
         [target.later]\nrunner = 'rust'\npackages = ['later']\nlib = true\n\
         target-dir = 'target-later'\nneeds = ['running']\n",
        step_until("running", &["runs-a", "runs-b", "runs-c"]),
    );
    let sample = workspace(&config, &[("first", first), ("later", later.as_str())]);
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

/// Two parts whose packages Cargo builds with one call. The four cases of `later` that end only once
/// all four run need every slot of the run, the one that `first` had included.
#[test]
fn a_part_takes_the_slots_of_one_it_built_with() {
    let later = filling(8);
    let sample = workspace(
        "[machine]\ncpu = '4'\n\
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
    assert_eq!(doc["cases"]["passed"], 13, "{doc}");
}

/// `first`'s source changed while its time did not, so Cargo must build it a second time. It holds no
/// slot while it waits for the lock of such builds, so `later` runs on all of them. After it, the
/// cases of both together never need more than the share's threads.
#[test]
fn a_target_that_waits_to_build_again_holds_no_slot() {
    let source = |note: &str| format!("{SEATS}// {note}\n{}", moments("a", 12));
    let (first, later) = (source("one"), format!("{SEATS}{}", moments("b", 60)));
    let sample = workspace(
        "[machine]\ncpu = '4'\n\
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
    while taken() < MACHINE && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(taken(), MACHINE, "`later` runs on every slot");
    drop(lock);
    let (doc, exit) = judged(child);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(doc["cases"]["passed"], 72, "{doc}");
}

/// A command that can use every thread, and is offered up to `threads`. Every granted seat must be
/// free for the command to take, even as the Rust worker asks for it too.
fn seated(name: &str, threads: usize, seconds: &str, first: &str) -> String {
    let parallel = threads > 1;
    format!(
        "[target.{name}]\nrunner = 'command'\nparallel = {parallel}\ntimeout = '30s'\ncommand = ['sh', '-c', \"\"\"\n\
         {first}\nset -C\n[ $FASTGATE_LEASE_THREADS -ge 1 ] && [ $FASTGATE_LEASE_THREADS -le {threads} ] || exit 1\nmkdir -p seats\nfor seat in 0 1 2 3; do\n  \
         if [ $# -lt $FASTGATE_LEASE_THREADS ] && (: > seats/$seat) 2>/dev/null; then set -- $* seats/$seat; fi\n\
         done\n[ $# = $FASTGATE_LEASE_THREADS ] || exit 1\nsleep {seconds}\nrm $*\n\"\"\", 'sh']\n"
    )
}

/// `wide` waits for the slots of three commands and of the cases of `busy`, which has many more cases
/// than slots. It must still get its slots, and one granted twice fails the seat check.
#[test]
fn a_command_that_waits_for_slots_gets_them_while_a_rust_target_has_cases() {
    let until = |seat: &str| format!("until [ -e {seat} ]; do sleep 0.02; done");
    let config = format!(
        "[machine]\ncpu = '4'\n[target.busy]\nrunner = 'rust'\npackages = ['busy']\n{}{}{}{}",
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
    assert_eq!(target(&doc, "busy")["cases"]["passed"], 61, "{doc}");
}

/// The two cases of `long` hold two of four threads and end only once `wide` ran, and `wide` asks for
/// three. So it starts on the two that stay free, and does not keep them empty for as long as the
/// cases run. `other` needs the step too, so the step runs before both and holds half of the threads.
#[test]
fn a_command_starts_on_the_free_threads_beside_long_cases() {
    let config = format!(
        "[machine]\ncpu = '4'\n{}\
         [target.long]\nrunner = 'rust'\npackages = ['long']\nlib = true\n\
         [target.wide]\nrunner = 'command'\nparallel = true\nneeds = ['running']\n\
         command = ['sh', '-c', 'echo $FASTGATE_LEASE_THREADS > threads; : > case-marks/wide']\n\
         [target.other]\nrunner = 'command'\nneeds = ['running']\ncommand = ['true']\n",
        step_until("running", &["case-marks/a", "case-marks/b"]),
    );
    let long = "#[test] fn a() { marks::mark_and_wait(\"a\", 3); }\n\
                #[test] fn b() { marks::mark_and_wait(\"b\", 3); }\n";
    let sample = workspace(&config, &[("long", long)]);
    let (doc, exit) = run(&sample, &["long", "wide", "other"]);
    assert_eq!(exit, 0, "{doc}");
    let threads = fs::read_to_string(sample.dir.path().join("threads"));
    assert_eq!(threads.expect("what `wide` was told").trim(), "2", "{doc}");
}

/// `wide` has a small part of the work of `other`, as earlier runs say, so beside `other` it waits for
/// one thread. It still gets the three that `other` cannot use. The two cases of `long` hold two
/// of those and end only once `wide` ran, as `other` does. So `wide` starts on the one that is left,
/// which is less than half of what it can use.
#[test]
fn a_small_command_starts_on_one_thread_beside_long_cases() {
    let config = format!(
        "[machine]\ncpu = '4'\n{}\
         [target.long]\nrunner = 'rust'\npackages = ['long']\nlib = true\n\
         [target.wide]\nrunner = 'command'\nparallel = true\nneeds = ['running']\n\
         command = ['sh', '-c', 'echo $FASTGATE_LEASE_THREADS > threads; : > case-marks/wide']\n\
         [target.other]\nrunner = 'command'\nneeds = ['running']\ntimeout = '40s'\n\
         command = ['sh', '-c', 'until [ -e case-marks/wide ]; do sleep 0.02; done']\n",
        step_until("running", &["case-marks/a", "case-marks/b"]),
    );
    let long = "#[test] fn a() { marks::mark_and_wait(\"a\", 3); }\n\
                #[test] fn b() { marks::mark_and_wait(\"b\", 3); }\n";
    let sample = workspace(&config, &[("long", long)]);
    let marks = sample.dir.path().join("case-marks");
    fs::create_dir(&marks).expect("a folder");
    for mark in ["a", "b", "wide"] {
        fs::write(marks.join(mark), "").expect("a mark");
    }
    let targets = ["--no-cache", "long", "wide", "other"];
    let (doc, exit) = run(&sample, &targets);
    assert_eq!(exit, 0, "nobody waits for a mark that is there: {doc}");
    fs::remove_dir_all(&marks).expect("no marks");
    let home = fastgate_store::Home::open(&fastgate_store::Located {
        path: sample.home.path().join("fastgate"),
        source: fastgate_store::Source::Variable,
    });
    let hour = "UPDATE target_run SET wall_ns = 3600000000000 WHERE target = 'other'";
    fastgate_analytics::Store::open(&home.expect("the run's home"))
        .and_then(|mut store| store.batch(|tx| tx.execute(hour, []).map(drop)))
        .expect("`other` took an hour");
    let (doc, exit) = run(&sample, &targets);
    assert_eq!(exit, 0, "{doc}");
    let threads = fs::read_to_string(sample.dir.path().join("threads"));
    assert_eq!(threads.expect("what `wide` was told").trim(), "1", "{doc}");
}

/// The slow case of `atail` ends only once the two cases of `other` ran at once, so on three threads
/// they need both slots it leaves.
#[test]
fn the_cases_of_one_target_run_beside_the_last_slow_case_of_another() {
    let config = format!(
        "[machine]\ncpu = '3'\n{}{}",
        apart("atail", ""),
        apart("other", ""),
    );
    let tail = "#[test] fn quick() {}\n#[test] fn slow() { marks::wait_for(2); }\n";
    let sample = workspace(&config, &[("atail", tail), ("other", BOTH_AT_ONCE)]);
    let (doc, exit) = run(&sample, &["atail", "other"]);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(doc["cases"]["passed"], 4, "{doc}");
}

/// Two cases that end only once both run.
const BOTH_AT_ONCE: &str = "#[test] fn b0() { marks::mark_and_wait(\"b0\", 2); }\n\
                            #[test] fn b1() { marks::mark_and_wait(\"b1\", 2); }\n";

/// A Rust target of the package `name` with a build folder of its own, whose build runs one compiler
/// job, so the run's memory has room for the cases beside it.
fn apart(name: &str, more: &str) -> String {
    format!(
        "[target.{name}]\nrunner = 'rust'\npackages = ['{name}']\nlib = true\n\
         target-dir = 'target-{name}'\nenv = {{ CARGO_BUILD_JOBS = '1' }}\n{more}"
    )
}

/// The four cases of `first` hold every slot until 8 s after `waiter` began to build, which is longer
/// than `waiter` may take in all. So `waiter` has built and no slot is free, and that wait is not a
/// part of its own time. The step holds a slot, so it waits for three of the cases, and the build
/// for the fourth.
#[test]
fn a_target_that_waits_for_a_slot_keeps_its_time_limit() {
    let config = format!(
        "[machine]\ncpu = '4'\n{}{}{}",
        step_until("busy", &["c0", "c1", "c2"]),
        apart("first", ""),
        apart("waiter", "needs = ['busy']\ntimeout = '6s'\n"),
    );
    let long = (0..MACHINE).map(|n| {
        format!(
            "#[test] fn c{n}() {{\n    std::fs::write(\"../c{n}\", \"\").unwrap();\n    \
             while !std::path::Path::new(\"../waiter-builds\").exists() {{\n        \
             std::thread::sleep(std::time::Duration::from_millis(20));\n    }}\n    \
             std::thread::sleep(std::time::Duration::from_secs(8));\n}}\n"
        )
    });
    let long: String = long.collect();
    let crates = [
        ("first", long.as_str()),
        ("waiter", "#[test] fn quick() {}\n"),
    ];
    let sample = workspace(&config, &crates);
    builds_until(sample.dir.path(), "waiter", &["c0", "c1", "c2", "c3"]);
    let (doc, exit) = run(&sample, &["first", "waiter"]);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(doc["cases"]["passed"], 5, "{doc}");
    let wall = target(&doc, "waiter")["wall_ms"].as_f64();
    assert!(wall > Some(8_000.0), "it waited past its limit: {doc}");
}

/// `wide` needs all six threads and waits for three commands that each hold one. Each ends only once
/// both cases of `other` ran at once. So those cases must start on the slots that `wide` cannot use
/// yet, or they all wait until their bound.
#[test]
fn cases_run_on_the_free_slots_while_a_wide_command_waits_for_other_commands() {
    let hold = |name: &str| {
        format!(
            "[target.{name}]\nrunner = 'command'\nparallel = false\ntimeout = '30s'\ncommand = ['sh', '-c', \
             'n=0; until [ -e case-marks/b0 ] && [ -e case-marks/b1 ]; do n=$((n+1)); \
             [ $n -lt 500 ] || exit 1; sleep 0.02; done']\n"
        )
    };
    let config = format!(
        "[machine]\ncpu = '6'\n{}{}{}\
         [target.a4]\nrunner = 'command'\nparallel = true\ncommand = ['true']\n\
         [target.other]\nrunner = 'rust'\npackages = ['other']\nlib = true\n\
         [target.wide]\nrunner = 'command'\nparallel = true\ncommand = ['true']\n",
        hold("a1"),
        hold("a2"),
        hold("a3"),
    );
    let sample = workspace(&config, &[("other", BOTH_AT_ONCE)]);
    let (doc, exit) = run(&sample, &["a1", "a2", "a3", "a4", "other", "wide"]);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(doc["cases"]["passed"], 7, "{doc}");
    assert_eq!(
        target(&doc, "wide")["in_run_queue_reason"],
        "threads",
        "{doc}"
    );
}
