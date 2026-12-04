//! Combine the exact subset verdict with the coordinator's independently proved case passes.

use super::{Driver, Failure, RunId, cache::tree::Authorization, fault, reports::Packet};
use fastgate_run::{
    CaseId,
    contract::{CaseSubset, RustCaseMode},
    verdict::CaseStatus,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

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
    let cohorts = retired_cohorts(packet, applied);
    if packet.exit == 1 {
        let hedged =
            driver
                .tree
                .refuse_hedge(driver, run, requested, &evidence.subset_cases, cohorts);
        if hedged && driver.work.landing_reuse {
            driver.tree.note_landing_disagreement();
            packet.mark_landing_disagreement("a hedged Rust case failed in the verified subset")?;
            return Ok(None);
        }
    }
    let runtime = applied.mode() == RustCaseMode::RetiredExecutables;
    if packet.exit >= 2 || (packet.exit == 1 && !runtime) {
        return Ok(None);
    }
    if applied.needs_whole_run() {
        return Ok(Some(
            "the worker could no longer verify the omitted Rust cases".into(),
        ));
    }
    if runtime && cohorts.is_none_or(|cohorts| !requested.retired_omissions_match(applied, cohorts))
    {
        return Ok(Some(
            "the retired worker could not bind the omitted cases to their executables".into(),
        ));
    }
    if let Err(why) = driver.tree.verify_cut(driver, run, requested, applied) {
        return Ok(Some(why));
    }
    if packet.exit != 0 {
        return Ok(None);
    }
    let actual = &evidence.subset_cases;
    let omitted = omitted_passes(applied, actual).map_err(fault)?;
    let compared = requested.compared_hedges(cohorts);
    let hedge = actual
        .iter()
        .filter(|(case, _)| compared.contains(case))
        .count();
    let doc = &mut packet.worker.document;
    add_passes(&mut doc["cases"], actual.len() as u64, omitted)?;
    add_passes(
        &mut doc["targets"][0]["cases"],
        actual.len() as u64,
        omitted,
    )?;
    use std::fmt::Write;
    doc["targets"][0]["case_reuse"] =
        json!({ "ran": actual.len(), "credited": omitted, "hedged": hedge });
    let _ = writeln!(
        packet.worker.text,
        "  Rust cases: {} ran, {omitted} reused, {hedge} hedged",
        actual.len()
    );
    Ok(None)
}

fn retired_cohorts<'a>(
    packet: &'a Packet,
    applied: &CaseSubset,
) -> Option<&'a BTreeMap<String, [u8; 32]>> {
    if applied.mode() != RustCaseMode::RetiredExecutables || applied.needs_whole_run() {
        return None;
    }
    let retired = packet.worker.rust_cases.as_ref()?;
    let inventory = retired.inventory.iter().collect::<BTreeSet<_>>();
    if retired.evidence.mode != applied.mode()
        || retired.retained.is_none()
        || inventory.len() != retired.inventory.len()
        || inventory.len() != applied.inventory().len()
        || !applied
            .inventory()
            .iter()
            .all(|case| inventory.contains(case))
    {
        return None;
    }
    Some(&retired.evidence.cohort_digests)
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
