//! A run that is stopped from outside, by Ctrl-C or `fastgate queue cancel`. Each process of a target
//! is asked to end once, and its clean-up can finish, whatever runs between it and whoever stops the
//! run. Nothing is left when one of those in between is gone or does not answer.

use crate::common::interrupt::output_within;
use crate::common::{
    EXEC_FIXTURE_MEMORY, FIXED_QUEUE, LIGHT_JOBS, SHORT_RETIREMENT, Sample, alive, code, commit,
    stdout,
};
use rustix::process::{Pid, Signal, kill_process};
use std::path::{Path, PathBuf};
use std::process::{Child, Output, Stdio};
use std::time::{Duration, Instant};

/// Notes each `SIGTERM` that it gets, and cleans up with a program of its own for `$2` seconds.
const SUITE: &str = r#"
sh helper.sh "$1" &
trap 'echo term >> "$1.log"; sleep "$2" && echo cleaned >> "$1.log"' TERM
echo "$$ $PPID" > "$1.pids.tmp" && mv "$1.pids.tmp" "$1.pids"
wait
"#;

/// Notes each `SIGTERM` that it gets, and ends only once the suite has cleaned up.
const HELPER: &str = r#"
trap 'echo term >> "$1.helper.log"' TERM
until grep -qs cleaned "$1.log"; do sleep 0.1; done
"#;

/// Who asks the run to end.
#[derive(Debug, Clone, Copy)]
enum How {
    CtrlC,
    Cancel,
}

/// A started run, with a suite of each name in `suites` under way.
struct Running {
    sample: Sample,
    child: Option<Child>,
    suites: &'static [&'static str],
}

impl Running {
    /// Each suite cleans up for `cleanup` seconds, and `args` start them all.
    fn start(
        suites: &'static [&'static str],
        cleanup: &str,
        args: &[&str],
        env: &[(&str, &str)],
    ) -> Self {
        let sample = Sample::new();
        let mut config = String::from("[machine]\ncpu = '4'\nmemory = '512MiB'\n");
        for name in suites {
            config.push_str(&format!(
                "[target.{name}]\nrunner = 'command'\ntimeout = '60s'\ncommand = ['sh', 'suite.sh', '{name}', '{cleanup}']\n"
            ));
        }
        sample.write("fastgate.toml", &crate::common::bounded(config));
        sample.write("suite.sh", SUITE);
        sample.write("helper.sh", HELPER);
        commit(sample.dir.path(), "suites that clean up");
        let child = sample
            .command()
            .args(args)
            .envs([LIGHT_JOBS, FIXED_QUEUE])
            .envs(env.iter().copied())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .expect("start fastgate");
        let mut run = Self {
            sample,
            child: Some(child),
            suites,
        };
        for name in suites {
            run.waits_for(&run.file(name, "pids"));
        }
        run
    }

    fn file(&self, suite: &str, kind: &str) -> PathBuf {
        self.sample.dir.path().join(format!("{suite}.{kind}"))
    }

    fn waits_for(&mut self, file: &Path) {
        let end = Instant::now() + Duration::from_mins(1);
        while !file.exists() {
            let child = self.child.as_mut().expect("a running fastgate");
            assert!(
                child.try_wait().expect("status").is_none() && Instant::now() < end,
                "no {}",
                file.display()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// The suite's own process and the one that started it.
    fn pids(&self, suite: &str) -> [i32; 2] {
        let text = std::fs::read_to_string(self.file(suite, "pids")).expect("the suite's pids");
        let mut pids = text
            .split_whitespace()
            .map(|pid| pid.parse().expect("a pid"));
        std::array::from_fn(|_| pids.next().expect("two pids"))
    }

    fn press_ctrl_c(&self) {
        let child = self.child.as_ref().expect("a running fastgate");
        kill_process(Pid::from_child(child), Signal::INT).expect("interrupt fastgate");
    }

    fn stop(&self, how: How) {
        match how {
            How::CtrlC => self.press_ctrl_c(),
            How::Cancel => {
                let queue = crate::queue::queue(&self.sample);
                let run = queue["running"][0]["run"].as_str().expect("the run");
                let out = self.sample.run(&["queue", "cancel", run]);
                assert_eq!(code(&out), 0, "{}", stdout(&out));
            }
        }
    }

    /// Waits for the end, after which none of the suites may run.
    fn ends(&mut self) -> Output {
        let mut child = self.child.take().expect("a running fastgate");
        let out = match child.try_wait().expect("status") {
            Some(_) => child.wait_with_output().expect("fastgate's output"),
            None => output_within(child, Duration::from_secs(25), "the run did not end"),
        };
        for suite in self.suites {
            let [suite, _] = self.pids(suite);
            assert!(!alive(suite), "{suite} is left");
        }
        out
    }

    /// Every process of each suite got one signal, and the clean-up came to its end.
    fn cleaned_up(&self, context: &str) {
        for suite in self.suites {
            let said = |kind| std::fs::read_to_string(self.file(suite, kind)).unwrap_or_default();
            let found = [said("log"), said("helper.log")];
            assert_eq!(found, ["term\ncleaned\n", "term\n"], "{context}: {suite}");
        }
    }
}

/// Asks a run of `args` to end each way. The clean-up takes 4 s.
fn cleans_up(suites: &'static [&'static str], args: &[&str]) {
    std::thread::scope(|scope| {
        for how in [How::CtrlC, How::Cancel] {
            scope.spawn(move || {
                let mut run = Running::start(suites, "4", args, &[]);
                run.stop(how);
                let out = run.ends();
                run.cleaned_up(&format!("{how:?}"));
                let expected = match how {
                    How::CtrlC => 130,
                    How::Cancel => 3,
                };
                assert_eq!(code(&out), expected, "{how:?}: {}", stdout(&out));
            });
        }
    });
}

const EXEC: [&str; 11] = [
    "queue",
    "exec",
    "--threads",
    "1",
    "--memory",
    EXEC_FIXTURE_MEMORY,
    "--",
    "sh",
    "suite.sh",
    "one",
    "4",
];

#[test]
fn every_target_of_a_stopped_run_cleans_up() {
    cleans_up(&["one", "two"], &["run"]);
}

#[test]
fn the_one_target_of_a_stopped_run_cleans_up() {
    cleans_up(&["one"], &["run"]);
}

#[test]
fn a_stopped_command_of_the_queue_cleans_up() {
    cleans_up(&["one"], &EXEC);
}

/// The clean-ups never end, and each gets 10 s. A second Ctrl-C does not wait for them.
#[test]
fn a_second_ctrl_c_ends_a_run_at_once() {
    let mut endless = EXEC;
    endless[10] = "600";
    std::thread::scope(|scope| {
        for (suites, args) in [
            (&["one", "two"][..], &["run"][..]),
            (&["one"], &["run"]),
            (&["one"], &endless),
        ] {
            scope.spawn(move || {
                let mut run = Running::start(suites, "600", args, &[]);
                run.press_ctrl_c();
                for suite in suites {
                    run.waits_for(&run.file(suite, "log"));
                }
                let asked = Instant::now();
                while run.child.as_mut().unwrap().try_wait().unwrap().is_none() {
                    assert!(asked.elapsed() < Duration::from_secs(8), "{args:?} goes on");
                    run.press_ctrl_c();
                    std::thread::sleep(Duration::from_millis(500));
                }
                assert_eq!(code(&run.ends()), 130, "{args:?}");
            });
        }
    });
}

/// The process that started `pid`.
fn parent(pid: i32) -> Pid {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).expect("a live process");
    let (_, after) = stat.rsplit_once(')').expect("a name");
    let parent = after.split_whitespace().nth(1).expect("a parent");
    Pid::from_raw(parent.parse().expect("a pid")).expect("a pid")
}

/// The coordinator between the launcher and the two workers.
fn coordinator(run: &Running) -> Pid {
    let [_, worker] = run.pids("one");
    parent(worker)
}

/// The launcher then asks what the coordinator left behind, and no process twice.
#[test]
fn the_targets_of_a_coordinator_that_died_clean_up() {
    let mut run = Running::start(&["one", "two"], "1", &["run"], &[]);
    kill_process(coordinator(&run), Signal::KILL).expect("end the coordinator");
    let out = run.ends();
    run.cleaned_up("without a coordinator");
    assert_eq!(code(&out), 3, "{}", stdout(&out));
}

/// It is asked and says nothing, so the launcher ends the run when the time is over.
#[test]
fn nothing_is_left_of_a_run_whose_coordinator_does_not_answer() {
    let mut run = Running::start(&["one", "two"], "600", &["run"], &[SHORT_RETIREMENT]);
    kill_process(coordinator(&run), Signal::STOP).expect("hold the coordinator");
    run.stop(How::Cancel);
    assert_eq!(code(&run.ends()), 3);
}
