//! The sums of each local hour of the last 7 days and of each kept day, per starter and project,
//! narrowed runs apart, read from the hours' summaries with the queued commands added; the hours
//! of a day are added into it here.

use super::{Ages, HOUR_DAYS, Summed};
use crate::commands::read::{duration, unsigned};
use rusqlite::{Connection, Row, params};
use std::cmp::Reverse;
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

/// The hours of the last [`HOUR_DAYS`] days, and every older day, up to today. A day after today
/// was written while the clock was ahead, and is not read until it comes.
const SQL: &str = "SELECT age, day, CASE WHEN age < ?2 THEN hour END AS h, starter, project,
     narrowed,
     sum(runs), sum(passed), sum(failed), sum(not_run), sum(interrupted), sum(whole_ns),
     sum(waited_ns), sum(built_ns), sum(tested_ns), sum(parts_unknown), sum(tests),
     sum(tests_unknown), sum(reused), sum(saved_ns), sum(saved_unknown), sum(cpu_ns),
     sum(cpu_unknown), max(reserved_most), sum(reserved_unknown), max(peak_most),
     sum(peak_unknown), sum(waited_memory), min(oldest_ms)
   FROM (SELECT CAST(julianday(?1) - julianday(day) AS INTEGER) AS age, * FROM hour_sum
     WHERE day <= ?1)
   GROUP BY age, h, starter, project, narrowed";

/// The sums from column `at` on.
fn sums(row: &Row<'_>, at: usize) -> rusqlite::Result<Sums> {
    let count =
        |n: usize| Ok::<_, rusqlite::Error>(row.get::<_, Option<i64>>(at + n)?.map_or(0, unsigned));
    let time = |n: usize| duration(row, at + n).map(Option::unwrap_or_default);
    let most =
        |n: usize| Ok::<_, rusqlite::Error>(row.get::<_, Option<i64>>(at + n)?.map(unsigned));
    Ok(Sums {
        runs: count(0)?,
        passed: count(1)?,
        failed: count(2)?,
        not_run: count(3)?,
        interrupted: count(4)?,
        whole: time(5)?,
        waited: time(6)?,
        built: time(7)?,
        tested: time(8)?,
        parts_unknown: count(9)?,
        tests: count(10)?,
        tests_unknown: count(11)?,
        reused: count(12)?,
        saved: time(13)?,
        saved_unknown: count(14)?,
        cpu: time(15)?,
        cpu_unknown: count(16)?,
        reserved_most: most(17)?,
        reserved_unknown: count(18)?,
        peak_most: most(19)?,
        peak_unknown: count(20)?,
        waited_memory: count(21)?,
    })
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

/// The order the buckets are taken in: newest first, the hours of a day before the day.
type Order = (u32, Reverse<Option<u8>>, String, String, bool);

pub(super) fn read(
    conn: &Connection,
    ages: &mut Ages,
    (stored, queued): Summed<'_>,
    most: usize,
) -> rusqlite::Result<Lists> {
    let mut found: BTreeMap<Order, (Bucket, i64)> = BTreeMap::new();
    if stored {
        read_stored(conn, ages.today(), &mut found)?;
    }
    for (key, hour) in &queued.hours {
        let Some(age) = ages.of(conn, &key.day)? else {
            continue;
        };
        let bucket = Bucket {
            age,
            day: key.day.clone(),
            hour: (age < HOUR_DAYS).then_some(key.hour),
            starter: key.starter.clone(),
            project: key.project.clone(),
            narrowed: key.narrowed,
            sums: hour.sums.clone(),
        };
        match found.entry(order(&bucket)) {
            std::collections::btree_map::Entry::Occupied(mut at) => {
                let (kept, oldest) = at.get_mut();
                kept.sums.add(&bucket.sums);
                *oldest = (*oldest).min(hour.oldest_ms);
            }
            std::collections::btree_map::Entry::Vacant(at) => {
                at.insert((bucket, hour.oldest_ms));
            }
        }
    }
    let mut lists = Lists::default();
    for (bucket, oldest) in found.into_values() {
        lists.oldest_ms = Some(lists.oldest_ms.map_or(oldest, |o| o.min(oldest)));
        lists.take(bucket, most);
    }
    lists.days.sort_by_key(day_key);
    Ok(lists)
}

fn read_stored(
    conn: &Connection,
    today: &str,
    found: &mut BTreeMap<Order, (Bucket, i64)>,
) -> rusqlite::Result<()> {
    let mut statement = conn.prepare_cached(SQL)?;
    let mut rows = statement.query(params![today, HOUR_DAYS])?;
    while let Some(row) = rows.next()? {
        let bucket = Bucket {
            age: row.get(0)?,
            day: row.get(1)?,
            hour: row.get(2)?,
            starter: row.get(3)?,
            project: row.get(4)?,
            narrowed: row.get(5)?,
            sums: sums(row, 6)?,
        };
        found.insert(order(&bucket), (bucket, row.get(28)?));
    }
    Ok(())
}

fn order(b: &Bucket) -> Order {
    let (starter, project) = (b.starter.clone(), b.project.clone());
    (b.age, Reverse(b.hour), starter, project, b.narrowed)
}

fn day_key(b: &Bucket) -> DayKey {
    (b.age, b.starter.clone(), b.project.clone(), b.narrowed)
}

impl Lists {
    /// Keeps a bucket that comes newest first while there is room, and adds an hour into its day.
    fn take(&mut self, bucket: Bucket, most: usize) {
        if bucket.hour.is_none() {
            return self.keep_day(bucket, most);
        }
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

    fn keep_day(&mut self, bucket: Bucket, most: usize) {
        match self.days.len() < most {
            true => self.days.push(bucket),
            false => self.left_out += 1,
        }
    }
}
