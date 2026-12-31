//! A run or a gate that is alone borrows the threads the reserve keeps free, and other runs get
//! their part before it ends. Sixteen fixture CPUs, four of them kept free, and targets of one
//! thread that each wait for a file, so the number that run is the width in use.

use super::{Bg, GLOBAL, held::hold_script, launched, sample, set_home};
use crate::common::busy::{Running, piped, until_beside};
use crate::common::cargo::{generate_lockfile, write_workspace};
use crate::common::{FIXED_QUEUE as FIXED, Sample, commit, stderr, stdout};
use crate::runners::rust_pool::boundary;
use fastgate_base::test_wait::until;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

/// A gate that starts with its tests.
const TESTS_FIRST: &str = "gate: { without: [lint, typecheck] }\n";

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
        let machine = format!("cpu: '4'\n  idle-cores: {idle_cores}");
        set_home(&sample, &GLOBAL.replace("cpu: '0'", &machine));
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
        let settings = self.sample.home.path().join("fastgate/fastgate.yaml");
        let text = std::fs::read_to_string(settings).unwrap();
        set_home(&self.sample, &text.replace("memory: 0%", "memory: 107GiB"));
        self.env = vec![
            ("FG_TEST_COLD_MEMORY_MIB", "1024"),
            ("FG_TEST_THREAD_MEMORY_MIB", "1024"),
            ("FG_TEST_BUSY_CORES", "0.5 0.5"),
        ];
    }

    fn sign(&self, name: &str) -> PathBuf {
        self.signs.path().join(name)
    }

    /// The project of these commands, as [`Machine::commands`] gives them, in the boundary `app`.
    fn project(&self, commands: &str, settings: &str) {
        let app = format!("paths: ['**']\ncustom:\n{commands}");
        self.sample
            .config(&[("fastgate.yaml", settings), ("boundaries/app.yaml", &app)]);
    }

    /// A command of the type `kind` for each name.
    fn commands(&self, names: &[String], kind: &str) -> String {
        let one = |name: &String| {
            let sign = self.sign(name);
            let sign = sign.display();
            let script = format!("touch {sign}.on; until [ -e {sign}.end ]; do sleep 0.02; done");
            command(name, kind, &script)
        };
        names.iter().map(one).collect()
    }

    /// A project whose boundary `rust` has a group of tests for each of `targets`, with a case for
    /// each of its own names, which waits as those commands do. `more` is what else the boundary
    /// has.
    fn rust_targets(&self, targets: &[(&str, &[String])], more: &str, settings: &str) {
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
        let group = |(name, _): &(&str, &[String])| {
            format!("{name}: {{ packages: [{name}], limit: 600s, case-limit: 600s }}\n")
        };
        let groups: String = targets.iter().map(group).collect();
        let rust = boundary(&groups) + more;
        self.sample
            .config(&[("fastgate.yaml", settings), ("boundaries/rust.yaml", &rust)]);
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

    fn start(&self, args: &[impl AsRef<OsStr>]) -> Running {
        let mut command = self.sample.kept_command();
        command.env(FIXED.0, FIXED.1).args(args);
        command.envs(self.env.iter().copied());
        piped(&mut command)
    }

    /// How many of the targets run at once, when as many as may did.
    fn at_once(&self, run: &mut Child, names: &[String], expected: usize) -> usize {
        let on = || {
            let on = |name: &&String| self.sign(&format!("{name}.on")).exists();
            names.iter().filter(on).count()
        };
        until_beside(run, "the targets to start", || on() >= expected);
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

    /// Another run, which waits for `threads` or `memory` when this returns, or got them and ended.
    fn waits(&self, (threads, memory): (&str, &str), script: &str) -> Bg {
        let args = ["queue", "exec", "--run", "peer", "--threads", threads];
        let work = ["--memory", memory, "--", "sh", "-c", script];
        let args = [&args[..], &work].concat();
        let mut peer = Bg::spawn(&self.sample, &args, &[FIXED], Stdio::null(), None);
        until("the other run to wait", || {
            self.sample.queue_entries("tickets").count() > 0
                || peer.wait_for_exit(Duration::ZERO).is_some()
        });
        peer
    }

    /// Waits until the run has seen the one that waits and gave way to it. From then on no case of
    /// its own takes a thread that comes free; before, it cannot know that somebody waits.
    fn gives_way(&self, run: &mut Child) {
        let gave_way = |entry: std::fs::DirEntry| {
            let text = std::fs::read_to_string(entry.path()).unwrap_or_default();
            let record = serde_json::from_str::<serde_json::Value>(&text).unwrap_or_default();
            record["gave_way"] == true
        };
        until_beside(run, "the run to give way", || {
            self.sample.queue_entries("leases").any(gave_way)
        });
    }
}

fn names(first: char) -> Vec<String> {
    (1..=14).map(|at| format!("{first}{at}")).collect()
}

/// The command `name` of the boundary, which runs `script` on one thread.
fn command(name: &str, kind: &str, script: &str) -> String {
    format!(
        "  {name}:\n    type: {kind}\n    run: [sh, -ec, \"{script}\"]\n    reads: []\n    \
         parallel: false\n    limit: 600s\n"
    )
}

/// The words of a run of the commands `names`.
fn run_of(names: &[String]) -> Vec<String> {
    let words = ["run", "--no-cache", "--json"].map(str::to_owned);
    let names = names.iter().map(|name| format!("app.{name}"));
    words.into_iter().chain(names).collect()
}

fn passed(run: Running) {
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
    let machine = Machine::new("lend");
    machine.project(&machine.commands(&tests, "test"), "");
    let mut run = machine.start(&run_of(&tests));
    assert_eq!(machine.at_once(&mut run, &tests, 14), 14);
    let mut peer = machine.peer("true");
    machine.end(&tests[..4]);
    assert_eq!(peer.ends(), Some(0), "it ran beside the rest");
    machine.end(&tests);
    passed(run);
}

/// A run of one target has no coordinator. It starts on four threads beside a peer and takes the rest
/// of the twelve once that has ended, with their memory. Then it borrows, and another run starts as
/// soon as the cases on some of its threads ended.
#[test]
fn the_cases_of_one_target_borrow_the_reserve_and_give_it_back() {
    if crate::common::guard_off() {
        return;
    }
    let tests = names('t');
    const FOR_ALL: &[(&str, &str)] = &[("FG_TEST_COLD_MEMORY_MIB", "24576")];
    for (idle_cores, width) in [("keep", 12), ("lend", 14)] {
        let mut machine = Machine::new(idle_cores);
        machine.env = FOR_ALL.to_vec();
        machine.rust_targets(&[("one", &tests)], "", "");
        let first = machine.holds("first", "8");
        let mut run = machine.start(&["run", "rust.one", "--no-cache", "--json"]);
        assert_eq!(
            machine.at_once(&mut run, &tests, 4),
            4,
            "{idle_cores}, beside a peer"
        );
        drop(first);
        let on = machine.at_once(&mut run, &tests, width);
        assert_eq!(on, width, "{idle_cores}");
        if width > 12 {
            let mut peer = machine.peer("true");
            machine.end(&tests[..9]);
            assert_eq!(peer.ends(), Some(0), "it ran beside the rest");
        }
        machine.end(&tests);
        passed(run);
    }
}

/// Cases that wait for something use no core. More of them start than the run has threads only while
/// the run and the machine both leave one of the usual twelve idle. The run has no coordinator with
/// one target and has one with two.
#[test]
fn no_more_cases_start_while_the_run_or_the_machine_uses_the_usual_cores() {
    if crate::common::guard_off() {
        return;
    }
    let tests = names('t');
    let (one, two) = tests.split_at(7);
    for (busy, targets) in [
        ("0.5 11.1", &[("one", &tests[..])][..]),
        ("11.1 0.5", &[("one", one), ("two", two)]),
    ] {
        let mut machine = Machine::new("keep");
        machine.env = vec![
            ("FG_TEST_COLD_MEMORY_MIB", "24576"),
            ("FG_TEST_BUSY_CORES", busy),
        ];
        machine.rust_targets(targets, "", "");
        let mut args = ["run", "--no-cache", "--json"].map(str::to_owned).to_vec();
        args.extend(targets.iter().map(|(name, _)| format!("rust.{name}")));
        let mut run = machine.start(&args);
        assert_eq!(
            machine.at_once(&mut run, &tests, 12),
            12,
            "{busy:?} {args:?}"
        );
        // Time for three more looks.
        std::thread::sleep(Duration::from_millis(750));
        assert_eq!(
            machine.at_once(&mut run, &tests, 12),
            12,
            "{busy:?} {args:?}"
        );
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
    let after = "custom: { after: { type: check, run: ['true'], reads: [] } }\n";
    for (args, targets, more, settings) in [
        (run, &[("one", &tests[..])][..], "", ""),
        (run, &[("one", one), ("two", two)], "", ""),
        (whole, &[("one", &tests)], after, TESTS_FIRST),
        (gate, &[("one", one), ("two", two)], "", ""),
    ] {
        let mut machine = Machine::new("keep");
        machine.env = vec![
            ("FG_TEST_COLD_MEMORY_MIB", "1024"),
            ("FG_TEST_THREAD_MEMORY_MIB", "1024"),
            ("FG_TEST_BUSY_CORES", "0.5 0.5"),
        ];
        machine.rust_targets(targets, more, settings);
        commit(machine.sample.dir.path(), "a project");
        let mut started = machine.start(args);
        assert_eq!(
            machine.at_once(&mut started, &tests, 14),
            14,
            "{args:?} {targets:?}"
        );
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
    machine.env.push(crate::common::SHORT_RETIREMENT);
    let after = machine.commands(&["after".to_owned()], "check");
    machine.rust_targets(
        &[("one", &tests)],
        &format!("custom:\n{after}"),
        TESTS_FIRST,
    );
    commit(machine.sample.dir.path(), "a project");
    let first = machine.holds("first", "1");
    let mut started = machine.start(&["gate", "--all", "--no-cache", "--json"]);
    assert_eq!(
        machine.at_once(&mut started, &tests, 10),
        10,
        "1.5 GiB for each"
    );
    let case = std::fs::read_to_string(machine.sign("t1.on")).unwrap();
    let worker = test_worker(case.parse().unwrap());
    let killed = Command::new("kill").args(["-9", &worker]).status().unwrap();
    assert!(killed.success());
    let after = ["after".to_owned()];
    assert_eq!(
        machine.at_once(&mut started, &after, 1),
        1,
        "the gate goes on"
    );
    drop(first);
    let mut peer = machine.waits(("1", "8GiB"), "true");
    assert_eq!(peer.ends(), Some(0), "it ran beside the gate");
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
    machine.rust_targets(&[("one", &tests)], "", "");
    let first = machine.holds("first", "1");
    let mut run = machine.start(&["run", "rust.one", "--no-cache", "--json"]);
    assert_eq!(machine.at_once(&mut run, &tests, 14), 14);
    let mut peer = machine.waits(("1", "6GiB"), "true");
    drop(first);
    let early = peer.wait_for_exit(Duration::from_millis(500));
    assert!(early.is_none(), "5 GiB are left: {early:?}");
    machine.end(&tests[..9]);
    assert_eq!(peer.ends(), Some(0), "it ran beside the rest");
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
    machine.rust_targets(&[("short", short), ("long", &long)], "", "");
    let all = [short, &long].concat();
    let mut run = machine.start(&["run", "rust.short", "rust.long", "--no-cache", "--json"]);
    assert_eq!(machine.at_once(&mut run, &all, 16), 16);
    // The target that was built first can have more of the threads.
    let on = |name: &&String| machine.sign(&format!("{name}.on")).exists();
    let running: Vec<String> = long.iter().filter(on).cloned().collect();
    let mut peer = machine.peer("true");
    machine.gives_way(&mut run);
    machine.end(short);
    machine.end(&running[..running.len().saturating_sub(8)]);
    assert_eq!(peer.ends(), Some(0), "it ran beside the long target");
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
    machine.project(&machine.commands(&tests, "test"), "");
    let (first, _small) = (machine.holds("first", "8"), machine.holds("small", "1"));
    let mut run = machine.start(&run_of(&tests));
    assert_eq!(machine.at_once(&mut run, &tests, 3), 3);
    drop(first);
    assert_eq!(machine.at_once(&mut run, &tests, 11), 11);
    machine.end(&tests[..12]);
    assert_eq!(machine.at_once(&mut run, &tests[12..], 2), 2);
    let args = ["queue", "exec", "--run", "third", "--threads", "8"];
    let work = ["--memory", "64MiB", "--", "true"];
    let args = [&args[..], &work].concat();
    let mut third = Bg::spawn(&machine.sample, &args, &[FIXED], Stdio::null(), None);
    assert_eq!(third.ends(), Some(0));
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
    let told = format!(
        "echo $FASTGATE_LEASE_MEMORY >> {}; touch ",
        granted.display()
    );
    let commands = machine.commands(&tests, "test").replace("touch ", &told);
    machine.project(&commands, "");
    commit(machine.sample.dir.path(), "a project");
    let gate = ["gate", "--test-all", "--no-cache", "--json"].map(str::to_owned);
    for args in [run_of(&tests), gate.to_vec()] {
        let mut memory = Vec::new();
        for width in [12, 14, 12] {
            if memory.len() == 2 {
                machine.stopped_on_loan();
            }
            let mut started = machine.start(&args);
            let on = machine.at_once(&mut started, &tests, width);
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
/// one of them ignores the signal and runs on.
#[test]
fn a_run_that_stops_early_gives_back_while_its_last_target_runs() {
    if crate::common::guard_off() {
        return;
    }
    let tests = &names('t')[..12];
    let mut machine = Machine::new("lend");
    machine.env.push(("FG_TEST_LONG_RETIREMENT", "1"));
    let own = |name: &str, script: &str| {
        let sign = machine.sign(name);
        command(
            name,
            "test",
            &script.replace("{}", &sign.display().to_string()),
        )
    };
    let red = "until [ -e {}.end ]; do sleep 0.02; done; exit 1";
    let deaf = "trap '' TERM; touch {}.on; until [ -e {}.end ]; do sleep 0.02; done";
    let commands = machine.commands(tests, "test") + &own("red", red) + &own("deaf", deaf);
    machine.project(&commands, "");
    let first = ["red", "deaf"].map(str::to_owned);
    let mut run = machine.start(&run_of(&[&first[..], tests].concat()));
    let all = [tests, &["deaf".to_owned()]].concat();
    assert_eq!(machine.at_once(&mut run, &all, 13), 13);
    let mut peer = machine.peer("true");
    machine.end(&["red".to_owned()]);
    let ended = peer.ends();
    let runs_on = run.try_wait().unwrap().is_none();
    machine.end(&["deaf".to_owned()]);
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
    let commands = [(&lints, "lint"), (&tests, "test"), (&checks, "check")];
    let commands = commands.map(|(names, kind)| machine.commands(names, kind));
    machine.project(&commands.concat(), "gate: { without: [typecheck] }\n");
    commit(machine.sample.dir.path(), "a project");
    let mut gate = machine.start(&["gate", "--all", "--no-cache", "--json"]);
    let linting = machine.at_once(&mut gate, &lints, 12);
    assert_eq!(linting, 12, "lint keeps the usual width");
    machine.end(&lints);
    assert_eq!(
        machine.at_once(&mut gate, &tests, 14),
        14,
        "the tests borrow"
    );

    let (width, end) = (machine.sign("peer.width"), machine.sign("peer.end"));
    let mut peer = machine.peer(&format!(
        "echo $FASTGATE_LEASE_THREADS > {}; until [ -e {} ]; do sleep 0.02; done",
        width.display(),
        end.display()
    ));
    machine.end(&tests[..8]);
    launched(&machine.sample, "peer", &mut peer);
    let peer_has = read_count(&width, &mut peer);
    machine.end(&tests);
    let left = 12 - peer_has;
    let checking = machine.at_once(&mut gate, &checks, 1);
    machine.end(&checks);
    std::fs::write(&end, "").unwrap();
    assert_eq!(peer.ends(), Some(0));
    passed(gate);
    assert!(
        (1..=left).contains(&checking),
        "{checking} beside {peer_has}"
    );
}

fn read_count(file: &Path, peer: &mut Bg) -> usize {
    let mut count = None;
    until_beside(&mut peer.child, "the peer's width", || {
        count = std::fs::read_to_string(file)
            .ok()
            .and_then(|s| s.trim().parse().ok());
        count.is_some()
    });
    count.expect("the peer's width")
}

/// The same twelve Rust cases go through the watch of one target, then through
/// the coordinator of two. Eight threads come back while four cases are held.
#[test]
fn one_and_two_rust_targets_grow_on_the_same_release() {
    if crate::common::guard_off() {
        return;
    }
    let tests = names('t');
    let cases = &tests[..12];
    let (left, right) = cases.split_at(6);
    for groups in [&[("one", cases)][..], &[("one", left), ("two", right)]] {
        let mut machine = Machine::new("keep");
        machine.env = vec![("FG_TEST_COLD_MEMORY_MIB", "24576")];
        machine.rust_targets(groups, "", "");
        let held = machine.holds("other", "8");
        let mut run = machine.start(&["run", "--no-cache", "--json"]);
        let count = || {
            cases
                .iter()
                .filter(|name| machine.sign(&format!("{name}.on")).is_file())
                .count()
        };
        until_beside(&mut run, "the first four cases", || count() >= 4);
        assert_eq!(count(), 4, "{groups:?}");
        drop(held);
        until_beside(&mut run, "all twelve cases", || count() == 12);
        machine.end(cases);
        passed(run);
    }
}
