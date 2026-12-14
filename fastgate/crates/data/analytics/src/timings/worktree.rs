//! The latest recorded result of each target in one project checkout.

use super::read::query;
use crate::Reader;
use crate::store::{COMMANDS_SCHEMA, COMPLETION_SCHEMA};
use serde::Serialize;
use std::path::Path;

#[derive(Debug, Serialize)]
pub struct WorktreeResult {
    pub run_id: String,
    pub started_ms: i64,
    pub commit: Option<String>,
    pub filter: Option<String>,
    pub status: String,
    pub complete: bool,
}

pub fn worktree_results(
    reader: &Reader,
    project: &str,
    worktree: &Path,
) -> fastgate_diag::Result<Vec<(String, WorktreeResult)>> {
    reader.in_one_snapshot(|reader| {
        let paths = spellings(reader, project, worktree)?;
        let mut args = vec![project];
        args.extend(paths.iter().map(String::as_str));
        latest(reader, &args)
    })
}

/// Runs written before canonical roots can use an alias that still resolves to this checkout.
fn spellings(
    reader: &Reader,
    project: &str,
    worktree: &Path,
) -> fastgate_diag::Result<Vec<String>> {
    let canonical = worktree.to_string_lossy().into_owned();
    let mut paths = query(
        reader,
        "SELECT DISTINCT worktree FROM run WHERE project = ?1 AND worktree <> ?2",
        &[project, &canonical],
        |row| row.get::<_, String>(0),
    )?;
    paths.retain(|path| {
        Path::new(path)
            .canonicalize()
            .is_ok_and(|root| root == worktree)
    });
    paths.push(canonical);
    Ok(paths)
}

/// A target that a stored pass answered started no test, so its result is in the record of the
/// command. Without that the target would keep the failure from before it. The record of a command
/// that could not judge what it ran gives no result.
const REUSED: &str = "UNION ALL
     SELECT u.target, c.id, c.started_ms, c.commit_id, c.filter, 'passed', 1
     FROM command_run c JOIN command_reused u ON u.command_id = c.id
     WHERE c.project = ?1 AND c.exit IN (0, 1) AND c.worktree IN";

fn latest(reader: &Reader, args: &[&str]) -> fastgate_diag::Result<Vec<(String, WorktreeResult)>> {
    let places: Vec<String> = (2..=args.len()).map(|at| format!("?{at}")).collect();
    let roots = places.join(", ");
    let written = reader.schema()?.written;
    let complete = if written >= COMPLETION_SCHEMA {
        "t.completion = 'complete'"
    } else {
        "1"
    };
    let reused = if written >= COMMANDS_SCHEMA {
        format!("{REUSED} ({roots})")
    } else {
        String::new()
    };
    query(
        reader,
        &format!(
            "WITH results (target, id, started_ms, commit_id, filter, status, complete) AS (
                 SELECT t.target, r.id, r.started_ms, r.commit_id, r.filter, t.status, {complete}
                 FROM run r JOIN target_run t ON t.run_id = r.id
                 WHERE r.project = ?1 AND r.worktree IN ({roots})
                 {reused}
             ), placed AS (
                 SELECT *, ROW_NUMBER() OVER (
                     PARTITION BY target ORDER BY started_ms DESC, id DESC
                 ) AS position
                 FROM results
             )
             SELECT target, id, started_ms, commit_id, filter, status, complete
             FROM placed WHERE position = 1 ORDER BY target"
        ),
        args,
        |row| {
            Ok((
                row.get(0)?,
                WorktreeResult {
                    run_id: row.get(1)?,
                    started_ms: row.get(2)?,
                    commit: row.get(3)?,
                    filter: row.get(4)?,
                    status: row.get(5)?,
                    complete: row.get(6)?,
                },
            ))
        },
    )
}
