//! A run whose systemd is slow: one manager serves every run of a user, so a busy one answers late.

use super::checks;
use crate::common::busy::{piped, until_output};
use crate::common::interrupt::interrupt_when;
use crate::common::{SHORT_RETIREMENT, Sample, code, guard_off, stdout};
use fastgate_fake_systemd::{Answer, Call, FakeSystemd, Gate, Rule};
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
    let line = |name| format!("  {name}: {{ type: test, run: ['true'], reads: [] }}\n");
    checks(&s, &["one", "two"].map(line).concat());
    s
}

/// Release the fake manager even if the command ends without announcing its wait.
struct Held(Gate);

impl Drop for Held {
    fn drop(&mut self) {
        self.0.open();
    }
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
                let (s, held) = (project(), Held(Gate::new()));
                let gate = held.0.clone();
                let busy = Rule::when(starts(start)).before(move |_| gate.wait());
                let bus = FakeSystemd::start(vec![busy]).expect("fake systemd bus");
                let mut command = s.command();
                let mut run = piped(command.args(["run", "api.one", "api.two"]).envs(bus.env()));
                let mut pipe = run.stdout.take().expect("its output");
                let mut said = until_output(&mut run, &mut pipe, WAITS, |bytes| {
                    String::from_utf8_lossy(bytes).contains(WAITS)
                });
                drop(held);
                run.stdout = Some(pipe);
                let out = run.wait_with_output().expect("its end");
                said.extend_from_slice(&out.stdout);
                let said = String::from_utf8(said).expect("its lines");
                assert_eq!(out.status.code(), Some(0), "{start:?}: {said}");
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
                let out = interrupt_when(
                    s.command()
                        .args(["run", "api.one", "api.two"])
                        .envs(bus.env()),
                    || {
                        let calls = bus.calls_to("StartTransientUnit");
                        let there = calls.iter().any(starts(start));
                        asked = there.then(Instant::now);
                        there
                    },
                );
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
        format!("  {name}: {{ type: test, run: [sh, -c, '{script}'], reads: [] }}\n")
    };
    let red = "until [ -e on ]; do sleep 0.02; done; exit 1";
    // What it leaves behind ignores the stop, so only a kill ends it.
    let other = "(trap \"\" TERM; exec sleep 600) & touch on; wait";
    let config = [("red", red), ("other", other)].map(target);
    checks(&s, &config.concat());
    // Longer than fastgate asks for a target, and shorter than for the run's own slice.
    let silent = ["Kill", "Stop"]
        .map(|call| Rule::on(call).before(|_| std::thread::sleep(Duration::from_secs(6))));
    let bus = FakeSystemd::start(silent.into()).expect("fake systemd bus");
    let args = ["run", "api.red", "api.other", "--json"];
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
