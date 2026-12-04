//! Combine the exact subset verdict with the coordinator's independently proved case passes.

use super::{Driver, Failure, RunId, cache::tree::Authorization, fault, reports::Packet};
use fastgate_run::{CaseId, contract::CaseSubset, verdict::CaseStatus};
use serde_json::{Value, json};
use std::collections::BTreeSet;

pub(super) fn reconcile(
    driver: &Driver<'_, '_, '_>,
    run: &RunId,
    requested: Option<&Authorization>,
    packet: &mut Packet,
) -> Result<Option<String>, Failure> {
    let Some(evidence) = &packet.worker.evidence else {
        if requested.is_some() && packet.exit == 0 {
            return Err(fault("the planned Rust subset has no worker case evidence"));
        }
        return Ok(None);
    };
    let Some(applied) = &evidence.applied_subset else {
        return Ok(None);
    };
    let requested = requested.ok_or_else(|| fault("the worker ran an unrequested Rust subset"))?;
    if !requested.subset.permits(applied) {
        return Err(fault(
            "the returned Rust subset differs from the verified coverage plan",
        ));
    }
    if packet.exit != 0 {
        driver
            .tree
            .refuse_hedge(run, requested, &evidence.subset_cases);
        return Ok(None);
    }
    if applied.needs_whole_run() {
        return Ok(Some(
            "the worker could no longer verify the omitted Rust cases".into(),
        ));
    }
    if let Err(why) = driver.tree.verify_cut(driver, run, requested, applied) {
        return Ok(Some(why));
    }
    let actual = &evidence.subset_cases;
    let omitted = omitted_passes(applied, actual).map_err(fault)?;
    let doc = &mut packet.worker.document;
    add_passes(&mut doc["cases"], actual.len() as u64, omitted)?;
    add_passes(
        &mut doc["targets"][0]["cases"],
        actual.len() as u64,
        omitted,
    )?;
    use std::fmt::Write;
    let _ = writeln!(
        packet.worker.text,
        "  Rust cases: {} ran, {omitted} reused",
        actual.len()
    );
    Ok(None)
}

fn omitted_passes(
    applied: &CaseSubset,
    actual: &[(CaseId, CaseStatus)],
) -> Result<u64, &'static str> {
    if actual.len() != applied.run().len() {
        return Err("the Rust subset did not judge every planned case");
    }
    let mut seen = BTreeSet::new();
    for (case, status) in actual {
        if *status != CaseStatus::Passed || !applied.runs(case) || !seen.insert(case) {
            return Err("the Rust subset has a wrong, duplicate or nonpassing case verdict");
        }
    }
    let omitted = applied.inventory().len() - applied.run().len();
    u64::try_from(omitted).map_err(|_| "the Rust inventory is too large")
}

fn add_passes(counts: &mut Value, ran: u64, omitted: u64) -> Result<(), Failure> {
    if counts["selected"] != ran || counts["passed"] != ran {
        return Err(fault(
            "the worker's Rust counts differ from its judged cases",
        ));
    }
    let total = ran
        .checked_add(omitted)
        .ok_or_else(|| fault("the Rust case count overflowed"))?;
    counts["selected"] = json!(total);
    counts["passed"] = json!(total);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn subset() -> CaseSubset {
        CaseSubset::new(
            vec![CaseId("bin a".into()), CaseId("bin b".into())],
            vec![CaseId("bin a".into())],
        )
        .unwrap()
    }

    #[test]
    fn a_subset_needs_the_exact_passing_rows_before_crediting_omissions() {
        let plan = subset();
        let a = CaseId("bin a".into());
        let b = CaseId("bin b".into());
        assert_eq!(
            omitted_passes(&plan, &[(a.clone(), CaseStatus::Passed)]),
            Ok(1)
        );
        assert!(omitted_passes(&plan, &[]).is_err());
        assert!(omitted_passes(&plan, &[(b, CaseStatus::Passed)]).is_err());
        assert!(omitted_passes(&plan, &[(a, CaseStatus::NotRun)]).is_err());
    }
}
