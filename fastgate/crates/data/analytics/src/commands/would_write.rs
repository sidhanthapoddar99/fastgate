//! What a reused pass would have written, had its target run again: the middle of what the target's
//! last passes wrote, to the disk and to memory together.

use super::{Command, NEWEST_FOR_A_PASS};
use rusqlite::{Transaction, params};
use std::collections::BTreeMap;

/// How many passes of a target the middle is taken of, when it has so many.
const PASSES: usize = 10;

/// The bytes for each target that `c` reused a pass of. One is left out when no whole pass of it
/// with a number is among the newest commands of the project, and when `c` chose some of its cases,
/// because the whole target says nothing of what they write.
///
/// One walk back from the newest command serves every target, and it ends once each has its passes.
pub(super) fn of(tx: &Transaction<'_>, c: &Command) -> rusqlite::Result<BTreeMap<String, u64>> {
    if c.reused.is_empty() || c.filter.is_some() {
        return Ok(BTreeMap::new());
    }
    let targets = c.reused.iter().map(|r| (r.target.as_str(), Vec::new()));
    let mut passes: BTreeMap<&str, Vec<u64>> = targets.collect();
    let mut commands = tx.prepare_cached(
        "SELECT id, filter IS NULL FROM command_run WHERE project = ?1
         ORDER BY started_ms DESC LIMIT ?2",
    )?;
    let mut of_command = tx.prepare_cached(
        "SELECT target, write_bytes + coalesce(ram_bytes, 0) FROM command_target
         WHERE command_id = ?1 AND kind = 'test' AND status = 'passed' AND wall_ns > 0
           AND write_bytes IS NOT NULL
           AND (ram_bytes IS NOT NULL OR coalesce(placement, '') NOT IN ('ram', 'mixed'))",
    )?;
    let mut commands = commands.query(params![c.project, NEWEST_FOR_A_PASS])?;
    while let Some(command) = commands.next()? {
        if passes.values().all(|found| found.len() == PASSES) {
            break;
        }
        if !command.get::<_, bool>(1)? {
            continue;
        }
        let mut wrote = of_command.query([command.get::<_, String>(0)?])?;
        while let Some(row) = wrote.next()? {
            let found = passes.get_mut(row.get_ref(0)?.as_str()?);
            if let Some(found) = found.filter(|found| found.len() < PASSES) {
                found.push(u64::try_from(row.get::<_, i64>(1)?).unwrap_or(0));
            }
        }
    }
    let middles = passes.into_iter();
    Ok(middles
        .filter_map(|(target, found)| Some((target.to_owned(), middle(found)?)))
        .collect())
}

fn middle(mut passes: Vec<u64>) -> Option<u64> {
    passes.sort_unstable();
    let last = passes.len().checked_sub(1)?;
    Some(passes[last / 2].midpoint(passes[passes.len() / 2]))
}
