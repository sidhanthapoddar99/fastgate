//! What each starter did over the last 1, 7 and 30 days and over all that are kept: runs, sessions, the time between a
//! session's runs, how many runs a failure took to pass, and runs that repeated a pass. Each range
//! adds up its days' summaries and the queued commands; a run counts under the local day it ended
//! in, and so do the time since the session's run before it and the streak it ended. Each starter
//! is told without narrowed runs and with them, because distinct sessions and medians cannot be
//! added from the two halves.

use super::{Ages, Summed};
use crate::commands::read::unsigned;
use crate::commands::sums::spread::{median, middle_of};
use rusqlite::{Connection, params};
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

/// The ranges, in days back from today, today included. The longest one takes all `kept` days.
fn ranges(kept: u32) -> impl Iterator<Item = u32> {
    let longest = (kept > 30).then_some(kept);
    [1, 7, 30].into_iter().chain(longest)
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

/// The days of a range: from `?2` days before today up to today.
const IN_RANGE: &str = "day BETWEEN date(?1, ?2) AND ?1";

/// One starter in one range, without narrowed runs or with them, while its numbers are gathered.
#[derive(Default)]
struct View {
    runs: u64,
    failed: u64,
    in_session: u64,
    sessions: u64,
    everything: u64,
    no_cache: u64,
    args_unknown: u64,
    same_again: u64,
    gaps: BTreeMap<i64, u64>,
    greens: BTreeMap<i64, u64>,
}

impl View {
    fn sums(&self, days: u32, (starter, narrowed): (&str, bool)) -> StarterSums {
        let spread = |b: &BTreeMap<i64, u64>| b.iter().map(|(k, n)| (*k, *n)).collect::<Vec<_>>();
        StarterSums {
            days,
            starter: starter.to_owned(),
            narrowed,
            runs: self.runs,
            failed: self.failed,
            sessions: (self.in_session > 0).then_some(self.sessions),
            runs_in_sessions: self.in_session,
            gap: median(&spread(&self.gaps), middle_of)
                .map(|ms| Duration::from_secs_f64(ms / 1000.0)),
            #[allow(clippy::cast_precision_loss)]
            to_green: median(&spread(&self.greens), |runs| runs as f64),
            everything: self.everything,
            no_cache: self.no_cache,
            args_unknown: self.args_unknown,
            same_again: self.same_again,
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
    kept: u32,
) -> rusqlite::Result<Vec<StarterSums>> {
    let mut out = Vec::new();
    let today = ages.today().to_owned();
    for days in ranges(kept) {
        let back = format!("-{} days", days - 1);
        let range = (today.as_str(), back.as_str());
        let mut by = Views::new();
        if stored {
            counts(conn, range, &mut by)?;
            sessions(conn, range, &mut by)?;
            spreads(conn, range, &mut by)?;
        }
        add_queued(conn, (range, ages, days), (stored, queued), &mut by)?;
        for (starter, views) in &by {
            for (view, narrowed) in views.iter().zip([false, true]) {
                if view.runs > 0 {
                    out.push(view.sums(days, (starter, narrowed)));
                }
            }
        }
    }
    Ok(out)
}

fn counts(conn: &Connection, (today, back): (&str, &str), by: &mut Views) -> rusqlite::Result<()> {
    let mut statement = conn.prepare_cached(&format!(
        "SELECT starter, narrowed, sum(runs), sum(failed), sum(in_session), sum(everything),
           sum(no_cache), sum(args_unknown), sum(same_again), sum(same_again_full)
         FROM hour_sum WHERE {IN_RANGE} GROUP BY starter, narrowed"
    ))?;
    let mut rows = statement.query(params![today, back])?;
    while let Some(row) = rows.next()? {
        let count = |at: usize| row.get::<_, i64>(at).map(unsigned);
        let numbers = [
            count(2)?,
            count(3)?,
            count(4)?,
            count(5)?,
            count(6)?,
            count(7)?,
        ];
        let views = by.entry(row.get(0)?).or_default();
        add_both(views, row.get(1)?, numbers, [count(9)?, count(8)?]);
    }
    Ok(())
}

/// Adds runs, failed, in a session, everything, no cache and arguments unknown to both views of
/// full runs, or to the view of every run of narrowed ones, with the repeats each view's own fold
/// counted: `[among full runs, among every run]`.
fn add_both(views: &mut [View; 2], narrowed: bool, numbers: [u64; 6], again: [u64; 2]) {
    for (at, v) in views.iter_mut().enumerate() {
        if at == 0 && narrowed {
            continue;
        }
        let [runs, failed, in_session, all, no_cache, unknown] = numbers;
        v.runs += runs;
        v.failed += failed;
        v.in_session += in_session;
        v.everything += all;
        v.no_cache += no_cache;
        v.args_unknown += unknown;
        v.same_again += again[at];
    }
}

fn sessions(
    conn: &Connection,
    (today, back): (&str, &str),
    by: &mut Views,
) -> rusqlite::Result<()> {
    let mut statement = conn.prepare_cached(&format!(
        "SELECT starter, count(DISTINCT session) FILTER (WHERE narrowed = 0),
           count(DISTINCT session)
         FROM session_day WHERE {IN_RANGE} GROUP BY starter"
    ))?;
    let mut rows = statement.query(params![today, back])?;
    while let Some(row) = rows.next()? {
        let views = by.entry(row.get(0)?).or_default();
        views[0].sessions = unsigned(row.get(1)?);
        views[1].sessions = unsigned(row.get(2)?);
    }
    Ok(())
}

fn spreads(conn: &Connection, (today, back): (&str, &str), by: &mut Views) -> rusqlite::Result<()> {
    let mut statement = conn.prepare_cached(&format!(
        "SELECT starter, full_only, kind, bucket, sum(n) FROM starter_spread WHERE {IN_RANGE}
         GROUP BY starter, full_only, kind, bucket"
    ))?;
    let mut rows = statement.query(params![today, back])?;
    while let Some(row) = rows.next()? {
        let kind: String = row.get(2)?;
        let (bucket, n): (i64, u64) = (row.get(3)?, unsigned(row.get(4)?));
        let views = by.entry(row.get(0)?).or_default();
        add_spread(&mut views[view_of(row.get(1)?)], &kind, bucket, n);
    }
    Ok(())
}

fn add_spread(v: &mut View, kind: &str, bucket: i64, n: u64) {
    let spread = match kind {
        "gap" => &mut v.gaps,
        _ => &mut v.greens,
    };
    *spread.entry(bucket).or_default() += n;
}

/// Adds the queued commands of the range. A session counts once more in a view only when no kept
/// day of the range has it yet in that view.
fn add_queued(
    conn: &Connection,
    ((today, back), ages, days): ((&str, &str), &mut Ages, u32),
    (stored, queued): Summed<'_>,
    by: &mut Views,
) -> rusqlite::Result<()> {
    let mut in_range =
        |day: &str| Ok::<_, rusqlite::Error>(ages.of(conn, day)?.is_some_and(|a| a < days));
    for (key, hour) in &queued.hours {
        if in_range(&key.day)? {
            let e = &hour.extra;
            let s = &hour.sums;
            let numbers = [
                s.runs,
                s.failed,
                e.in_session,
                e.everything,
                e.no_cache,
                e.args_unknown,
            ];
            let views = by.entry(key.starter.clone()).or_default();
            add_both(
                views,
                key.narrowed,
                numbers,
                [e.same_again_full, e.same_again],
            );
        }
    }
    for ((day, starter, full_only, kind, bucket), n) in &queued.spreads {
        if in_range(day)? {
            let views = by.entry(starter.clone()).or_default();
            add_spread(&mut views[view_of(*full_only)], kind, *bucket, unsigned(*n));
        }
    }
    let kept = format!(
        "SELECT EXISTS (SELECT 1 FROM session_day WHERE {IN_RANGE} AND starter = ?3
           AND session = ?4 AND narrowed <= ?5)"
    );
    let mut counted: BTreeSet<(&str, &str, bool)> = BTreeSet::new();
    for (day, starter, narrowed, session) in &queued.session_days {
        if !in_range(day)? {
            continue;
        }
        // The full view counts only full runs' sessions; the view of every run counts any.
        for (at, every) in [(0, false), (1, true)] {
            if (*narrowed && !every) || !counted.insert((starter, session, every)) {
                continue;
            }
            let found: bool = match stored {
                true => conn
                    .prepare_cached(&kept)?
                    .query_row(params![today, back, starter, session, every], |r| r.get(0))?,
                false => false,
            };
            if !found {
                by.entry(starter.clone()).or_default()[at].sessions += 1;
            }
        }
    }
    Ok(())
}
