//! Prepare dispatch priorities from one history read per target.

use fastgate_analytics::timings::CaseHistory;
use fastgate_run::{CaseId, contract::CasePriority};
use fastgate_store::{CaseKeys, Home, ProjectId};
use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

/// `root` is the project's folder in this checkout, whose own last outcomes count first.
pub(crate) fn priorities(
    home: &Home,
    (project, root): (&ProjectId, &Path),
    targets: &[String],
    keys: Option<&CaseKeys>,
) -> fastgate_diag::Result<BTreeMap<String, Vec<CasePriority>>> {
    let mut out = BTreeMap::new();
    let Some((reader, keys)) = fastgate_analytics::timings::open_reader(home)?.zip(keys) else {
        return Ok(out);
    };
    let worktree = super::canonical_worktree(root)?;
    let worktree = worktree.to_string_lossy();
    for target in targets {
        let mut cases = fastgate_analytics::timings::case_history(
            &reader,
            project.as_str(),
            target,
            &worktree,
        )?;
        // A retained name may have been masked. Only a name that still matches its
        // keyed identity can be matched to a case in the live inventory.
        cases.retain(|case| case.case_key == keys.for_case(&case.case_id));
        if !cases.is_empty() {
            out.insert(target.clone(), order(cases));
        }
    }
    Ok(out)
}

fn order(cases: Vec<CaseHistory>) -> Vec<CasePriority> {
    cases
        .into_iter()
        .map(|case| CasePriority {
            case: CaseId(case.case_id),
            last_failed: case.last_failed,
            p95: case
                .passing
                .map(|times| Duration::from_secs_f64(times.p95_ms / 1000.0)),
        })
        .collect()
}
