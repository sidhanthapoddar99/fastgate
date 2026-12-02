//! Prepare both nextest engines' dispatch priorities from one history read per target.

use fastgate_home::{CaseKeys, Home, ProjectId};
use fastgate_run::{
    CaseId,
    contract::{CasePriorities, CasePriority},
};
use fastgate_timings::CaseHistory;
use std::collections::BTreeMap;
use std::time::Duration;

pub fn priorities(
    home: &Home,
    project: &ProjectId,
    targets: &[String],
    keys: Option<&CaseKeys>,
) -> fastgate_diag::Result<BTreeMap<String, CasePriorities>> {
    let mut out = BTreeMap::new();
    let Some((reader, keys)) = fastgate_timings::open_reader(home)?.zip(keys) else {
        return Ok(out);
    };
    for target in targets {
        let mut cases = fastgate_timings::case_history(&reader, project.as_str(), target)?;
        // A retained name may have been masked. Only a name that still matches its
        // keyed identity can be matched to a case in the live inventory.
        cases.retain(|case| case.case_key == keys.for_case(&case.case_id));
        if !cases.is_empty() {
            out.insert(target.clone(), order(cases));
        }
    }
    Ok(out)
}

fn order(cases: Vec<CaseHistory>) -> CasePriorities {
    let external = external(&cases);
    let bundled = cases
        .into_iter()
        .map(|case| CasePriority {
            case: CaseId(case.case_id),
            last_failed: case.last_failed,
            p95: case
                .passing
                .map(|times| Duration::from_secs_f64(times.p95_ms / 1000.0)),
        })
        .collect();
    CasePriorities { external, bundled }
}

fn external(cases: &[CaseHistory]) -> Vec<(CaseId, i32)> {
    let mut timed: Vec<_> = cases
        .iter()
        .filter_map(|case| Some((&case.case_id, case.passing?)))
        .collect();
    // The old external route breaks p95 ties by the last passing time and then key.
    timed.sort_by(|(_, a), (_, b)| {
        b.p95_ms
            .total_cmp(&a.p95_ms)
            .then_with(|| b.last_ms.total_cmp(&a.last_ms))
    });
    timed
        .into_iter()
        .zip((1..=100).rev())
        .map(|((id, _), priority)| (CaseId(id.clone()), priority))
        .collect()
}
