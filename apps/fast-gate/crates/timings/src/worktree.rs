//! The latest recorded result of each target in one project checkout.

use crate::read::{COMPLETION_SCHEMA, query};
use fast_gate_home::Reader;
use serde::Serialize;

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
    worktree: &str,
) -> fast_gate_diag::Result<Vec<(String, WorktreeResult)>> {
    let complete = if reader.schema()?.written >= COMPLETION_SCHEMA {
        "t.completion = 'complete'"
    } else {
        "1"
    };
    query(
        reader,
        &format!(
            "WITH results AS (
                 SELECT t.target, r.id, r.started_ms, r.commit_id, r.filter, t.status,
                        {complete} AS complete,
                        ROW_NUMBER() OVER (
                            PARTITION BY t.target ORDER BY r.started_ms DESC, r.id DESC
                        ) AS position
                 FROM run r JOIN target_run t ON t.run_id = r.id
                 WHERE r.project = ?1 AND r.worktree = ?2
             )
             SELECT target, id, started_ms, commit_id, filter, status, complete
             FROM results WHERE position = 1 ORDER BY target"
        ),
        &[project, worktree],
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
