//! Each fault by the numbers that show it, and what looks like one and is none. Every fixture holds
//! telling names where a run has them, and no fault may repeat one.

mod ended;
mod few_threads;
mod lines;
mod notes;
mod updated;

use super::*;
use fastgate_base::trace::ProcessRole;
use tempfile::TempDir;

const GIB: u64 = 1 << 30;
const NONE: [Kind; 0] = [];

/// Names of a project that its run's own numbers stand beside.
const PRIVATE: [&str; 3] = ["fgfixture-acme", "payroll", "/home/ana"];

/// The mornings of 1 and 2 January 2027, which are these days almost everywhere.
const DAY_1: u64 = 1_798_797_600_000;
const DAY_2: u64 = DAY_1 + 24 * 60 * 60 * 1000;

const URL: &str = "https://github.com/example/fastgate/issues/7";

/// A home of its own for each test.
struct TestHome {
    _dir: TempDir,
    root: PathBuf,
}

impl TestHome {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("temp");
        let root = Home::fixture(dir.path().join("home")).root().to_owned();
        Self { _dir: dir, root }
    }

    fn path(&self) -> &Path {
        &self.root
    }
}

/// The times of a fixture: looks of the queue, entries of the widths, and stages.
struct Times {
    waits: Value,
    widths: Option<Widths>,
    stages: Option<Vec<StageSpan>>,
    whole: Duration,
}

impl Times {
    fn faults(&self, command: &str) -> Vec<Found> {
        let found = measured(&Measured {
            command,
            waits: &self.waits,
            widths: self.widths.as_ref(),
            most_threads: Some(16),
            stages: self.stages.as_deref().map(|stages| (stages, 10.0)),
            whole: self.whole,
        });
        found.iter().for_each(names_nothing);
        found
    }
}

#[track_caller]
fn names_nothing(found: &Found) {
    for private in PRIVATE {
        let told = [&found.title, &found.happened];
        assert!(!told.iter().any(|t| t.contains(private)), "{found:?}");
    }
}

fn kinds(found: &[Found]) -> Vec<Kind> {
    found.iter().map(|found| found.kind).collect()
}

/// What a command held, each entry with its kind, its time, its memory and what the queue saw.
fn widths(entries: &[(&str, u64, u64, Value)]) -> Widths {
    let entries = entries.iter().map(|(kind, at_ms, memory, saw)| {
        json!({
            "kind": kind, "at_ms": at_ms, "threads": 4, "memory_bytes": memory, "queue_saw": saw,
        })
    });
    let all = json!({"entries": entries.collect::<Vec<_>>(), "left_out": 0});
    serde_json::from_value(all).expect("the widths read")
}

/// The queue's view of the cores: what other runs hold, and what other programs keep busy.
fn saw(granted: f64, others: f64) -> Value {
    json!({"granted": granted, "busy": 0.0, "starting": 0.0, "others": others})
}

/// Looks of the queue each three seconds for `secs`, all with this reason.
fn looks(secs: u64, reason: &Value) -> Value {
    let look = |at: u64| json!({"elapsed_ms": at * 1000, "reason": reason});
    let samples: Vec<_> = (0..=secs / 3).map(|n| look(n * 3)).collect();
    json!({"run-1": {
        "target": "payroll.fgfixture-acme", "checks": samples.len(), "last": look(secs),
        "samples": samples, "omitted_samples": 0,
    }})
}

/// 6.4 GiB and a floor of 1.5 GiB fit into the 11.2 GiB that are free, but for what is promised.
fn floor() -> Value {
    json!({
        "kind": "floor", "need": GIB * 32 / 5, "floor": GIB * 3 / 2,
        "machine_available": GIB * 56 / 5, "charged": GIB * 4, "holder": "/home/ana",
    })
}

fn threads() -> Value {
    json!({"kind": "threads", "need": 4, "free": 2})
}

/// A gate that waited `secs` for `reason` while the queue saw this, and then ran for a minute.
fn waited(secs: u64, reason: &Value, saw: Value) -> Times {
    let entries = [
        ("waited", 0, 0, saw),
        ("started", secs * 1000, GIB, Value::Null),
    ];
    Times {
        waits: looks(secs, reason),
        widths: Some(widths(&entries)),
        stages: Some(Vec::new()),
        whole: Duration::from_secs(secs + 60),
    }
}

#[test]
fn a_minute_in_line_for_room_that_was_there_is_a_fault() {
    let [found] = waited(75, &floor(), saw(0.0, 2.0))
        .faults("gate")
        .try_into()
        .expect("one");
    assert_eq!(found.kind, Kind::WaitsAlone);
    let title = "A gate waited 1m15s for memory while no other run was live";
    assert_eq!(found.title, title);
    let told = "At its last look it needed 6.4 GiB and had to leave 1.5 GiB free. The computer had \
                11.2 GiB free, so there was room, and fastgate kept 4.0 GiB of that back for what it \
                had promised before.";
    assert_eq!(found.happened, format!("{title}. {told}"));

    let [found] = waited(60, &threads(), saw(0.0, 2.0))
        .faults("run")
        .try_into()
        .expect("one");
    let title = "A run waited 1m00s for threads while no other run was live";
    assert_eq!(found.title, title);
}

#[test]
fn a_wait_with_another_cause_or_a_missing_look_is_no_fault() {
    let with = |key: &str, value: Value| {
        let mut reason = floor();
        reason[key] = value;
        reason
    };
    let outside = json!({"kind": "threads", "need": 4, "free": 2, "outside": 3});
    let alone = || saw(0.0, 2.0);
    let full = with("machine_available", json!(GIB * 7));
    let budget = with("kind", json!("memory"));
    for (why, times) in [
        ("shorter than a minute", waited(57, &floor(), alone())),
        ("another run was live", waited(75, &floor(), saw(3.0, 2.0))),
        (
            "nobody looked at the cores",
            waited(75, &floor(), Value::Null),
        ),
        ("the memory was not there", waited(75, &full, alone())),
        ("the user's own limit", waited(75, &budget, alone())),
        (
            "other programs had the cores",
            waited(75, &outside, alone()),
        ),
        ("a busy computer", waited(75, &threads(), saw(0.0, 4.0))),
    ] {
        assert_eq!(kinds(&times.faults("run")), NONE, "{why}");
    }
    let change = |change: fn(&mut Times)| {
        let mut times = waited(75, &floor(), alone());
        change(&mut times);
        kinds(&times.faults("run"))
    };
    assert_eq!(change(|_| ()), [Kind::WaitsAlone]);
    assert_eq!(change(|times| times.widths = None), NONE);
    assert_eq!(change(|times| times.waits = Value::Null), NONE);
    let gap = |times: &mut Times| times.waits["run-1"]["samples"] = json!([]);
    assert_eq!(change(gap), NONE, "only the newest look is known");
}

/// A run of `whole` seconds with these stages, from and until which second each went on.
fn worked(whole: u64, stages: &[(&str, f64, f64)]) -> Times {
    let stages = stages.iter().map(|(name, from, to)| StageSpan {
        name: (*name).into(),
        process: ProcessRole::Worker,
        target: Some("payroll.fgfixture-acme".into()),
        start_ms: from * 1000.0 + 10.0,
        end_ms: to * 1000.0 + 10.0,
        total_ms: None,
        calls: None,
    });
    Times {
        waits: Value::Null,
        widths: Some(widths(&[("started", 0, GIB, saw(0.0, 1.0))])),
        stages: Some(stages.collect()),
        whole: Duration::from_secs(whole),
    }
}

const OWN: [(&str, f64, f64); 3] = [
    ("cache_decide_all", 0.0, 25.0),
    ("config_load", 20.0, 40.0),
    ("test_run", 40.0, 100.0),
];

#[test]
fn more_than_half_a_minute_and_a_quarter_of_the_run_in_fastgate_itself_is_a_fault() {
    let [found] = worked(100, &OWN).faults("run").try_into().expect("one");
    assert_eq!(found.kind, Kind::SlowItself);
    let title = "fastgate's own work took 40s of a run of 1m40s";
    assert_eq!(found.title, title);
    let stages = "Its longest stages: `cache_decide_all` with 25s and `config_load` with 20s.";
    assert!(found.happened.ends_with(stages), "{}", found.happened);
}

#[test]
fn own_work_that_is_short_or_shares_its_time_or_the_computer_is_no_fault() {
    let own = |to: f64| [("cache_decide_all", 0.0, to)];
    let beside = [OWN.as_slice(), &[("cargo_build", 5.0, 20.0)]].concat();
    let unknown = [OWN.as_slice(), &[("fgfixture_new_stage", 5.0, 20.0)]].concat();
    for (why, times) in [
        ("30 seconds", worked(60, &own(30.0))),
        ("a quarter", worked(200, &own(50.0))),
        ("a build went on beside it", worked(100, &beside)),
        ("a stage that nobody has sorted", worked(100, &unknown)),
        ("no stage of its own", worked(100, &OWN[2..])),
    ] {
        assert_eq!(kinds(&times.faults("run")), NONE, "{why}");
    }
    let change = |change: fn(&mut Times)| {
        let mut times = worked(100, &OWN);
        change(&mut times);
        kinds(&times.faults("run"))
    };
    assert_eq!(change(|_| ()), [Kind::SlowItself]);
    assert_eq!(change(|times| times.stages = None), NONE, "a stage is lost");
    assert_eq!(change(|times| times.widths = None), NONE);
    for other in [saw(2.0, 1.0), saw(0.0, 4.0), Value::Null] {
        let mut times = worked(100, &OWN);
        times.widths = Some(widths(&[("started", 0, GIB, other)]));
        assert_eq!(kinds(&times.faults("run")), NONE);
    }
    let many_calls = |times: &mut Times| {
        for stage in times.stages.iter_mut().flatten() {
            stage.total_ms = Some(1.0);
        }
    };
    assert_eq!(
        change(many_calls),
        NONE,
        "the time of each call is not known"
    );
}

/// Its tests are slow, it waited half a minute for another run, and fastgate looked for 20 s.
#[test]
fn a_normal_slow_run_shows_no_fault() {
    let mut times = waited(30, &floor(), saw(8.0, 2.0));
    let stages = [
        ("cache_decide_all", 0.0, 20.0),
        ("queue_admission", 20.0, 50.0),
        ("test_run", 50.0, 900.0),
    ];
    let worked = worked(900, &stages);
    (times.stages, times.whole) = (worked.stages, worked.whole);
    assert_eq!(kinds(&times.faults("run")), NONE);
    let doc = json!({"exit_code": 0, "diagnostics": [], "targets": [{"status": "passed"}]});
    assert_eq!(kinds(&all(&doc, None)), NONE);
}
