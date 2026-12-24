//! A run whose systemd is slow: one manager serves every run of a user, so a busy one answers late.

use crate::common::interrupt::interrupt_when;
use crate::common::{SHORT_RETIREMENT, Sample, code, guard_off, stdout};
use fastgate_fake_systemd::{Answer, Call, FakeSystemd, Gate, Rule};
use std::io::{BufRead, BufReader};
use std::process::Stdio;
use std::time::{Duration, Instant};

/// What a run asks systemd for before its command runs: the first letter of the unit's own name, and
/// its kind.
const STARTS: [(char, &str); 4] = [
    ('q', ".slice"),
    ('l', ".scope"),
    ('t', ".slice"),
    ('w', ".scope"),
];

const WAITS: &str = "waiting for systemd to start a scope";

fn starts((letter, kind): (char, &'static str)) -> impl Fn(&Call) -> bool + Send + Sync + 'static {
    move |call| {
        let unit = call.first.as_deref().unwrap_or_default();
        let own = unit.rsplit('-').next().unwrap_or_default();
        call.member == "StartTransientUnit" && own.starts_with(letter) && own.ends_with(kind)
    }
}

fn project() -> Sample {
    let s = Sample::new();
    let target = |name| format!("[target.{name}]\nrunner = 'command'\ncommand = ['true']\n");
    let config = ["t", "u"].map(target).concat();
    crate::common::write_project(s.dir.path().join("fastgate.toml"), config).expect("config");
    s
}

/// A busy systemd costs seconds, never the run. The run says once what it waits for, however many of
/// its targets do.
#[test]
fn a_run_outlasts_a_busy_systemd_and_says_that_it_waits_for_it() {
    if guard_off() {
        return;
    }
    std::thread::scope(|all| {
        for start in STARTS {
            all.spawn(move || {
                let (s, told) = (project(), Gate::new());
                let held = told.clone();
                let busy = Rule::when(starts(start)).before(move |_| held.wait());
                let bus = FakeSystemd::start(vec![busy]).expect("fake systemd bus");
                let (mut command, mut said) = (s.command(), String::new());
                let command = command.args(["run", "t", "u"]).envs(bus.env());
                let mut run = command.stdout(Stdio::piped()).spawn().expect("fastgate");
                let mut lines = BufReader::new(run.stdout.take().expect("its output"));
                while lines.read_line(&mut said).expect("its lines") > 0 {
                    if said.contains(WAITS) {
                        told.open();
                    }
                }
                told.open();
                let ended = run.wait().expect("its end");
                assert_eq!(ended.code(), Some(0), "{start:?}: {said}");
                assert_eq!(said.matches(WAITS).count(), 1, "{start:?}: {said}");
            });
        }
    });
}

/// Nobody who asks a run to end waits for a systemd that does not answer.
#[test]
fn a_stop_ends_the_wait_for_systemd_at_once() {
    if guard_off() {
        return;
    }
    std::thread::scope(|all| {
        for start in STARTS {
            all.spawn(move || {
                let s = project();
                let hangs = Rule::when(starts(start)).answer(Answer::Hang);
                let bus = FakeSystemd::start(vec![hangs]).expect("fake systemd bus");
                let mut asked = None;
                let out =
                    interrupt_when(s.command().args(["run", "t", "u"]).envs(bus.env()), || {
                        let calls = bus.calls_to("StartTransientUnit");
                        let there = calls.iter().any(starts(start));
                        asked = there.then(Instant::now);
                        there
                    });
                let took = asked.expect("the interrupt").elapsed();
                assert_eq!(code(&out), 130, "{start:?}: {}", stdout(&out));
                assert!(took < Duration::from_secs(60), "{start:?}: {took:?}");
            });
        }
    });
}

/// systemd can be silent just when a run stops its other targets. The kernel kills their processes and
/// tells that they are gone, so the report is about the red target alone.
#[test]
fn a_silent_systemd_does_not_hide_the_target_that_failed() {
    if guard_off() {
        return;
    }
    let s = Sample::new();
    let target = |(name, script)| {
        format!("[target.{name}]\nrunner = 'command'\ncommand = ['sh', '-c', '{script}']\n")
    };
    let red = "until [ -e on ]; do sleep 0.02; done; exit 1";
    // What it leaves behind ignores the stop, so only a kill ends it.
    let other = "(trap \"\" TERM; exec sleep 600) & touch on; wait";
    let config = [("red", red), ("other", other)].map(target);
    crate::common::write_project(s.dir.path().join("fastgate.toml"), config.concat())
        .expect("config");
    // Longer than fastgate asks for a target, and shorter than for the run's own slice.
    let silent = ["Kill", "Stop"]
        .map(|call| Rule::on(call).before(|_| std::thread::sleep(Duration::from_secs(6))));
    let bus = FakeSystemd::start(silent.into()).expect("fake systemd bus");
    let args = ["run", "red", "other", "--json"];
    let run = &mut s.command();
    let run = run.args(args).envs(bus.env()).envs([SHORT_RETIREMENT]);
    let out = run.output().unwrap();
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).expect("one report");
    let said = doc["diagnostics"].as_array().expect("diagnostics").iter();
    let codes: Vec<_> = said
        .map(|said| said["code"].as_str().unwrap_or_default())
        .collect();
    assert_eq!(codes, ["FG6010"], "{doc}");
    assert_eq!(code(&out), 1, "{doc}");
}
