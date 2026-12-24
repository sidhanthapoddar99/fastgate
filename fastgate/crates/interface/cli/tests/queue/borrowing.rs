//! A run or a gate that is alone borrows the threads the reserve keeps free, and other runs get
//! their part before it ends. Sixteen fixture CPUs, four of them kept free, and targets of one
//! thread that each wait for a file, so the number that run is the width in use.

use super::{Bg, held::hold_script, launched, sample};
use crate::common::cargo::{generate_lockfile, write_workspace};
use crate::common::{FIXED_QUEUE as FIXED, Sample, commit, stderr, stdout};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const PATIENCE: Duration = Duration::from_secs(20);

struct Machine {
    sample: Sample,
    /// The files the targets write and wait for, outside the checkout.
    signs: tempfile::TempDir,
    /// The memory of a first run and of each of its threads, and the cores that its looks find busy,
    /// where a test sets them.
    env: Vec<(&'static str, &'static str)>,
}

impl Machine {
    fn new(idle_cores: &str) -> Self {
        let sample = sample();
        let global = sample.home.path().join("fastgate/fastgate.toml");
        let machine = format!("cpu = \"4\"\nidle-cores = \"{idle_cores}\"");
        let text = std::fs::read_to_string(&global).unwrap();
        std::fs::write(&global, text.replace("cpu = \"0\"", &machine)).unwrap();
        let signs = tempfile::tempdir().unwrap();
        Self {
            sample,
            signs,
            env: Vec::new(),
        }
    }

    /// All the runs of the machine share 21 GiB. One of 14 cases that use no core has 11 of them and
    /// borrows 4.5 more.
    fn shares_21_gib(&mut self) {
        let global = self.sample.home.path().join("fastgate/fastgate.toml");
        let text = std::fs::read_to_string(&global).unwrap();
        let text = text.replace("memory = \"0%\"", "memory = \"107GiB\"");
        std::fs::write(&global, text).unwrap();
        self.env = vec![
            ("FG_TEST_COLD_MEMORY_MIB", "1024"),
            ("FG_TEST_THREAD_MEMORY_MIB", "1024"),
            ("FG_TEST_BUSY_CORES", "0.5 0.5"),
        ];
    }

    fn sign(&self, name: &str) -> PathBuf {
        self.signs.path().join(name)
    }

    fn project(&self, text: &str) {
        let config = self.sample.dir.path().join("fastgate.toml");
        crate::common::write_project(config, text).unwrap();
    }

    /// A target for each name, with these further keys.
    fn targets(&self, names: &[String], more: &str) -> String {
        let target = |name: &String| {
            let sign = self.sign(name);
            let sign = sign.display();
            format!(
                "[target.{name}]\nrunner = \"command\"\nparallel = false\ntimeout = \"60s\"\n{more}\
                 command = [\"sh\", \"-ec\", \"touch {sign}.on; \
                 until [ -e {sign}.end ]; do sleep 0.02; done\"]\n"
            )
        };
        names.iter().map(target).collect()
    }

    /// The Rust targets of these names, each with a case for each of its own names, which waits as
    /// those targets do, and with these further keys.
    fn rust_targets(&self, targets: &[(&str, &[String])], more: &str) {
        let case = |name: &String| {
            let sign = self.sign(name);
            format!("#[test]\nfn {name}() {{ wait({:?}); }}\n", sign.display())
        };
        let source = |names: &[String]| {
            let cases: String = names.iter().map(case).collect();
            format!(
                "#![cfg(test)]\nfn wait(sign: &str) {{\n\
                 std::fs::write(format!(\"{{sign}}.on\"), std::process::id().to_string()).unwrap();\n\
                 while !std::path::Path::new(&format!(\"{{sign}}.end\")).exists() {{\n\
                 std::thread::sleep(std::time::Duration::from_millis(20));\n}}\n}}\n{cases}"
            )
        };
        let sources: Vec<_> = targets.iter().map(|(_, names)| source(names)).collect();
        let named = targets.iter().zip(&sources);
        let crates: Vec<_> = named
            .map(|((name, _), text)| (*name, "", &**text))
            .collect();
        let root = self.sample.dir.path();
        write_workspace(root, &crates);
        generate_lockfile(root);
        let target = |(name, _): &(&str, &[String])| {
            format!(
                "[target.{name}]\nrunner = \"rust\"\npackages = [\"{name}\"]\ntimeout = \"60s\"\n{more}"
            )
        };
        self.project(&targets.iter().map(target).collect::<String>());
    }

    /// Leaves in every history what a stop at the cap leaves there after the run had borrowed.
    fn stopped_on_loan(&self) {
        let queue = self.sample.home.path().join("fastgate/queue");
        let mut folders = vec![queue];
        let mut marked = 0;
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    folders.push(path);
                } else if path.components().any(|part| part.as_os_str() == "peaks")
                    && let Ok(text) = std::fs::read_to_string(&path)
                    && let Ok(mut peaks) = serde_json::from_str::<serde_json::Value>(&text)
                {
                    peaks["stopped_on_loan"] = true.into();
                    std::fs::write(&path, peaks.to_string()).unwrap();
                    marked += 1;
                }
            }
        }
        assert!(marked > 0, "no history to mark");
    }

    fn start(&self, args: &[&str]) -> Child {
        let mut command = self.sample.kept_command();
        command.env(FIXED.0, FIXED.1).args(args);
        command.envs(self.env.iter().copied());
        command.stdout(Stdio::piped()).stderr(Stdio::piped());
        command.spawn().unwrap()
    }

    /// How many of the targets run at once, when as many as may did.
    fn at_once(&self, names: &[String], expected: usize) -> usize {
        let on = || {
            let on = |name: &&String| self.sign(&format!("{name}.on")).exists();
            names.iter().filter(on).count()
        };
        let limit = Instant::now() + PATIENCE;
        while on() < expected && Instant::now() < limit {
            std::thread::sleep(Duration::from_millis(10));
        }
        // One more would start now, if the run were wider.
        std::thread::sleep(Duration::from_millis(300));
        on()
    }

    fn end(&self, names: &[String]) {
        for name in names {
            std::fs::write(self.sign(&format!("{name}.end")), "").unwrap();
        }
    }

    /// Another run, which holds `threads` until this is dropped.
    fn holds(&self, run: &str, threads: &str) -> Bg {
        let script = hold_script();
        let args = ["queue", "exec", "--run", run, "--threads", threads];
        let work = ["--memory", "64MiB", "--", "/bin/bash", "-c", &script];
        Bg::held(&self.sample, &[&args[..], &work].concat(), &[FIXED])
    }

    /// Another run, which waits for threads when this returns.
    fn peer(&self, script: &str) -> Bg {
        self.waits(("1-16", "64MiB"), script)
    }

    /// Another run, which waits for `threads` or `memory` when this returns.
    fn waits(&self, (threads, memory): (&str, &str), script: &str) -> Bg {
        let args = ["queue", "exec", "--run", "peer", "--threads", threads];
        let work = ["--memory", memory, "--", "sh", "-c", script];
        let args = [&args[..], &work].concat();
        let peer = Bg::spawn(&self.sample, &args, &[FIXED], Stdio::null(), None);
        let limit = Instant::now() + PATIENCE;
        while self.sample.queue_entries("tickets").count() == 0 && Instant::now() < limit {
            std::thread::sleep(Duration::from_millis(10));
        }
        peer
    }

    /// Waits until the run has seen the one that waits and gave way to it. From then on no case of
    /// its own takes a thread that comes free; before, it cannot know that somebody waits.
    fn gives_way(&self) {
        let gave_way = |entry: std::fs::DirEntry| {
            let text = std::fs::read_to_string(entry.path()).unwrap_or_default();
            let record = serde_json::from_str::<serde_json::Value>(&text).unwrap_or_default();
            record["gave_way"] == true
        };
        let limit = Instant::now() + PATIENCE;
        while !self.sample.queue_entries("leases").any(gave_way) {
            assert!(Instant::now() < limit, "the run never gave way");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

fn names(first: char) -> Vec<String> {
    (1..=14).map(|at| format!("{first}{at}")).collect()
}

fn passed(run: Child) {
    let output = run.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{} {}",
        stdout(&output),
        stderr(&output)
    );
}

#[test]
fn a_lone_run_borrows_the_reserve_and_lets_another_run_in_before_it_ends() {
    if crate::common::guard_off() {
        return;
    }
    let tests = names('t');
    for (idle_cores, width) in [("keep", 12), ("lend", 14)] {
        let machine = Machine::new(idle_cores);
        machine.project(&machine.targets(&tests, ""));
        let mut args = vec!["run", "--no-cache", "--json"];
        args.extend(tests.iter().map(String::as_str));
        let run = machine.start(&args);
        assert_eq!(machine.at_once(&tests, width), width, "{idle_cores}");
        if idle_cores == "lend" {
            let mut peer = machine.peer("true");
            machine.end(&tests[..4]);
            assert_eq!(peer.ends(PATIENCE), Some(0), "it ran beside the rest");
        }
        machine.end(&tests);
        passed(run);
    }
}

/// A run of one target has no coordinator. It starts on four threads beside a peer and takes the rest
/// of the twelve once that has ended, with their memory. Then it borrows as far as this memory
/// reaches, and another run starts as soon as the cases on some of its threads ended.
#[test]
fn the_cases_of_one_target_borrow_the_reserve_and_give_it_back() {
    if crate::common::guard_off() {
        return;
    }
    let tests = names('t');
    const FOR_ALL: &[(&str, &str)] = &[("FG_TEST_COLD_MEMORY_MIB", "24576")];
    const BY_THREAD: &[(&str, &str)] = &[
        ("FG_TEST_COLD_MEMORY_MIB", "2048"),
        ("FG_TEST_THREAD_MEMORY_MIB", "1536"),
    ];
    for (idle_cores, memory, width) in [
        ("keep", FOR_ALL, 12),
        ("lend", FOR_ALL, 14),
        ("lend", BY_THREAD, 12),
    ] {
        let mut machine = Machine::new(idle_cores);
        machine.env = memory.to_vec();
        machine.rust_targets(&[("one", &tests)], "");
        let first = machine.holds("first", "8");
        let run = machine.start(&["run", "one", "--no-cache", "--json"]);
        assert_eq!(machine.at_once(&tests, 4), 4, "{idle_cores}, beside a peer");
        drop(first);
        let on = machine.at_once(&tests, width);
        assert_eq!(on, width, "{idle_cores} {memory:?}");
        if width > 12 {
            let mut peer = machine.peer("true");
            machine.end(&tests[..9]);
            assert_eq!(peer.ends(PATIENCE), Some(0), "it ran beside the rest");
        }
        machine.end(&tests);
        passed(run);
    }
}

/// Cases that wait for something use no core. While the run and the machine both leave one of the
/// usual twelve idle, more of them start than the run has threads, but not of a target whose cases
/// may not run side by side.
/// The run has no coordinator with one target and has one with two.
#[test]
fn cases_that_leave_a_core_idle_let_more_of_them_start() {
    if crate::common::guard_off() {
        return;
    }
    const IDLE: Option<&str> = Some("0.5 11");
    let tests = names('t');
    let (one, two) = tests.split_at(7);
    for (busy, targets, threads, width) in [
        (IDLE, &[("one", &tests[..])][..], "", 14),
        (IDLE, &[("one", one), ("two", two)], "", 14),
        (IDLE, &[("one", &tests)], "parallel = false\n", 1),
        (Some("0.5 11.1"), &[("one", &tests)], "", 12),
        (Some("11.1 0.5"), &[("one", one), ("two", two)], "", 12),
        (None, &[("one", &tests)], "", 12),
    ] {
        let mut machine = Machine::new("keep");
        let busy = busy.map(|busy| ("FG_TEST_BUSY_CORES", busy));
        let memory = [("FG_TEST_COLD_MEMORY_MIB", "24576")];
        machine.env = memory.into_iter().chain(busy).collect();
        machine.rust_targets(targets, threads);
        let mut args = vec!["run", "--no-cache", "--json"];
        args.extend(targets.iter().map(|(name, _)| *name));
        let run = machine.start(&args);
        assert_eq!(machine.at_once(&tests, width), width, "{busy:?} {args:?}");
        // Time for three more looks.
        std::thread::sleep(Duration::from_millis(750));
        assert_eq!(machine.at_once(&tests, width), width, "{busy:?} {args:?}");
        machine.end(&tests);
        passed(run);
    }
}

/// The memory of a run is used up before its cases are. While a core is idle it borrows more for each
/// next one: as a run of one target, of two, and as the tests of a gate, which goes on after them.
#[test]
fn cases_that_leave_a_core_idle_start_on_borrowed_memory() {
    if crate::common::guard_off() {
        return;
    }
    let tests = names('t');
    let (one, two) = tests.split_at(7);
    let run: &[&str] = &["run", "--no-cache", "--json"];
    let gate: &[&str] = &["gate", "--test-all", "--no-cache", "--json"];
    let whole: &[&str] = &["gate", "--all", "--no-cache", "--json"];
    let after = "[target.after]\nrunner = \"command\"\nrung = \"check\"\ncommand = [\"true\"]\n\
                 [gate]\nwithout = [\"lint\", \"typecheck\"]\n";
    for (args, targets, more) in [
        (run, &[("one", &tests[..])][..], ""),
        (run, &[("one", one), ("two", two)], ""),
        (whole, &[("one", &tests)], after),
        (gate, &[("one", one), ("two", two)], ""),
    ] {
        let mut machine = Machine::new("keep");
        machine.env = vec![
            ("FG_TEST_COLD_MEMORY_MIB", "1024"),
            ("FG_TEST_THREAD_MEMORY_MIB", "1024"),
            ("FG_TEST_BUSY_CORES", "0.5 0.5"),
        ];
        machine.rust_targets(targets, more);
        commit(machine.sample.dir.path(), "a project");
        let started = machine.start(args);
        assert_eq!(machine.at_once(&tests, 14), 14, "{args:?} {targets:?}");
        machine.end(&tests);
        passed(started);
    }
}

/// The test worker of a gate is killed while its cases hold 15 of the 21 GiB that all runs share, some
/// of them as a loan. The gate goes on with its next rung, and another run has room for its 8 GiB.
#[test]
fn a_gate_takes_back_what_a_killed_test_worker_borrowed() {
    if crate::common::guard_off() {
        return;
    }
    let tests = names('t');
    let mut machine = Machine::new("keep");
    machine.shares_21_gib();
    let after = machine.targets(&["after".to_owned()], "rung = \"check\"\n");
    let gate = "[gate]\nwithout = [\"lint\", \"typecheck\"]\n";
    machine.rust_targets(&[("one", &tests)], &(after + gate));
    commit(machine.sample.dir.path(), "a project");
    let first = machine.holds("first", "1");
    let started = machine.start(&["gate", "--all", "--no-cache", "--json"]);
    assert_eq!(machine.at_once(&tests, 10), 10, "1.5 GiB for each");
    let case = std::fs::read_to_string(machine.sign("t1.on")).unwrap();
    let worker = test_worker(case.parse().unwrap());
    let killed = Command::new("kill").args(["-9", &worker]).status().unwrap();
    assert!(killed.success());
    let after = ["after".to_owned()];
    assert_eq!(machine.at_once(&after, 1), 1, "the gate goes on");
    drop(first);
    let mut peer = machine.waits(("1", "8GiB"), "true");
    assert_eq!(peer.ends(PATIENCE), Some(0), "it ran beside the gate");
    machine.end(&after);
    let out = started.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(3), "the tests are not known");
}

/// The process that started the test case `pid` as a worker of a gate: the closest `fastgate run`
/// above it.
fn test_worker(mut pid: u32) -> String {
    loop {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
        let (_, fields) = stat.rsplit_once(')').unwrap();
        pid = fields.split_whitespace().nth(1).unwrap().parse().unwrap();
        assert!(pid > 1, "no worker above the case");
        let words = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap();
        if words.split(|byte| *byte == 0).any(|word| word == b"run") {
            return pid.to_string();
        }
    }
}

/// All the runs of the machine share 21 GiB, of which a run has 11 and borrows 4.5. Another one that
/// needs 6 has a thread, and starts as soon as enough cases ended, not only when the whole run did.
#[test]
fn borrowed_memory_goes_back_to_a_run_that_waits() {
    if crate::common::guard_off() {
        return;
    }
    let tests = names('t');
    let mut machine = Machine::new("keep");
    machine.shares_21_gib();
    machine.rust_targets(&[("one", &tests)], "");
    let first = machine.holds("first", "1");
    let run = machine.start(&["run", "one", "--no-cache", "--json"]);
    assert_eq!(machine.at_once(&tests, 14), 14);
    let mut peer = machine.waits(("1", "6GiB"), "true");
    drop(first);
    let early = peer.wait_for_exit(Duration::from_millis(500));
    assert!(early.is_none(), "5 GiB are left: {early:?}");
    machine.end(&tests[..9]);
    assert_eq!(peer.ends(PATIENCE), Some(0), "it ran beside the rest");
    machine.end(&tests);
    passed(run);
}

/// One target ends its cases while another still has some that wait. They take none of the threads
/// that come free, because those go to the other run, which starts at once.
#[test]
fn a_target_with_cases_that_wait_leaves_the_threads_of_an_ended_one_to_another_run() {
    if crate::common::guard_off() {
        return;
    }
    let (short, long) = (&names('s')[..8], [names('t'), names('u')].concat());
    let mut machine = Machine::new("lend");
    machine.env = vec![("FG_TEST_COLD_MEMORY_MIB", "24576")];
    machine.rust_targets(&[("short", short), ("long", &long)], "");
    let all = [short, &long].concat();
    let run = machine.start(&["run", "short", "long", "--no-cache", "--json"]);
    assert_eq!(machine.at_once(&all, 16), 16);
    // The target that was built first can have more of the threads.
    let on = |name: &&String| machine.sign(&format!("{name}.on")).exists();
    let running: Vec<String> = long.iter().filter(on).cloned().collect();
    let mut peer = machine.peer("true");
    machine.gives_way();
    machine.end(short);
    machine.end(&running[..running.len().saturating_sub(8)]);
    assert_eq!(
        peer.ends(PATIENCE),
        Some(0),
        "it ran beside the long target"
    );
    machine.end(&all);
    passed(run);
}

/// A run that took its part of the usual twelve late borrowed nothing. Once it needs less it gives the
/// rest back for good, as on a machine that keeps its reserve.
#[test]
fn a_run_gives_back_the_threads_it_took_late_and_needs_no_more() {
    if crate::common::guard_off() {
        return;
    }
    let tests = names('t');
    let machine = Machine::new("lend");
    machine.project(&machine.targets(&tests, ""));
    let (first, _small) = (machine.holds("first", "8"), machine.holds("small", "1"));
    let mut args = vec!["run", "--no-cache", "--json"];
    args.extend(tests.iter().map(String::as_str));
    let mut run = machine.start(&args);
    assert_eq!(machine.at_once(&tests, 3), 3);
    drop(first);
    assert_eq!(machine.at_once(&tests, 11), 11);
    machine.end(&tests[..12]);
    assert_eq!(machine.at_once(&tests[12..], 2), 2);
    let args = ["queue", "exec", "--run", "third", "--threads", "8"];
    let work = ["--memory", "64MiB", "--", "true"];
    let args = [&args[..], &work].concat();
    let mut third = Bg::spawn(&machine.sample, &args, &[FIXED], Stdio::null(), None);
    assert_eq!(third.ends(PATIENCE), Some(0));
    assert!(run.try_wait().unwrap().is_none(), "it ran beside the rest");
    machine.end(&tests);
    passed(run);
}

/// The memory of a run is planned for the threads of its grant and no more. Nothing says yet that
/// more threads fit into it, so a first run stays at twelve. It measures what they used, and the
/// next one borrows, with the same memory as before. Once one was stopped for its memory after it
/// had borrowed, the runs like it never borrow again.
#[test]
fn a_run_borrows_once_it_measured_that_its_memory_holds_more_threads() {
    if crate::common::guard_off() {
        return;
    }
    let tests = names('t');
    let mut machine = Machine::new("lend");
    machine.env = vec![("FG_TEST_THREAD_MEMORY_MIB", "512")];
    let granted = machine.sign("granted");
    machine.project(&machine.targets(&tests, "").replace(
        "touch ",
        &format!(
            "echo $FASTGATE_LEASE_MEMORY >> {}; touch ",
            granted.display()
        ),
    ));
    commit(machine.sample.dir.path(), "a project");
    let mut run = vec!["run", "--no-cache", "--json"];
    run.extend(tests.iter().map(String::as_str));
    for args in [&run[..], &["gate", "--test-all", "--no-cache", "--json"]] {
        let mut memory = Vec::new();
        for width in [12, 14, 12] {
            if memory.len() == 2 {
                machine.stopped_on_loan();
            }
            let started = machine.start(args);
            let on = machine.at_once(&tests, width);
            machine.end(&tests);
            passed(started);
            assert_eq!(on, width, "{} {memory:?}", args[0]);
            let given = std::fs::read_to_string(&granted).unwrap();
            memory.push(given.lines().last().unwrap().to_owned());
            for name in &tests {
                for sign in ["on", "end"] {
                    std::fs::remove_file(machine.sign(&format!("{name}.{sign}"))).unwrap();
                }
            }
        }
        assert_eq!(memory[0], memory[1], "it borrows threads, never memory");
    }
}

/// A target failed, so the run ends its others. What it borrowed comes free as they end, although
/// one of them ignores the signal and runs on for its whole grace.
#[test]
fn a_run_that_stops_early_gives_back_while_its_last_target_runs() {
    if crate::common::guard_off() {
        return;
    }
    let tests = &names('t')[..12];
    let machine = Machine::new("lend");
    let own = |name: &str, script: &str| {
        let sign = machine.sign(name);
        let script = script.replace("{}", &sign.display().to_string());
        format!(
            "[target.{name}]\nrunner = \"command\"\nparallel = false\ntimeout = \"60s\"\n\
             command = [\"sh\", \"-c\", \"{script}\"]\n"
        )
    };
    let red = "until [ -e {}.end ]; do sleep 0.02; done; exit 1";
    let deaf = "trap '' TERM; touch {}.on; while :; do sleep 0.02; done";
    machine.project(&(machine.targets(tests, "") + &own("red", red) + &own("deaf", deaf)));
    let mut args = vec!["run", "--no-cache", "--json", "red", "deaf"];
    args.extend(tests.iter().map(String::as_str));
    let mut run = machine.start(&args);
    let all = [tests, &["deaf".to_owned()]].concat();
    assert_eq!(machine.at_once(&all, 13), 13);
    let mut peer = machine.peer("true");
    machine.end(&["red".to_owned()]);
    let ended = peer.ends(PATIENCE);
    let runs_on = run.try_wait().unwrap().is_none();
    let output = run.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(1), "{}", stdout(&output));
    assert_eq!((ended, runs_on), (Some(0), true));
}

/// Only the tests of a gate borrow. What another run took meanwhile stays with it: the check rung
/// works on the rest, so both together stay within the usual twelve threads.
#[test]
fn a_gate_borrows_for_its_tests_alone_and_leaves_another_run_its_threads() {
    if crate::common::guard_off() {
        return;
    }
    let machine = Machine::new("lend");
    let (lints, tests, checks) = (names('l'), names('t'), names('c'));
    machine.project(&format!(
        "{}{}{}[gate]\nwithout = [\"typecheck\"]\n",
        machine.targets(&lints, "rung = \"lint\"\n"),
        machine.targets(&tests, ""),
        machine.targets(&checks, "rung = \"check\"\n"),
    ));
    commit(machine.sample.dir.path(), "a project");
    let gate = machine.start(&["gate", "--all", "--no-cache", "--json"]);
    let linting = machine.at_once(&lints, 12);
    if linting == 0 {
        passed(gate);
        panic!("no lint unit started");
    }
    assert_eq!(linting, 12, "lint keeps the usual width");
    machine.end(&lints);
    assert_eq!(machine.at_once(&tests, 14), 14, "the tests borrow");

    let (width, end) = (machine.sign("peer.width"), machine.sign("peer.end"));
    let mut peer = machine.peer(&format!(
        "echo $FASTGATE_LEASE_THREADS > {}; until [ -e {} ]; do sleep 0.02; done",
        width.display(),
        end.display()
    ));
    machine.end(&tests[..8]);
    launched(&machine.sample, "peer");
    let peer_has = read_count(&width);
    machine.end(&tests);
    let left = 12 - peer_has;
    let checking = machine.at_once(&checks, 1);
    machine.end(&checks);
    std::fs::write(&end, "").unwrap();
    assert_eq!(peer.ends(PATIENCE), Some(0));
    passed(gate);
    assert!(
        (1..=left).contains(&checking),
        "{checking} beside {peer_has}"
    );
}

fn read_count(file: &Path) -> usize {
    let limit = Instant::now() + PATIENCE;
    loop {
        let text = std::fs::read_to_string(file).unwrap_or_default();
        match text.trim().parse() {
            Ok(count) => return count,
            Err(_) => assert!(Instant::now() < limit, "no count in {text:?}"),
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}
