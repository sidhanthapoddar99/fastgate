//! What a run held of the machine from its first wait to its end: each number of threads that it had,
//! since when, and what the queue counted of the machine's cores when it decided on it.

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::time::Duration;

/// Bound repeated lending and returns, since every queue look reads the record.
/// A continuous climb is already bounded by the machine's thread count.
const MOST: usize = 100;

/// A run that could use more threads looks for them every five seconds. After a longer gap between two
/// looks nobody knows what went on.
const LOOK_GAP_MS: u64 = 15_000;

/// The changes in the order in which they came.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Widths {
    pub entries: Vec<Width>,
    /// How many later changes had no room.
    pub left_out: u32,
    /// A service used a container engine whose CPU can be outside this grant.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub container_service: bool,
    /// When it had few threads although nothing but fastgate's own count kept it from more.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub few_threads: Vec<FewThreads>,
}

/// A time in which tests of a run waited for a thread while the cores and the memory for more of them
/// were free. No limit of the user, no other run and no other program held it back at any look.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct FewThreads {
    /// The first and the last of the looks that found it so, on the clock of the entries.
    pub from_ms: u64,
    pub until_ms: u64,
    /// The threads that it had, and the most that it could ever get.
    pub threads: u32,
    pub most: u32,
    /// The rest is what the last look found: the cores of the computer that nobody used,
    pub idle: Cores,
    /// the memory that was free,
    pub free_bytes: u64,
    /// and what one of its tests uses.
    pub test_bytes: u64,
}

/// What a run held from one moment on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Width {
    pub kind: Kind,
    /// When, in milliseconds: on the boot clock while the run goes, and since the command began once
    /// [`Widths::since`] was asked.
    pub at_ms: u64,
    pub threads: u32,
    pub memory_bytes: u64,
    /// Present together for grants split between the runner and external services.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runner_memory_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_memory_bytes: Option<u64>,
    /// `None` where the queue was not looked at, as when a run gives threads back.
    pub queue_saw: Option<Saw>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    /// It waits in the queue from here, and what the queue saw is the average over that wait.
    Waited,
    Started,
    /// Its threads became more or fewer while it ran.
    Changed,
    /// One that a newer fastgate wrote.
    #[serde(other)]
    Unknown,
}

/// What the queue counted of the machine's cores beside the run. `None`: no time was measured, as on
/// the first look after a while, or a run beside it has no counter of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Saw {
    /// The threads that the other runs hold.
    pub granted: Cores,
    /// The cores that those runs keep busy.
    pub busy: Option<Cores>,
    /// The threads that count in full although nobody uses them yet, because a run has just begun.
    pub starting: Option<Cores>,
    /// The cores that programs outside fastgate keep busy.
    pub others: Option<Cores>,
}

/// A number of cores to two decimals.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Cores(u32);

impl Cores {
    pub fn of(cores: f64) -> Self {
        // A number that is too large, or none, ends at the nearest that fits.
        Self((cores * 100.0).round() as u32)
    }

    pub fn number(self) -> f64 {
        f64::from(self.0) / 100.0
    }
}

impl Serialize for Cores {
    fn serialize<S: Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        to.serialize_f64(self.number())
    }
}

impl<'de> Deserialize<'de> for Cores {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        f64::deserialize(from).map(Self::of)
    }
}

impl Widths {
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty() && self.few_threads.is_empty()
    }

    /// Adds what the run holds now.
    pub fn push(&mut self, width: Width) {
        let climbing = self.left_out == 0
            && width.kind == Kind::Changed
            && self
                .entries
                .last()
                .is_some_and(|last| last.threads < width.threads);
        match self.entries.len() < MOST || climbing {
            true => self.entries.push(width),
            false => self.left_out = self.left_out.saturating_add(1),
        }
    }

    /// Adds the moment of a look that found few threads. With `goes_on`, the look before it found the
    /// same, so the time between them counts too.
    pub fn push_few(&mut self, look: FewThreads, goes_on: bool) {
        let same = |last: &&mut FewThreads| {
            goes_on
                && (last.threads, last.most) == (look.threads, look.most)
                && look.until_ms.saturating_sub(last.until_ms) <= LOOK_GAP_MS
        };
        if let Some(last) = self.few_threads.last_mut().filter(same) {
            let from_ms = last.from_ms;
            *last = FewThreads { from_ms, ..look };
        } else if self.few_threads.len() < MOST {
            self.few_threads.push(look);
        }
    }

    /// Whether nothing but the run itself was at work at any look of the queue: no other run held a
    /// thread, and programs outside fastgate kept less than a quarter of its `most` threads busy. That
    /// leaves enough cores for work that mostly uses one. At least one look must have measured them.
    pub fn beside_nobody(&self, most: u32) -> bool {
        let looks = || self.entries.iter().filter_map(|width| width.queue_saw);
        let quiet = |saw: Saw| {
            let busy = saw.others.map_or(0.0, Cores::number);
            saw.granted.number() == 0.0 && busy * 4.0 < f64::from(most)
        };
        self.left_out == 0 && looks().all(quiet) && looks().any(|saw| saw.others.is_some())
    }

    /// When the last change took threads away, on the clock of the entries. `None` when it gave some,
    /// or when nobody can tell because there was no room for it.
    pub fn narrowed_at(&self) -> Option<u64> {
        let (last, before) = self.entries.split_last()?;
        let fewer = last.threads < before.last()?.threads;
        (fewer && self.left_out == 0).then_some(last.at_ms)
    }

    /// Whether it says what the run held at each moment from its start on.
    pub fn is_whole(&self) -> bool {
        let known = |width: &Width| width.kind != Kind::Unknown;
        self.left_out == 0 && self.started().is_some() && self.entries.iter().all(known)
    }

    fn started(&self) -> Option<&Width> {
        self.entries.iter().find(|w| w.kind == Kind::Started)
    }

    /// The threads that the run was allowed, each number with the times from and until which it held,
    /// for a command that ended `whole` after it began. In line it was allowed none.
    pub fn allowed(&self, whole: Duration) -> impl Iterator<Item = (Duration, Duration, u32)> {
        let at = |width: &Width| Duration::from_millis(width.at_ms);
        let until = self.entries.iter().skip(1).map(at).chain([whole]);
        let held = self.entries.iter().zip(until);
        held.filter(|(width, _)| width.kind != Kind::Waited)
            .map(move |(width, until)| (at(width), until, width.threads))
    }

    /// The fewest and the most threads that the run was allowed.
    pub fn least_and_most(&self) -> Option<(u32, u32)> {
        let held = || self.allowed(Duration::MAX).map(|(_, _, threads)| threads);
        held().min().zip(held().max())
    }

    /// The threads that the run was allowed times how long it was allowed them, added up, for a
    /// command that took `whole` and was `past_wait` of that not in line. What it did before its
    /// start counts with the threads that it started on. `None` when a change is missing.
    pub fn thread_time(&self, past_wait: Duration, whole: Duration) -> Option<Duration> {
        let first = self.started().filter(|_| self.is_whole())?.threads;
        let (mut more, mut fewer) = (Duration::ZERO, Duration::ZERO);
        for (from, until, threads) in self.allowed(whole) {
            let time = until.saturating_sub(from);
            let beyond = time.saturating_mul(threads.saturating_sub(first));
            let below = time.saturating_mul(first.saturating_sub(threads));
            more = more.saturating_add(beyond);
            fewer = fewer.saturating_add(below);
        }
        let all = past_wait.saturating_mul(first).saturating_add(more);
        Some(all.saturating_sub(fewer))
    }

    /// As [`Self::thread_time`], from the start until `now_ms` on the clock of the entries, for a run
    /// that still goes on.
    pub fn thread_time_until(&self, now_ms: u64) -> Option<Duration> {
        let began = self.started()?.at_ms;
        let whole = Duration::from_millis(now_ms.saturating_sub(began));
        let run = self.clone().since(began);
        let time = |(from, until, _): (Duration, Duration, u32)| until.saturating_sub(from);
        let past_wait = run.allowed(whole).map(time).sum();
        run.thread_time(past_wait, whole)
    }

    /// Adds what a later grant of the same command held.
    pub fn join(&mut self, later: Self) {
        self.container_service |= later.container_service;
        let room = MOST.saturating_sub(self.few_threads.len());
        let few = later.few_threads.into_iter().take(room);
        self.few_threads.extend(few);
        later.entries.into_iter().for_each(|width| self.push(width));
        self.left_out = self.left_out.saturating_add(later.left_out);
    }

    /// The same with each time counted from `began_ms` on the clock that they were taken on.
    pub fn since(mut self, began_ms: u64) -> Self {
        for width in &mut self.entries {
            width.at_ms = width.at_ms.saturating_sub(began_ms);
        }
        for few in &mut self.few_threads {
            few.from_ms = few.from_ms.saturating_sub(began_ms);
            few.until_ms = few.until_ms.saturating_sub(began_ms);
        }
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn width(at_ms: u64) -> Width {
        Width {
            kind: Kind::Changed,
            at_ms,
            threads: 3,
            memory_bytes: 4096,
            runner_memory_bytes: None,
            service_memory_bytes: None,
            queue_saw: Some(Saw {
                granted: Cores::of(5.0),
                busy: Some(Cores::of(2.346)),
                starting: Some(Cores::of(0.0)),
                others: None,
            }),
        }
    }

    #[test]
    fn cores_have_two_decimals_and_what_is_unknown_is_null() {
        let told = serde_json::to_value(width(7)).expect("it serializes");
        let expected = serde_json::json!({
            "kind": "changed", "at_ms": 7, "threads": 3, "memory_bytes": 4096,
            "queue_saw": {"granted": 5.0, "busy": 2.35, "starting": 0.0, "others": null},
        });
        assert_eq!(told, expected);
        let read: Width = serde_json::from_value(told).expect("it reads");
        assert_eq!(read, width(7));
        let newer = serde_json::from_str::<Kind>("\"of-a-later-version\"");
        assert_eq!(newer.expect("it reads"), Kind::Unknown);
    }

    #[test]
    fn a_run_that_changes_without_end_keeps_the_first_and_counts_the_rest() {
        let mut widths = Widths::default();
        (0..MOST as u64 + 5).for_each(|at| widths.push(width(at)));
        assert_eq!((widths.entries.len(), widths.left_out), (MOST, 5));
        assert_eq!(widths.entries.last().expect("the last").at_ms, 99);
        let mut two = Widths::default();
        two.push(width(3));
        two.join(widths);
        let ends = [&two.entries[0], &two.entries[1], &two.entries[MOST - 1]];
        assert_eq!(ends.map(|width| width.at_ms), [3, 0, 98]);
        assert_eq!((two.entries.len(), two.left_out), (MOST, 6));
    }

    /// What a run held that had these numbers of threads, each from this second on. It is in line
    /// while it has none.
    fn held(threads: &[(u64, u32)]) -> Widths {
        let mut widths = Widths::default();
        let mut kind = Kind::Waited;
        for &(second, threads) in threads {
            kind = match (threads, kind) {
                (0, _) => Kind::Waited,
                (_, Kind::Waited) => Kind::Started,
                _ => Kind::Changed,
            };
            widths.push(Width {
                kind,
                threads,
                ..width(second * 1000)
            });
        }
        widths
    }

    /// The thread-seconds of a run that took 100 s, this many of them in line.
    fn thread_seconds(widths: &Widths, in_line: u64) -> Option<u64> {
        let secs = Duration::from_secs;
        let time = widths.thread_time(secs(100 - in_line), secs(100));
        time.map(|time| time.as_secs())
    }

    #[test]
    fn each_number_of_threads_counts_for_as_long_as_the_run_had_it() {
        // 4 for 30 s and 12 for 60 s.
        let grows = held(&[(0, 0), (10, 4), (40, 12)]);
        assert_eq!(thread_seconds(&grows, 10), Some(120 + 720));
        // 12 for 30 s and 4 for 60 s.
        let shrinks = held(&[(0, 0), (10, 12), (40, 4)]);
        assert_eq!(thread_seconds(&shrinks, 10), Some(360 + 240));
        assert_eq!(shrinks.least_and_most(), Some((4, 12)));
        // 4 for 90 s, as its threads at the start times the time past the line.
        let same = held(&[(0, 0), (10, 4)]);
        assert_eq!(thread_seconds(&same, 10), Some(360));
        // The 3 s before it stood in line count with the threads that it started on.
        let late = held(&[(3, 0), (10, 4), (40, 12)]);
        assert_eq!(thread_seconds(&late, 7), Some(12 + 120 + 720));
    }

    #[test]
    fn a_run_that_goes_on_counts_its_threads_from_its_start_until_now() {
        // On the boot clock: in line from 1000 s, 4 from 1010 s and 12 from 1040 s on.
        let began = held(&[(1000, 0), (1010, 4)]);
        assert_eq!(began.thread_time_until(1_010_000), Some(Duration::ZERO));
        let time = began.thread_time_until(1_030_000);
        assert_eq!(time, Some(Duration::from_secs(80)));
        let grows = held(&[(1000, 0), (1010, 4), (1040, 12)]);
        let time = grows.thread_time_until(1_100_000);
        assert_eq!(time, Some(Duration::from_secs(120 + 720)));
        // 20 s in line once more, and then 2 for 40 s.
        let twice = held(&[(1000, 0), (1010, 4), (1040, 0), (1060, 2)]);
        let time = twice.thread_time_until(1_100_000);
        assert_eq!(time, Some(Duration::from_secs(120 + 80)));
        // Nobody can tell of a run in line, nor of one whose record has a gap.
        assert_eq!(held(&[(1000, 0)]).thread_time_until(1_100_000), None);
        let mut cut = grows;
        cut.left_out = 1;
        assert_eq!(cut.thread_time_until(1_100_000), None);
    }

    #[test]
    fn a_second_wait_in_line_counts_for_nothing() {
        // 4 for 30 s, then 20 s in line, and 2 for 40 s.
        let twice = held(&[(0, 0), (10, 4), (40, 0), (60, 2)]);
        assert_eq!(thread_seconds(&twice, 30), Some(120 + 80));
        let spans: Vec<_> = twice.allowed(Duration::from_secs(100)).collect();
        let secs = |from, until, threads: u32| {
            let at = Duration::from_secs;
            (at(from), at(until), threads)
        };
        assert_eq!(spans, [secs(10, 40, 4), secs(60, 100, 2)]);
    }

    #[test]
    fn a_record_with_a_gap_gives_no_thread_time() {
        let whole = held(&[(0, 0), (10, 4), (40, 12)]);
        assert!(whole.is_whole());
        let mut cut = whole.clone();
        cut.left_out = 1;
        let mut newer = whole;
        newer.entries[2].kind = Kind::Unknown;
        let only_waited = held(&[(0, 0)]);
        assert_eq!(only_waited.least_and_most(), None);
        for widths in [cut, newer, only_waited, Widths::default()] {
            assert!(!widths.is_whole(), "{widths:?}");
            assert_eq!(thread_seconds(&widths, 10), None, "{widths:?}");
        }
    }

    #[test]
    fn a_wide_machine_keeps_the_whole_climb_one_thread_at_a_time() {
        let mut widths = Widths::default();
        for threads in 1..=256 {
            widths.push(Width {
                threads,
                ..width(u64::from(threads))
            });
        }
        let mut joined = Widths::default();
        joined.join(widths);
        assert_eq!(joined.left_out, 0);
        assert!(joined.entries.iter().map(|w| w.threads).eq(1..=256));
    }

    #[test]
    fn times_count_from_the_begin_of_the_command() {
        let mut widths = Widths::default();
        [90, 100, 350]
            .into_iter()
            .for_each(|at| widths.push(width(at)));
        widths.push_few(few(150, 2), false);
        let widths = widths.since(100);
        let at: Vec<_> = widths.entries.iter().map(|w| w.at_ms).collect();
        assert_eq!(at, [0, 0, 250]);
        assert_eq!(widths.few_threads, [few(50, 2)]);
    }

    /// A look at this time that found so few threads.
    fn few(at_ms: u64, threads: u32) -> FewThreads {
        FewThreads {
            from_ms: at_ms,
            until_ms: at_ms,
            threads,
            most: 16,
            idle: Cores::of(12.0),
            free_bytes: 1 << 34,
            test_bytes: 1 << 29,
        }
    }

    #[test]
    fn a_look_makes_the_time_of_the_look_before_it_longer() {
        let mut widths = Widths::default();
        for (at_ms, threads, goes_on) in [
            (1_000, 2, false),
            (6_000, 2, true),
            (11_000, 2, true),
            // A look between these two found something else.
            (20_000, 2, false),
            (25_000, 3, true),
            // Nobody looked for more than 15 s.
            (40_001, 3, true),
        ] {
            widths.push_few(few(at_ms, threads), goes_on);
        }
        let times = widths.few_threads.iter();
        let times: Vec<_> = times.map(|few| (few.from_ms, few.until_ms)).collect();
        let expected = [
            (1_000, 11_000),
            (20_000, 20_000),
            (25_000, 25_000),
            (40_001, 40_001),
        ];
        assert_eq!(times, expected);
        let text = serde_json::to_string(&widths).expect("it serializes");
        assert_eq!(
            serde_json::from_str::<Widths>(&text).expect("it reads"),
            widths
        );
        let before = r#"{"entries":[],"left_out":0}"#;
        let read: Widths = serde_json::from_str(before).expect("an older record reads");
        assert_eq!(read, Widths::default());
        assert_eq!(serde_json::to_string(&read).expect("it serializes"), before);
    }

    #[test]
    fn the_times_with_few_threads_are_bounded_also_when_two_grants_are_joined() {
        let mut widths = Widths::default();
        (0..MOST as u64 + 5).for_each(|at| widths.push_few(few(at, 2), false));
        assert_eq!(widths.few_threads.len(), MOST);
        let mut two = Widths::default();
        two.push_few(few(7, 1), false);
        two.join(widths);
        assert_eq!(two.few_threads.len(), MOST);
        assert_eq!(
            (two.few_threads[0], two.few_threads[1]),
            (few(7, 1), few(0, 2))
        );
    }

    #[test]
    fn a_run_is_beside_nobody_when_every_look_saw_it_alone_and_one_saw_the_cores() {
        let saw = |granted: f64, others: Option<f64>| Saw {
            granted: Cores::of(granted),
            busy: None,
            starting: None,
            others: others.map(Cores::of),
        };
        let beside = |looks: &[Option<Saw>]| {
            let mut widths = Widths::default();
            for queue_saw in looks {
                widths.push(Width {
                    queue_saw: *queue_saw,
                    ..width(0)
                });
            }
            widths.beside_nobody(16)
        };
        let quiet = Some(saw(0.0, Some(3.9)));
        assert!(beside(&[quiet, None, Some(saw(0.0, None))]));
        assert!(!beside(&[None]), "nobody looked");
        assert!(
            !beside(&[Some(saw(0.0, None))]),
            "nobody measured the cores"
        );
        assert!(!beside(&[quiet, Some(saw(1.0, Some(0.0)))]), "another run");
        assert!(
            !beside(&[quiet, Some(saw(0.0, Some(4.0)))]),
            "other programs"
        );
    }
}
