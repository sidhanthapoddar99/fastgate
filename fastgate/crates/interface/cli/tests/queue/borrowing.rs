//! A run or a gate that is alone borrows the threads the reserve keeps free, and other runs get
//! their part before it ends. Sixteen fixture CPUs, four of them kept free, and targets of one
//! thread that each wait for a file, so the number that run is the width in use.

use super::{Bg, launched, sample};
use crate::common::{FIXED_QUEUE as FIXED, Sample, commit, stderr, stdout};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::time::{Duration, Instant};

const PATIENCE: Duration = Duration::from_secs(20);

struct Machine {
    sample: Sample,
    /// The files the targets write and wait for, outside the checkout.
    signs: tempfile::TempDir,
    /// The MiB planned for each thread, which are otherwise not limited.
    thread_memory: Option<&'static str>,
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
            thread_memory: None,
        }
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
                "[target.{name}]\nrunner = \"command\"\nthreads = 1\ntimeout = \"60s\"\n{more}\
                 command = [\"sh\", \"-ec\", \"touch {sign}.on; \
                 until [ -e {sign}.end ]; do sleep 0.02; done\"]\n"
            )
        };
        names.iter().map(target).collect()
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
        let mut command = self.sample.command();
        command.env(FIXED.0, FIXED.1).args(args);
        if let Some(mib) = self.thread_memory {
            command.env("FG_TEST_THREAD_MEMORY_MIB", mib);
        }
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

    /// Another run, which waits for threads when this returns.
    fn peer(&self, script: &str) -> Bg {
        let args = ["queue", "exec", "--run", "peer", "--threads", "1-16"];
        let work = ["--memory", "64MiB", "--", "sh", "-c", script];
        let args = [&args[..], &work].concat();
        let peer = Bg::spawn(&self.sample, &args, &[FIXED], Stdio::null(), None);
        let limit = Instant::now() + PATIENCE;
        while self.sample.queue_entries("tickets").count() == 0 && Instant::now() < limit {
            std::thread::sleep(Duration::from_millis(10));
        }
        peer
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
    machine.thread_memory = Some("512");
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
            "[target.{name}]\nrunner = \"command\"\nthreads = 1\ntimeout = \"60s\"\n\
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
