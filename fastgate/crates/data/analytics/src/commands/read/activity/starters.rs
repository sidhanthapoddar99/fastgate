//! What each starter did over the last 1, 7, 30 and 92 days: runs, sessions, the time between a
//! session's runs, how many runs a failure took to pass, and runs that repeated a pass. Each range
//! adds up its days' summaries; a run counts under the local day it ended in, and so do the time
//! since the session's run before it and the streak it ended.

use crate::commands::KEEP_DAYS;
use crate::commands::read::unsigned;
use crate::commands::sums::spread::{median, middle_of};
use rusqlite::{Connection, params};
use std::collections::BTreeMap;
use std::time::Duration;

/// The ranges, in days back from today, today included.
pub(super) const RANGES: [u32; 4] = [1, 7, 30, KEEP_DAYS];

/// One starter over one range.
#[derive(Debug, Clone, PartialEq)]
pub struct StarterSums {
    /// 1, 7, 30 or 92: today, or today and the days before it.
    pub days: u32,
    pub starter: String,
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

pub(super) fn read(conn: &Connection, today: &str) -> rusqlite::Result<Vec<StarterSums>> {
    let mut out = Vec::new();
    for days in RANGES {
        let back = format!("-{} days", days - 1);
        let mut by: BTreeMap<String, StarterSums> = BTreeMap::new();
        counts(conn, (today, &back), days, &mut by)?;
        sessions(conn, (today, &back), &mut by)?;
        spreads(conn, (today, &back), &mut by)?;
        out.extend(by.into_values().filter(|s| s.runs > 0));
    }
    Ok(out)
}

fn counts(
    conn: &Connection,
    (today, back): (&str, &str),
    days: u32,
    by: &mut BTreeMap<String, StarterSums>,
) -> rusqlite::Result<()> {
    let mut statement = conn.prepare_cached(&format!(
        "SELECT starter, sum(runs), sum(failed), sum(in_session), sum(everything),
           sum(no_cache), sum(args_unknown), sum(same_again)
         FROM hour_sum WHERE {IN_RANGE} GROUP BY starter"
    ))?;
    let mut rows = statement.query(params![today, back])?;
    while let Some(row) = rows.next()? {
        let count = |at: usize| row.get::<_, i64>(at).map(unsigned);
        let starter: String = row.get(0)?;
        let runs_in_sessions = count(3)?;
        by.insert(
            starter.clone(),
            StarterSums {
                days,
                starter,
                runs: count(1)?,
                failed: count(2)?,
                sessions: (runs_in_sessions > 0).then_some(0),
                runs_in_sessions,
                gap: None,
                to_green: None,
                everything: count(4)?,
                no_cache: count(5)?,
                args_unknown: count(6)?,
                same_again: count(7)?,
            },
        );
    }
    Ok(())
}

fn sessions(
    conn: &Connection,
    (today, back): (&str, &str),
    by: &mut BTreeMap<String, StarterSums>,
) -> rusqlite::Result<()> {
    let mut statement = conn.prepare_cached(&format!(
        "SELECT starter, count(DISTINCT session) FROM session_day WHERE {IN_RANGE}
         GROUP BY starter"
    ))?;
    let mut rows = statement.query(params![today, back])?;
    while let Some(row) = rows.next()? {
        let starter: String = row.get(0)?;
        if let Some(sums) = by.get_mut(&starter).filter(|s| s.sessions.is_some()) {
            sums.sessions = Some(unsigned(row.get(1)?));
        }
    }
    Ok(())
}

fn spreads(
    conn: &Connection,
    (today, back): (&str, &str),
    by: &mut BTreeMap<String, StarterSums>,
) -> rusqlite::Result<()> {
    let mut statement = conn.prepare_cached(&format!(
        "SELECT starter, kind, bucket, sum(n) FROM starter_spread WHERE {IN_RANGE}
         GROUP BY starter, kind, bucket ORDER BY starter, kind, bucket"
    ))?;
    let mut found: BTreeMap<(String, String), Vec<(i64, u64)>> = BTreeMap::new();
    let mut rows = statement.query(params![today, back])?;
    while let Some(row) = rows.next()? {
        found
            .entry((row.get(0)?, row.get(1)?))
            .or_default()
            .push((row.get(2)?, unsigned(row.get(3)?)));
    }
    for ((starter, kind), buckets) in found {
        let Some(sums) = by.get_mut(&starter) else {
            continue;
        };
        match kind.as_str() {
            "gap" => {
                sums.gap =
                    median(&buckets, middle_of).map(|ms| Duration::from_secs_f64(ms / 1000.0));
            }
            _ => sums.to_green = median(&buckets, |runs| runs as f64),
        }
    }
    Ok(())
}
