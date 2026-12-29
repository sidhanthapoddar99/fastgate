//! The sums of each local hour of the last 7 days and of each kept day, per starter and project,
//! narrowed runs apart, read from the hours' summaries with the queued commands added; the hours
//! of a day are added into it here, and the starters' range counts come out of the same pass.

mod scan;

use super::Summed;
use crate::commands::read::Ages;
use rusqlite::Connection;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Duration;

/// One hour or day of one starter in one project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bucket {
    /// Days before today, by the local calendar, and the day itself as `YYYY-MM-DD`.
    pub age: u32,
    pub day: String,
    /// The local hour, 0 to 23, in an hour bucket; `None` in a day bucket.
    pub hour: Option<u8>,
    /// The agent's name, or `person`, `ci`, `script`, `unknown`.
    pub starter: String,
    pub project: String,
    /// Its commands were given `--filter` or `--case`.
    pub narrowed: bool,
    pub sums: Sums,
}

/// What the commands of one bucket add up to. A sum leaves out the commands its `_unknown` counts,
/// so it is a floor while that is not zero.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Sums {
    pub runs: u64,
    pub passed: u64,
    pub failed: u64,
    pub not_run: u64,
    pub interrupted: u64,
    pub whole: Duration,
    pub waited: Duration,
    pub built: Duration,
    pub tested: Duration,
    pub parts_unknown: u64,
    /// Test cases run, from the targets' own counts.
    pub tests: u64,
    pub tests_unknown: u64,
    /// Targets that used an earlier pass and the time that saved; `saved_unknown` counts targets.
    pub reused: u64,
    pub saved: Duration,
    pub saved_unknown: u64,
    pub cpu: Duration,
    pub cpu_unknown: u64,
    /// The largest grant of one command and the largest peak of one target. `None`: none known.
    pub reserved_most: Option<u64>,
    pub reserved_unknown: u64,
    pub peak_most: Option<u64>,
    pub peak_unknown: u64,
    /// Commands whose longest wait was for memory.
    pub waited_memory: u64,
}

impl Sums {
    pub(crate) fn add(&mut self, o: &Self) {
        let counts = [
            (&mut self.runs, o.runs),
            (&mut self.passed, o.passed),
            (&mut self.failed, o.failed),
            (&mut self.not_run, o.not_run),
            (&mut self.interrupted, o.interrupted),
            (&mut self.parts_unknown, o.parts_unknown),
            (&mut self.tests, o.tests),
            (&mut self.tests_unknown, o.tests_unknown),
            (&mut self.reused, o.reused),
            (&mut self.saved_unknown, o.saved_unknown),
            (&mut self.cpu_unknown, o.cpu_unknown),
            (&mut self.reserved_unknown, o.reserved_unknown),
            (&mut self.peak_unknown, o.peak_unknown),
            (&mut self.waited_memory, o.waited_memory),
        ];
        for (sum, n) in counts {
            *sum += n;
        }
        let times = [
            (&mut self.whole, o.whole),
            (&mut self.waited, o.waited),
            (&mut self.built, o.built),
            (&mut self.tested, o.tested),
            (&mut self.saved, o.saved),
            (&mut self.cpu, o.cpu),
        ];
        for (sum, t) in times {
            *sum += t;
        }
        self.reserved_most = self.reserved_most.max(o.reserved_most);
        self.peak_most = self.peak_most.max(o.peak_most);
    }
}

/// The starter counts accumulated for one age band and one view (full runs only or every run).
#[derive(Debug, Default, Clone, Copy)]
pub(super) struct CountBand {
    pub(super) runs: u64,
    pub(super) failed: u64,
    pub(super) in_session: u64,
    pub(super) everything: u64,
    pub(super) no_cache: u64,
    pub(super) args_unknown: u64,
    pub(super) same_again: u64,
}

impl CountBand {
    fn add_numbers(&mut self, numbers: [u64; 6], same_again: u64) {
        let [runs, failed, in_session, everything, no_cache, args_unknown] = numbers;
        self.runs += runs;
        self.failed += failed;
        self.in_session += in_session;
        self.everything += everything;
        self.no_cache += no_cache;
        self.args_unknown += args_unknown;
        self.same_again += same_again;
    }

    pub(super) fn add(&mut self, o: &Self) {
        self.runs += o.runs;
        self.failed += o.failed;
        self.in_session += o.in_session;
        self.everything += o.everything;
        self.no_cache += o.no_cache;
        self.args_unknown += o.args_unknown;
        self.same_again += o.same_again;
    }
}

/// Starter counts gathered during the single scan of `hour_sum`, split into four disjoint age
/// bands (`<1`, `1..7`, `7..30`, `30..kept`) and two views (`[full runs, every run]`).
#[derive(Default)]
pub(super) struct StarterCounts {
    pub(super) by: BTreeMap<String, [[CountBand; 2]; 4]>,
}

impl StarterCounts {
    pub(super) fn add(
        &mut self,
        age: u32,
        kept: u32,
        (starter, narrowed): (&str, bool),
        numbers: [u64; 6],
        again: [u64; 2],
    ) {
        let Some(band) = band_of(age, kept) else {
            return;
        };
        let bands = match self.by.get_mut(starter) {
            Some(bands) => bands,
            None => self.by.entry(starter.to_owned()).or_default(),
        };
        let views = &mut bands[band];
        if !narrowed {
            views[0].add_numbers(numbers, again[0]);
        }
        views[1].add_numbers(numbers, again[1]);
    }
}

fn band_of(age: u32, kept: u32) -> Option<usize> {
    if age < 1 {
        Some(0)
    } else if age < 7 {
        Some(1)
    } else if age < 30 {
        Some(2)
    } else if kept > 30 && age < kept {
        Some(3)
    } else {
        None
    }
}

/// The two lists, bounded, with what the bound left out.
#[derive(Default)]
pub(super) struct Lists {
    pub(super) hours: Vec<Bucket>,
    pub(super) days: Vec<Bucket>,
    pub(super) left_out: u64,
    pub(super) oldest_ms: Option<i64>,
    /// Where each day of the hour buckets is in `days`, and the days that found no room.
    day_at: HashMap<DayKey, usize>,
    dropped: HashSet<DayKey>,
}

/// A day of one starter in one project, narrowed or not.
type DayKey = (u32, String, String, bool);

pub(super) fn read(
    conn: &Connection,
    ages: &mut Ages,
    summed: Summed<'_>,
    (most, kept): (usize, u32),
) -> rusqlite::Result<(Lists, StarterCounts)> {
    scan::read(conn, ages, summed, (most, kept))
}

fn day_key(b: &Bucket) -> DayKey {
    (b.age, b.starter.clone(), b.project.clone(), b.narrowed)
}

impl Lists {
    pub(super) fn note_oldest(&mut self, oldest_ms: i64) {
        self.oldest_ms = Some(self.oldest_ms.map_or(oldest_ms, |o| o.min(oldest_ms)));
    }

    /// Keeps an hour bucket that comes newest first while there is room, and adds it into its day.
    pub(super) fn take_hour(&mut self, bucket: Bucket, most: usize) {
        let key = day_key(&bucket);
        if let Some(&at) = self.day_at.get(&key) {
            self.days[at].sums.add(&bucket.sums);
        } else if self.days.len() < most {
            self.day_at.insert(key, self.days.len());
            self.days.push(Bucket {
                hour: None,
                ..bucket.clone()
            });
        } else if self.dropped.insert(key) {
            self.left_out += 1;
        }
        match self.hours.len() < most {
            true => self.hours.push(bucket),
            false => self.left_out += 1,
        }
    }

    pub(super) fn keep_day(&mut self, bucket: Bucket, most: usize) {
        match self.days.len() < most {
            true => self.days.push(bucket),
            false => self.left_out += 1,
        }
    }

    pub(super) fn finish(&mut self) {
        self.days.sort_by(|a, b| {
            a.age
                .cmp(&b.age)
                .then_with(|| a.starter.cmp(&b.starter))
                .then_with(|| a.project.cmp(&b.project))
                .then_with(|| a.narrowed.cmp(&b.narrowed))
        });
    }
}
