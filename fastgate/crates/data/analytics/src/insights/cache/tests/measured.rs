//! The suggestions that rest on what a store holds of many runs: each once from a store that just
//! has it, and once from one that just has not.

use super::*;
use crate::Store;
use crate::commands::tests as commands;
use crate::insights::{Most, TargetSettings, TimeLimit, most_wins, to_do};
use crate::timings::fixtures::{case, run, target};
use crate::timings::{Setup, SetupPart, TargetRow, TestTimes, record};
use std::time::Duration;

const DAY_MS: i64 = 24 * 60 * 60 * 1_000;

/// A home whose store holds these full runs of the target `t`, a day apart, the oldest first. The
/// times of its two tests are in milliseconds.
struct Kept {
    dir: tempfile::TempDir,
    configured: Configured,
}

impl Kept {
    fn new() -> Self {
        Self {
            dir: tempfile::tempdir().expect("temp"),
            configured: Configured::default(),
        }
    }

    fn of(runs: impl IntoIterator<Item = TargetRow>, tests: [u64; 2]) -> Self {
        let kept = Self::new();
        let mut store = kept.store();
        for (day, row) in (0..).zip(runs) {
            let of = run(&format!("run {day}"), day * DAY_MS);
            let cases = [case("a::one", tests[0]), case("a::two", tests[1])];
            record(&mut store, &of, &[row], &cases, 50).expect("record");
        }
        kept
    }

    fn home(&self) -> Home {
        Home::fixture(self.dir.path())
    }

    fn store(&self) -> Store {
        Store::open(&self.home()).expect("store")
    }

    fn set(mut self, settings: TargetSettings) -> Self {
        let of_t = ("t".to_owned(), settings);
        self.configured.targets = BTreeMap::from([of_t]);
        self
    }

    /// The suggestions with this code.
    fn found(&self, code: &str) -> Vec<Insight> {
        let observation = Observation {
            configured: self.configured.clone(),
            ..Observation::default()
        };
        let project = ProjectId::explicit("p").expect("a project");
        let deadline = Instant::now() + Duration::from_secs(20);
        let latest = refresh(&self.home(), &project, observation, deadline).expect("a snapshot");
        let mut all = latest.suggestions;
        all.retain(|found| found.code == code);
        all
    }

    #[track_caller]
    fn one(&self, code: &str) -> Insight {
        let mut found = self.found(code);
        assert_eq!(found.len(), 1, "{found:?}");
        found.remove(0)
    }
}

fn ms(ms: u64) -> Duration {
    Duration::from_millis(ms)
}

/// A run of 20 s in which this test ended last, so long after the others.
fn ended_by(name: &str, alone: u64) -> TargetRow {
    TargetRow {
        tests: TestTimes {
            last: Some((name.into(), ms(alone))),
            setup: None,
        },
        ..target(20)
    }
}

#[test]
fn the_test_that_all_others_leave_running_is_the_one_to_split() {
    let runs = |times: usize, alone: u64| {
        let late = std::iter::repeat_with(move || ended_by("a::one", alone)).take(times);
        late.chain(std::iter::repeat_with(|| ended_by("a::two", 9_000)).take(5 - times))
    };
    // By their own times no test is long enough to matter.
    let found = Kept::of(runs(3, 2_000), [300, 200]).one("FG6910");
    assert_eq!(found.subject.as_deref(), Some("a::one"));
    assert_eq!(
        found.message,
        "Split a::one, or shorten what it waits for. It ended last in 3 of 5 full runs over 4 \
         days, and ran on for 2.0s after every other test had ended."
    );
    assert_eq!(most_wins(&found), Some(ms(2_000).into()));
    // A little less of it.
    assert!(
        Kept::of(runs(3, 1_999), [300, 200])
            .found("FG6910")
            .is_empty()
    );
    // Nobody ended last in more than half of the runs.
    let mixed = [
        "a::one", "a::one", "a::two", "a::two", "b::three", "b::three",
    ];
    let mixed = mixed.map(|name| ended_by(name, 9_000));
    assert!(Kept::of(mixed, [300, 200]).found("FG6910").is_empty());
    // A tenth of the target is what one run differs from the next.
    let long = runs(5, 2_000).map(|row| TargetRow {
        wall: Duration::from_secs(21),
        ..row
    });
    assert!(Kept::of(long, [300, 200]).found("FG6910").is_empty());
}

#[test]
fn what_was_seen_of_the_last_test_goes_before_what_its_time_makes_likely() {
    // The times alone say that one test sets the end.
    let times = [15_000, 1_000];
    let unseen = || std::iter::repeat_with(|| target(20)).take(5);
    let likely = Kept::of(unseen(), times).one("FG6910");
    assert_eq!(likely.evidence.get("alone_ms"), None);
    assert_eq!(most_wins(&likely), Some(ms(14_000).into()));
    // The runs saw that others ran as long beside it.
    let seen = || std::iter::repeat_with(|| ended_by("a::one", 100));
    assert!(Kept::of(seen().take(5), times).found("FG6910").is_empty());
    // Four runs that saw it are too few to say so.
    let few = [target(20)].into_iter().chain(seen().take(4));
    assert_eq!(Kept::of(few, times).found("FG6910").len(), 1);
}

#[test]
fn tests_whose_setup_costs_more_than_they_do_have_a_setup_to_cut() {
    let runs = |setup: u64, tests: u64, wall: u64, times: usize| {
        let row = move || TargetRow {
            wall: ms(wall),
            tests: TestTimes {
                last: None,
                setup: Some(Setup {
                    setup: ms(setup),
                    tests: ms(tests),
                    most: Some(SetupPart {
                        name: "the fixture `database`".into(),
                        took: ms(setup / 2),
                        times: 240,
                    }),
                }),
            },
            ..target(1)
        };
        std::iter::repeat_with(row).take(times)
    };
    // Three quarters of the time of the tests, which ran side by side in 4 s.
    let found = Kept::of(runs(30_000, 10_000, 4_000, 5), [300, 200]).one("FG6920");
    assert_eq!(
        found.message,
        "Cut the setup of t, most of all the fixture `database`. In 5 full runs over 4 days its \
         tests took 10s and their setup 30s, added up over all tests. Of the newest run's \
         setup, the fixture `database` took 15s and happened 240 times."
    );
    assert_eq!(most_wins(&found), Some(ms(3_000).into()));
    let none = |setup, tests, wall, times| {
        let kept = Kept::of(runs(setup, tests, wall, times), [300, 200]);
        assert!(kept.found("FG6920").is_empty(), "{setup} {tests} {wall}");
    };
    none(10_000, 10_000, 9_000, 5);
    none(30_000, 10_000, 2_600, 5);
    none(30_000, 10_000, 4_000, 4);
}

fn limit(seconds: u64) -> Option<TimeLimit> {
    Some(TimeLimit {
        ms: seconds * 1_000,
        place: "`fastgate.toml` line 12".into(),
    })
}

#[test]
fn a_limit_that_the_project_set_far_too_high_has_the_one_that_would_do() {
    let runs = |times: usize| std::iter::repeat_with(|| target(200)).take(times);
    let kept = |times: usize, timeout: u64, budget: u64| {
        Kept::of(runs(times), [2_000, 900]).set(TargetSettings {
            timeout: limit(timeout),
            budget: limit(budget),
            opt_in: false,
        })
    };
    // Four times the longest run is 13m20s, so 15m, and three times that is 45m.
    let both = kept(10, 45 * 60, 60).found("FG6921");
    let said: Vec<&str> = both.iter().map(|found| found.message.as_str()).collect();
    assert_eq!(
        said,
        [
            "Set `timeout = \"15m\"` for t. It is 45m now, in `fastgate.toml` line 12, and the \
             longest of 10 full runs over 9 days took 3m20s. So a target that hangs holds a run \
             up for 45m00s.",
            "Set `budget = \"10s\"` for t. It is 1m now, in `fastgate.toml` line 12, and the \
             longest test of 10 full runs over 9 days took 2.0s. A test is stopped at three times \
             the budget, so one that hangs holds a run up for 3m00s."
        ]
    );
    assert_eq!(
        most_wins(&both[0]),
        Some(Most {
            of_a_run: Duration::from_secs(30 * 60),
            stopped_at: Some(Duration::from_secs(45 * 60)),
        })
    );
    let asks = |found: &Insight| to_do(&found.code, found.subject.as_deref());
    assert_eq!(asks(&both[0]), "lower its time limit");
    assert_eq!(asks(&both[1]), "lower the time limit of its cases");
    // A second less of each, one run less, and limits that nobody wrote.
    assert!(kept(10, 45 * 60 - 1, 59).found("FG6921").is_empty());
    assert!(kept(9, 45 * 60, 60).found("FG6921").is_empty());
    let unset = Kept::of(runs(10), [2_000, 900]).set(TargetSettings::default());
    assert!(unset.found("FG6921").is_empty());
}

/// A home whose store has so many commands with a passed run of `t`, spread over so many days until
/// now, and one more with this change.
fn weeks(
    passed: i64,
    days: i64,
    seconds: u64,
    change: impl Fn(&mut crate::commands::Command),
) -> Kept {
    let kept = Kept::new();
    let mut store = kept.store();
    let now = i64::try_from(fastgate_base::time::now_ms()).expect("now");
    let ran = |id: String, back: i64| {
        let mut command = commands::command(&id, now - back * DAY_MS - 60_000);
        command.targets.push(commands::cost("t", Ok(0)));
        command.targets[0].wall = Duration::from_secs(seconds);
        command
    };
    for n in 0..passed {
        commands::keep(&mut store, &ran(format!("c{n}"), n % days));
    }
    let mut last = ran("changed".into(), 0);
    change(&mut last);
    commands::keep(&mut store, &last);
    // The target is measured only from its own runs.
    record(&mut store, &run("run", now), &[target(20)], &[], 50).expect("record");
    kept.set(TargetSettings::default())
}

#[test]
fn a_target_that_was_never_red_is_named_with_its_cost_and_its_runs() {
    let as_it_is = |_: &mut crate::commands::Command| {};
    let found = weeks(99, 7, 6, as_it_is).one("FG6922");
    assert_eq!(
        found.message,
        "Look at what t guards, and run it less often if that seldom changes. It was never red in \
         100 full runs over 7 days, and costs 10m00s a week. That does not show that it guards \
         nothing. `selection = \"opt-in\"` leaves it out of a plain `fastgate run` and of the \
         gate, and `fastgate run t` still runs it."
    );
    assert_eq!(most_wins(&found), None);
    let none = |kept: Kept| assert!(kept.found("FG6922").is_empty());
    none(weeks(98, 7, 7, as_it_is));
    none(weeks(120, 6, 6, as_it_is));
    none(weeks(99, 7, 5, as_it_is));
    // One red run, also when only a part of its tests ran.
    none(weeks(120, 7, 6, |command| {
        command.targets[0].status = "failed".into();
        command.filter = Some("one".into());
    }));
    let opt_in = TargetSettings {
        opt_in: true,
        ..TargetSettings::default()
    };
    none(weeks(99, 7, 6, as_it_is).set(opt_in));
    // The config does not know it any more.
    let mut gone = weeks(99, 7, 6, as_it_is);
    gone.configured = Configured::default();
    none(gone);
}

#[test]
fn a_red_run_that_no_day_has_added_up_yet_counts_too() {
    let kept = weeks(99, 7, 6, |_| {});
    let now = i64::try_from(fastgate_base::time::now_ms()).expect("now");
    let red = TargetRow {
        status: "failed".into(),
        ..target(20)
    };
    record(&mut kept.store(), &run("red", now), &[red], &[], 50).expect("record");
    assert!(kept.found("FG6922").is_empty());
}
