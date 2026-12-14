//! What each starter did over the last 1, 7, 30 and 92 days: runs, sessions, the time between a
//! session's runs, how many runs a failure took to pass, and runs that repeated a pass. SQLite
//! gives each command its age, and the commands come ordered by session and start; they are folded
//! here one at a time, so none is kept. A window function per session in SQL sorted the commands
//! once for each window and took four times as long.

mod session;

use super::Columns;
use super::clock::{Clock, DAY_MS};
use crate::commands::KEEP_DAYS;
use rusqlite::{Connection, Row, params};
use session::{After, Run, Session};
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
    /// The median time between two runs of one session that follow each other.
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

fn sql(clock: &Clock, c: &Columns) -> String {
    format!(
        "WITH c AS (SELECT id, {starter} AS starter, {session} AS session, project, exit,
             started_ms, commit_id, {args} AS args, started_ms + whole_ns / 1000000 AS end_ms
           FROM command_run WHERE started_ms < ?2),
         d AS (SELECT *, ?1 - {local} / {DAY_MS} AS age FROM c)
         SELECT age, starter, session, project, exit,
           coalesce(instr(args, '\"--all\"') > 0, 0), coalesce(instr(args, '\"--no-cache\"') > 0, 0),
           args IS NULL, started_ms, commit_id, args
         FROM d WHERE age BETWEEN 0 AND ?3 ORDER BY session, started_ms, id",
        starter = c.starter,
        session = c.session,
        args = c.args,
        local = clock.local("end_ms"),
    )
}

pub(super) fn read(
    conn: &Connection,
    clock: &Clock,
    columns: &Columns,
) -> rusqlite::Result<Vec<StarterSums>> {
    let mut statement = conn.prepare(&sql(clock, columns))?;
    let oldest = RANGES[RANGES.len() - 1] - 1;
    let mut rows = statement.query(params![clock.today_number, clock.before_ms, oldest])?;
    let mut fold = Fold::default();
    while let Some(row) = rows.next()? {
        fold.take(row)?;
    }
    Ok(fold.sums())
}

/// One starter's numbers in one range, while the commands are folded.
#[derive(Default)]
struct Acc {
    runs: u64,
    failed: u64,
    sessions: u64,
    runs_in_sessions: u64,
    gaps_ms: Vec<u64>,
    greens: Vec<u32>,
    everything: u64,
    no_cache: u64,
    args_unknown: u64,
    same_again: u64,
}

impl Acc {
    /// Counts `run` in a range of `days`, with what its session said of it. `counted` is whether
    /// its session is counted in this range yet.
    fn add(&mut self, run: &Run<'_>, days: u32, after: &After, counted: &mut bool) {
        self.runs += 1;
        self.failed += u64::from(run.exit == 1);
        self.everything += u64::from(run.flags[0]);
        self.no_cache += u64::from(run.flags[1]);
        self.args_unknown += u64::from(run.flags[2]);
        self.same_again += u64::from(after.same_again);
        if run.session.is_some() {
            self.runs_in_sessions += 1;
            self.sessions += u64::from(!std::mem::replace(counted, true));
        }
        if let Some((ms, _)) = after.gap.filter(|(_, before)| *before < days) {
            self.gaps_ms.push(ms);
        }
        if let Some((runs, _)) = after.green.filter(|(_, failed)| *failed < days) {
            self.greens.push(runs);
        }
    }
}

#[derive(Default)]
struct Fold {
    by: BTreeMap<String, [Acc; 4]>,
    session: Session,
}

impl Fold {
    fn take(&mut self, row: &Row<'_>) -> rusqlite::Result<()> {
        let run = Run::of(row)?;
        let after = self.session.follow(&run);
        if !self.by.contains_key(run.starter) {
            self.by.insert(run.starter.to_owned(), Default::default());
        }
        let Some(accs) = self.by.get_mut(run.starter) else {
            return Ok(());
        };
        let counted = &mut self.session.counted;
        for ((acc, days), counted) in accs.iter_mut().zip(RANGES).zip(counted) {
            if run.age < days {
                acc.add(&run, days, &after, counted);
            }
        }
        Ok(())
    }

    fn sums(self) -> Vec<StarterSums> {
        let mut out = Vec::new();
        for (n, days) in RANGES.into_iter().enumerate() {
            for (starter, accs) in &self.by {
                let acc = &accs[n];
                if acc.runs > 0 {
                    out.push(starter_sums(days, starter, acc));
                }
            }
        }
        out
    }
}

fn starter_sums(days: u32, starter: &str, acc: &Acc) -> StarterSums {
    StarterSums {
        days,
        starter: starter.to_owned(),
        runs: acc.runs,
        failed: acc.failed,
        sessions: (acc.runs_in_sessions > 0).then_some(acc.sessions),
        runs_in_sessions: acc.runs_in_sessions,
        gap: median(acc.gaps_ms.clone()).map(|ms| Duration::from_millis(ms.round() as u64)),
        to_green: median(acc.greens.iter().map(|&n| u64::from(n)).collect()),
        everything: acc.everything,
        no_cache: acc.no_cache,
        args_unknown: acc.args_unknown,
        same_again: acc.same_again,
    }
}

/// The middle value, or the mean of the two middle ones.
#[allow(clippy::cast_precision_loss)]
fn median(mut values: Vec<u64>) -> Option<f64> {
    values.sort_unstable();
    let n = values.len();
    match n {
        0 => None,
        _ if n % 2 == 1 => Some(values[n / 2] as f64),
        _ => Some((values[n / 2 - 1] as f64 + values[n / 2] as f64) / 2.0),
    }
}
