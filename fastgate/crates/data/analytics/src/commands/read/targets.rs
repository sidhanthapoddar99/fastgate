//! Each day of each target in each worktree, narrowed runs apart, from the targets' summaries
//! with the commands still queued for them.

use super::days::{Counts, Summed, back, kept_age};
use super::{Ages, DayRow, duration, unsigned};
use crate::commands::sums::{TargetKey, TargetSum};
use rusqlite::{Connection, params};
use std::collections::{BTreeMap, HashMap};

/// A target's day without whether its runs were narrowed: full passes are of full runs only.
type FullKey = (String, String, String, String, String);

/// Every target's days, oldest first, each kind of run apart.
pub(super) fn days(
    conn: &Connection,
    ages: &mut Ages,
    (stored, added): Summed<'_>,
) -> rusqlite::Result<Vec<DayRow>> {
    let mut sums: BTreeMap<TargetKey, TargetSum> = BTreeMap::new();
    let mut fulls: HashMap<FullKey, Counts> = HashMap::new();
    if stored {
        read_stored(conn, ages.today(), &mut sums, &mut fulls)?;
    }
    for (k, t) in &added.targets {
        sums.entry(k.clone()).or_default().add(t);
    }
    for (((d, p, k, t, w, _), bucket), n) in &added.fulls {
        let key = (d.clone(), p.clone(), k.clone(), t.clone(), w.clone());
        *fulls.entry(key).or_default().entry(*bucket).or_default() += unsigned(*n);
    }
    let mut out = Vec::new();
    for ((day, project, kind, target, worktree, narrowed), t) in sums {
        let Some(age) = kept_age(conn, ages, &day)? else {
            continue;
        };
        let full_key = (day, project, kind, target, worktree);
        let full = match narrowed {
            true => Vec::new(),
            false => fulls
                .remove(&full_key)
                .unwrap_or_default()
                .into_iter()
                .collect(),
        };
        let (day, project, kind, target, worktree) = full_key;
        out.push(DayRow {
            age,
            day,
            project,
            kind,
            target,
            worktree,
            narrowed,
            runs: t.runs,
            failed: t.failed,
            reused: t.reused,
            wall: t.wall,
            saved: t.saved,
            saved_unknown: t.saved_unknown,
            write_bytes: t.write_bytes,
            write_unknown: t.write_unknown,
            cpu: t.cpu,
            cpu_unknown: t.cpu_unknown,
            cpu_wall: t.cpu_wall,
            build: t.build,
            test: t.test,
            phases_unknown: t.phases_unknown,
            phases_wall: t.phases_wall,
            first_commit: t.first.map(|(_, commit)| commit),
            full,
        });
    }
    Ok(out)
}

fn read_stored(
    conn: &Connection,
    today: &str,
    sums: &mut BTreeMap<TargetKey, TargetSum>,
    fulls: &mut HashMap<FullKey, Counts>,
) -> rusqlite::Result<()> {
    let mut statement = conn.prepare_cached(
        "SELECT day, project, kind, target, worktree, narrowed, first_ms, first_commit, runs,
           failed, reused, wall_ns, saved_ns, saved_unknown, write_bytes, write_unknown, cpu_ns,
           cpu_unknown, cpu_wall_ns, build_ns, test_ns, phases_unknown, phases_wall_ns
         FROM target_day WHERE day BETWEEN date(?1, ?2) AND ?1",
    )?;
    let mut rows = statement.query(params![today, back()])?;
    while let Some(row) = rows.next()? {
        let key: TargetKey = (
            row.get(0)?,
            row.get(1)?,
            row.get(2)?,
            row.get(3)?,
            row.get(4)?,
            row.get(5)?,
        );
        let (first_ms, commit): (Option<i64>, Option<String>) = (row.get(6)?, row.get(7)?);
        let count = |at: usize| row.get::<_, i64>(at).map(unsigned);
        let time = |at: usize| duration(row, at).map(Option::unwrap_or_default);
        let t = TargetSum {
            first: first_ms.zip(commit),
            runs: count(8)?,
            failed: count(9)?,
            reused: count(10)?,
            wall: time(11)?,
            saved: time(12)?,
            saved_unknown: count(13)?,
            write_bytes: count(14)?,
            write_unknown: count(15)?,
            cpu: time(16)?,
            cpu_unknown: count(17)?,
            cpu_wall: time(18)?,
            build: time(19)?,
            test: time(20)?,
            phases_unknown: count(21)?,
            phases_wall: time(22)?,
        };
        sums.entry(key).or_default().add(&t);
    }
    let mut statement = conn.prepare_cached(
        "SELECT day, project, kind, target, worktree, bucket, n FROM target_full_spread
         WHERE day BETWEEN date(?1, ?2) AND ?1",
    )?;
    let mut rows = statement.query(params![today, back()])?;
    while let Some(row) = rows.next()? {
        let key: FullKey = (
            row.get(0)?,
            row.get(1)?,
            row.get(2)?,
            row.get(3)?,
            row.get(4)?,
        );
        *fulls
            .entry(key)
            .or_default()
            .entry(row.get(5)?)
            .or_default() += unsigned(row.get(6)?);
    }
    Ok(())
}
