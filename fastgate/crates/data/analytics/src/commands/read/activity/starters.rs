//! What each starter did over the last 1, 7 and 30 days and over all that are kept: runs, sessions,
//! the time between a session's runs, how many runs a failure took to pass, and runs that repeated
//! a pass. Counts come from the single `hour_sum` scan in `buckets`; sessions and spreads are each
//! scanned once across the widest range and folded into every range their days belong to.

use super::buckets::{CountBand, StarterCounts};
use super::{Ages, Summed};
use crate::commands::read::unsigned;
use crate::commands::sums::spread::{median, middle_of};
use rusqlite::{Connection, params};
use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

/// The ranges, in days back from today, today included. The longest one takes all `kept` days.
fn ranges(kept: u32) -> Vec<u32> {
    let mut out = vec![1, 7, 30];
    if kept > 30 {
        out.push(kept);
    }
    out
}

/// One starter over one range.
#[derive(Debug, Clone, PartialEq)]
pub struct StarterSums {
    /// 1, 7, 30 or all that are kept: today, or today and the days before it.
    pub days: u32,
    pub starter: String,
    /// `false`: its full runs only; `true`: every run, narrowed ones included.
    pub narrowed: bool,
    pub runs: u64,
    pub failed: u64,
    /// Distinct agent sessions, and the runs that have one. `None` when no run recorded one.
    pub sessions: Option<u64>,
    pub runs_in_sessions: u64,
    /// About the median time between two runs of one session that follow each other: the middle
    /// of the bucket the median falls in, within a tenth of it.
    pub gap: Option<Duration>,
    /// The median number of runs from a failed run to the next passed one, in the same session and
    /// project, the pass included. `None` when no failed run was followed by a pass.
    pub to_green: Option<f64>,
    /// Runs whose arguments ask for everything, for no reuse, and runs whose arguments were not
    /// recorded.
    pub everything: u64,
    pub no_cache: u64,
    pub args_unknown: u64,
    /// Runs that followed a passed run of the same session, project, commit and arguments.
    pub same_again: u64,
}

/// One starter in one range, without narrowed runs or with them, while its numbers are gathered.
#[derive(Default)]
struct View {
    counts: CountBand,
    sessions: u64,
    gaps: BTreeMap<i64, u64>,
    greens: BTreeMap<i64, u64>,
}

impl View {
    fn sums(&self, days: u32, (starter, narrowed): (&str, bool)) -> StarterSums {
        let spread = |b: &BTreeMap<i64, u64>| b.iter().map(|(k, n)| (*k, *n)).collect::<Vec<_>>();
        let c = &self.counts;
        StarterSums {
            days,
            starter: starter.to_owned(),
            narrowed,
            runs: c.runs,
            failed: c.failed,
            sessions: (c.in_session > 0).then_some(self.sessions),
            runs_in_sessions: c.in_session,
            gap: median(&spread(&self.gaps), middle_of)
                .map(|ms| Duration::from_secs_f64(ms / 1000.0)),
            #[allow(clippy::cast_precision_loss)]
            to_green: median(&spread(&self.greens), |runs| runs as f64),
            everything: c.everything,
            no_cache: c.no_cache,
            args_unknown: c.args_unknown,
            same_again: c.same_again,
        }
    }
}

/// Each starter's two views in one range: `[full runs, every run]`.
type Views = BTreeMap<String, [View; 2]>;

/// Where a fold's numbers go: the fold over full runs only is the first view.
fn view_of(full_only: bool) -> usize {
    usize::from(!full_only)
}

pub(super) fn read(
    conn: &Connection,
    ages: &mut Ages,
    (stored, queued): Summed<'_>,
    (kept, counts): (u32, StarterCounts),
) -> rusqlite::Result<Vec<StarterSums>> {
    let ranges = ranges(kept);
    let max_days = *ranges.last().unwrap_or(&30);
    let back = format!("-{} days", max_days - 1);
    let today = ages.today().to_owned();
    let mut by_range: Vec<Views> = (0..ranges.len()).map(|_| Views::new()).collect();
    apply_counts(counts, &mut by_range);
    read_sessions(
        conn,
        ages,
        (&today, &back),
        (&ranges, max_days),
        (stored, queued),
        &mut by_range,
    )?;
    read_spreads(
        conn,
        ages,
        (&today, &back),
        (&ranges, max_days),
        (stored, queued),
        &mut by_range,
    )?;
    let mut out = Vec::new();
    for (&days, by) in ranges.iter().zip(&by_range) {
        for (starter, views) in by {
            for (view, narrowed) in views.iter().zip([false, true]) {
                if view.counts.runs > 0 {
                    out.push(view.sums(days, (starter, narrowed)));
                }
            }
        }
    }
    Ok(out)
}

/// Prefix-sums the four disjoint age bands into each range's views.
fn apply_counts(counts: StarterCounts, by_range: &mut [Views]) {
    for (starter, bands) in counts.by {
        let mut running = [CountBand::default(); 2];
        for (range_views, band) in by_range.iter_mut().zip(bands) {
            running[0].add(&band[0]);
            running[1].add(&band[1]);
            if running[0].runs > 0 || running[1].runs > 0 {
                let views = range_views.entry(starter.clone()).or_default();
                views[0].counts = running[0];
                views[1].counts = running[1];
            }
        }
    }
}

/// Caches the most recent day's age during a scan along a `(day, ...)` primary key.
#[derive(Default)]
struct DayAge {
    last: String,
    age: Option<u32>,
}

impl DayAge {
    fn of(
        &mut self,
        conn: &Connection,
        ages: &mut Ages,
        day: &str,
    ) -> rusqlite::Result<Option<u32>> {
        if self.last != day {
            self.last.clear();
            self.last.push_str(day);
            self.age = ages.of(conn, day)?;
        }
        Ok(self.age)
    }
}

/// Counts distinct sessions across all ranges in one scan of `session_day` plus queued sessions.
/// A session belongs to range `days` iff the youngest day it appeared in has `age < days`.
fn read_sessions(
    conn: &Connection,
    ages: &mut Ages,
    (today, back): (&str, &str),
    (ranges, max_days): (&[u32], u32),
    (stored, queued): Summed<'_>,
    by_range: &mut [Views],
) -> rusqlite::Result<()> {
    let mut seen: HashMap<String, HashMap<String, [u32; 2]>> = HashMap::new();
    if stored {
        let mut statement = conn.prepare_cached(
            "SELECT day, starter, narrowed, session FROM session_day
             WHERE day BETWEEN date(?1, ?2) AND ?1",
        )?;
        let mut rows = statement.query(params![today, back])?;
        let mut day_age = DayAge::default();
        while let Some(row) = rows.next()? {
            let day = row.get_ref(0)?.as_str()?;
            let Some(age) = day_age.of(conn, ages, day)? else {
                continue;
            };
            let starter = row.get_ref(1)?.as_str()?;
            let narrowed: bool = row.get(2)?;
            let session = row.get_ref(3)?.as_str()?;
            note_session(&mut seen, starter, session, narrowed, age);
        }
    }
    for (day, starter, narrowed, session) in &queued.session_days {
        if let Some(age) = ages.of(conn, day)?
            && age < max_days
        {
            note_session(&mut seen, starter, session, *narrowed, age);
        }
    }
    for (starter, sessions) in seen {
        let mut totals = [[0_u64; 2]; 4];
        for [min_full, min_all] in sessions.values() {
            for (r, &days) in ranges.iter().enumerate() {
                totals[r][0] += u64::from(*min_full < days);
                totals[r][1] += u64::from(*min_all < days);
            }
        }
        for (r, views_by) in by_range.iter_mut().enumerate() {
            if totals[r][0] > 0 || totals[r][1] > 0 {
                let views = views_by.entry(starter.clone()).or_default();
                views[0].sessions = totals[r][0];
                views[1].sessions = totals[r][1];
            }
        }
    }
    Ok(())
}

fn note_session(
    seen: &mut HashMap<String, HashMap<String, [u32; 2]>>,
    starter: &str,
    session: &str,
    narrowed: bool,
    age: u32,
) {
    let sessions = match seen.get_mut(starter) {
        Some(s) => s,
        None => seen.entry(starter.to_owned()).or_default(),
    };
    let ages = match sessions.get_mut(session) {
        Some(a) => a,
        None => sessions
            .entry(session.to_owned())
            .or_insert([u32::MAX, u32::MAX]),
    };
    ages[1] = ages[1].min(age);
    if !narrowed {
        ages[0] = ages[0].min(age);
    }
}

fn read_spreads(
    conn: &Connection,
    ages: &mut Ages,
    (today, back): (&str, &str),
    (ranges, max_days): (&[u32], u32),
    (stored, queued): Summed<'_>,
    by_range: &mut [Views],
) -> rusqlite::Result<()> {
    if stored {
        let mut statement = conn.prepare_cached(
            "SELECT day, starter, full_only, kind, bucket, n FROM starter_spread
             WHERE day BETWEEN date(?1, ?2) AND ?1",
        )?;
        let mut rows = statement.query(params![today, back])?;
        let mut day_age = DayAge::default();
        while let Some(row) = rows.next()? {
            let day = row.get_ref(0)?.as_str()?;
            let Some(age) = day_age.of(conn, ages, day)? else {
                continue;
            };
            let starter = row.get_ref(1)?.as_str()?;
            let full_only: bool = row.get(2)?;
            let kind = row.get_ref(3)?.as_str()?;
            let bucket: i64 = row.get(4)?;
            let n = unsigned(row.get(5)?);
            add_spread_ranges(
                by_range,
                ranges,
                age,
                (starter, full_only, kind),
                (bucket, n),
            );
        }
    }
    for ((day, starter, full_only, kind, bucket), n) in &queued.spreads {
        if let Some(age) = ages.of(conn, day)?
            && age < max_days
        {
            add_spread_ranges(
                by_range,
                ranges,
                age,
                (starter, *full_only, kind),
                (*bucket, unsigned(*n)),
            );
        }
    }
    Ok(())
}

fn add_spread_ranges(
    by_range: &mut [Views],
    ranges: &[u32],
    age: u32,
    (starter, full_only, kind): (&str, bool, &str),
    (bucket, n): (i64, u64),
) {
    let slot = view_of(full_only);
    for (views_by, &days) in by_range.iter_mut().zip(ranges) {
        if age < days {
            let views = match views_by.get_mut(starter) {
                Some(v) => v,
                None => views_by.entry(starter.to_owned()).or_default(),
            };
            let spread = match kind {
                "gap" => &mut views[slot].gaps,
                _ => &mut views[slot].greens,
            };
            *spread.entry(bucket).or_default() += n;
        }
    }
}
