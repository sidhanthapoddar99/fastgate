//! Two weeks of made-up runs of three projects, for the tests and the pictures of who shows these
//! answers. The runs are made up and the answers are not, so every number agrees with the others.

use crate::{Comparison, Failures, Filter, Findings, Machine, NoTime, Read, Reuse, Summary};
use crate::{TargetCosts, compare, failures, findings, machine, reuse, summary};
use fastgate_analytics::commands::{
    Busy, Cases, Cause, Command, Failed, Held, Parts, Phases, Reused, TargetCost, Waits, WhyRan,
};
use fastgate_analytics::insights::Most;
use fastgate_analytics::local_time::Day;
use fastgate_analytics::outcome;
use fastgate_base::starter::Starter;
use fastgate_base::widths::{Kind, Width, Widths};
use std::time::Duration;

const DAY_MS: i64 = 24 * 60 * 60 * 1000;
const DAYS: i64 = 14;
/// The version from its fourth last day on, and the one before.
const VERSIONS: [&str; 2] = ["0.1.230", "0.1.229"];
/// How many rows a list has, as on the command line.
const TOP: usize = 10;

/// These runs, oldest first.
pub struct Example {
    runs: Vec<Command>,
    now_ms: i64,
}

/// A target of a made-up run: its kind and name, when it began and ended in seconds, how many of
/// them it built, and how many threads it kept busy.
type Ran<'a> = (&'a str, &'a str, (u64, u64), u64, f64);

fn secs(n: u64) -> Duration {
    Duration::from_secs(n)
}

fn target((kind, name, (start, end), built, busy): Ran<'_>) -> TargetCost {
    let wall = secs(end - start);
    TargetCost {
        kind: kind.into(),
        target: name.into(),
        status: outcome::PASSED.into(),
        span: Some((secs(start), secs(end))),
        wall,
        cases: Some(Cases {
            passed: 40,
            ..Cases::default()
        }),
        writes: Ok((300_000_000, "cgroup".into())),
        cpu: Ok(Busy {
            cpu: wall.mul_f64(busy),
            waiting: None,
        }),
        phases: Ok(Phases {
            build: (built > 0).then(|| secs(built)),
            test: Some(wall.saturating_sub(secs(built))),
            lock_wait: None,
        }),
        waits: Waits {
            others: Some(Duration::ZERO),
        },
        held: Held::default(),
        why_ran: None,
        ram_bytes: Some(0),
        ram_skipped: None,
        rebuilt: Vec::new(),
        rerun_cause: None,
        placement: None,
        peak_bytes: Some(3 << 30),
        average_bytes: Some(2 << 30),
        log: None,
    }
}

/// A green run of `project` that waited so many seconds and ran these targets.
fn run(project: &str, at_ms: i64, (words, waited): (&str, u64), ran: &[Ran<'_>]) -> Command {
    let mut words = words.split(' ').map(str::to_owned);
    let ends = ran.iter().map(|ran| ran.2.1).max().unwrap_or(waited + 1);
    let built = ran.iter().map(|ran| ran.3).max().unwrap_or(0);
    let name = project.rsplit_once('-').map_or(project, |(name, _)| name);
    let id = format!("{name}-{at_ms}");
    Command {
        short_id: Some(short(at_ms)),
        id,
        project: project.into(),
        started_ms: at_ms,
        saved_ms: Some(at_ms - 60_000),
        uncommitted: Some(2),
        command: words.next().unwrap_or_default(),
        args: Some(words.collect()),
        started_by: Starter::Person,
        worktree: format!("/home/dev/projects/{name}"),
        commit: Some(format!("{:040x}", at_ms / DAY_MS)),
        filter: None,
        fastgate: VERSIONS[1].into(),
        report: None,
        exit: 0,
        whole: secs(ends + 1),
        parts: Ok(Parts {
            waited: secs(waited),
            ready: secs(1),
            built: secs(built),
            tested: secs((ends - waited).saturating_sub(built + 1)),
            finished: secs(1),
        }),
        wait_reason: (waited > 0).then(|| "a run of harbor holds 24 of 32 GB".into()),
        wait_kind: (waited > 0).then(|| if waited > 30 { "memory" } else { "threads" }.into()),
        edited: None,
        grant_bytes: Some(8 << 30),
        grant_threads: Some(12),
        targets: ran.iter().copied().map(target).collect(),
        reused: Vec::new(),
        units: Vec::new(),
        failures: Vec::new(),
        graph: None,
        widths: Some(held(&[(waited, 12)])),
    }
}

/// What a run held that had these numbers of threads, each from this second after its command on.
pub fn held(threads: &[(u64, u32)]) -> Widths {
    let entry = |(at, &(second, threads)): (usize, &(u64, u32))| Width {
        kind: if at == 0 {
            Kind::Started
        } else {
            Kind::Changed
        },
        at_ms: second * 1000,
        threads,
        memory_bytes: 8 << 30,
        runner_memory_bytes: None,
        service_memory_bytes: None,
        queue_saw: None,
    };
    Widths {
        entries: threads.iter().enumerate().map(entry).collect(),
        ..Widths::default()
    }
}

/// Twelve digits that no other run of the example has.
fn short(at_ms: i64) -> String {
    let mixed = u64::try_from(at_ms)
        .unwrap_or(0)
        .wrapping_mul(0x9e37_79b9_7f4a_7c15);
    format!("{mixed:016x}")[..12].to_owned()
}

/// The run is red: this case of its target `at` broke, for this cause.
fn red(mut run: Command, at: usize, (case, cause): (&str, &str)) -> Command {
    let target = &mut run.targets[at];
    target.status = outcome::FAILED.into();
    target.cases = Some(Cases {
        passed: 39,
        failed: 1,
        ..Cases::default()
    });
    run.failures.push(Failed {
        cause: Cause {
            target: target.target.clone(),
            location: Some("tests/orders.rs:88:9".into()),
            lines: vec![cause.into()],
        },
        case_id: case.into(),
        status: outcome::FAILED.into(),
        why: None,
        same_cause: 0,
        same_cases: Vec::new(),
        rerun: None,
        log: None,
    });
    run.exit = 1;
    run
}

impl Example {
    /// The runs of the two weeks before `now_ms` of a shop, whose `api` got slower and has a test
    /// that is red at times, of a tool that gates and waits for memory, and of a small one.
    pub fn new(now_ms: i64, [shop, tool, small]: [&str; 3]) -> Self {
        let first_day = now_ms - DAYS * DAY_MS;
        let mut runs = Vec::new();
        for day in 0..DAYS {
            // Two hours after the same time as now, so the newest run is some hours old.
            let at = |minutes: i64| first_day + day * DAY_MS + (120 + minutes) * 60_000;
            // One got slower four days before the end, the other faster a week before it.
            let api = if day < DAYS - 4 { 116 } else { 152 };
            let web = if day < DAYS - 7 { 58 } else { 41 };
            let both = |wait: u64, by: u64| {
                [
                    ("test", "api", (wait + 1, wait + api + by), 60, 9.0),
                    ("test", "web", (wait + 1, wait + web), 20, 6.0),
                ]
            };
            let gate = |wait: u64, by: u64| {
                [
                    ("lint", "lint", (wait + 1, wait + 20), 0, 7.0),
                    ("typecheck", "typecheck", (wait + 1, wait + 26), 24, 8.0),
                    ("test", "fastgate", (wait + 26, wait + 206 + by), 80, 10.5),
                ]
            };
            let more = u64::try_from(day % 3).unwrap_or(0);
            let mut of_day = vec![
                run(shop, at(0), ("run api web", 4), &both(4, more)),
                run(shop, at(55), ("run api web", 12), &both(12, 2 * more)),
                run(tool, at(60), ("gate --all", 48), &gate(48, 3 * more)),
                run(
                    small,
                    at(130),
                    ("run rust", 0),
                    &[("test", "rust", (1, 32 + more), 20, 4.0)],
                ),
                run(tool, at(150), ("gate --all", 75), &gate(75, more)),
                run(shop, at(210), ("run api web", 6), &both(6, more)),
                run(small, at(300), ("run rust", 0), &[]),
                run(tool, at(310), ("gate --all", 40), &gate(40, 0)),
            ];
            // The same command again in the same state, which ran the tests of the tool again.
            let changed = WhyRan {
                changed: vec!["ignored-files".into()],
                name: Some("data/local.db".into()),
                ..WhyRan::new(WhyRan::CHANGED)
            };
            for (again, why) in [(4, changed), (7, WhyRan::new(WhyRan::NO_PASS))] {
                of_day[again].saved_ms = of_day[2].saved_ms;
                let tests = of_day[again].targets.last_mut();
                tests.expect("a gate runs its tests").why_ran = Some(why);
            }
            let earned = Reused {
                target: "rust".into(),
                origin: of_day[3].id.clone(),
                saved: Some(of_day[3].targets[0].wall),
                saved_bytes: Some(300_000_000),
            };
            of_day[6].reused.push(earned);
            if day % 4 == 1 {
                // Green and then red in one state.
                of_day[1].saved_ms = of_day[0].saved_ms;
                let cause = (
                    "orders::two_at_once",
                    "timed out after 5s waiting for the lock",
                );
                let again = of_day.remove(1);
                of_day.insert(1, red(again, 0, cause));
            }
            if day == 9 || day == 12 {
                let cause = ("orders::create", "expected status 201, found 500");
                let last = of_day.remove(5);
                of_day.insert(5, red(last, 0, cause));
            }
            if day >= DAYS - 4 {
                for run in &mut of_day {
                    run.fastgate = VERSIONS[0].into();
                }
            }
            runs.extend(of_day);
        }
        runs.sort_by_key(|run| run.started_ms);
        Self { runs, now_ms }
    }

    /// Those of one project, or of every one, that began from the first of these moments on and
    /// before the second.
    #[must_use]
    pub fn of(&self, project: Option<&str>, (since_ms, until_ms): (i64, i64)) -> Self {
        let asked = |run: &&Command| {
            let in_time = (since_ms..until_ms).contains(&run.started_ms);
            in_time && project.is_none_or(|project| project == run.project)
        };
        Self {
            runs: self.runs.iter().filter(asked).cloned().collect(),
            now_ms: self.now_ms,
        }
    }

    /// Those of one version of fastgate.
    #[must_use]
    pub fn by(&self, fastgate: &str) -> Self {
        let asked = |run: &&Command| run.fastgate == fastgate;
        Self {
            runs: self.runs.iter().filter(asked).cloned().collect(),
            now_ms: self.now_ms,
        }
    }

    /// The same with two of three runs that do not say where their time went.
    #[must_use]
    pub fn untold(mut self) -> Self {
        for (at, run) in self.runs.iter_mut().enumerate() {
            if at % 3 > 0 {
                run.parts = Err("a fastgate before 0.1.200 did not record it".to_owned());
            }
        }
        self
    }

    /// The same with one of four runs in which nobody measured the processor time of a target.
    #[must_use]
    pub fn unmeasured(mut self) -> Self {
        let runs = self.runs.iter_mut().step_by(4);
        for target in runs.flat_map(|run| &mut run.targets) {
            target.cpu = Err("no group counted it".to_owned());
        }
        self
    }

    pub fn versions() -> Vec<String> {
        VERSIONS.map(str::to_owned).to_vec()
    }

    fn all(&self) -> Vec<&Command> {
        self.runs.iter().collect()
    }

    fn days(&self) -> Vec<Day> {
        let first = self.now_ms - DAYS * DAY_MS;
        let day = |at: i64| Day {
            name: format!("day {at}"),
            from_ms: first + at * DAY_MS,
            until_ms: first + (at + 1) * DAY_MS,
        };
        (0..=DAYS).map(day).collect()
    }

    pub fn read(&self) -> Read {
        Read::of(&self.all())
    }

    pub fn summary(&self) -> Summary {
        summary(&self.all(), &Filter::default(), TOP)
    }

    pub fn findings(&self, most: usize) -> Findings {
        findings(&self.all(), &self.days(), most)
    }

    pub fn machine(&self) -> Machine {
        machine(&self.all(), TOP)
    }

    pub fn reuse(&self) -> Reuse {
        reuse(&self.all(), None, TOP)
    }

    pub fn failures(&self) -> Failures {
        failures(&self.all(), None, TOP)
    }

    pub fn compare(&self, after: &Self) -> Comparison {
        compare(&self.all(), &after.all(), None, TOP)
    }

    /// What the suggestion with this key can win in `project` over these runs. `most` gives the
    /// most one run can win and, when only a stopped run counts, the limit that stopped it.
    pub fn can_win(
        &self,
        project: &str,
        key: &str,
        most: Option<(Duration, Option<Duration>)>,
    ) -> Result<u64, NoTime> {
        let own = self.runs.iter().filter(|run| run.project == project);
        let costs = TargetCosts::of(&own.collect::<Vec<_>>());
        let most = most.map(|(of_a_run, stopped_at)| Most {
            of_a_run,
            stopped_at,
        });
        let won = costs.can_win(key, most)?;
        u64::try_from(won.as_millis()).map_err(|_| NoTime::Unknown)
    }
}
