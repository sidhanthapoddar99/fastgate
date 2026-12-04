//! Validate an internal selection against the producer's live inventory and executables.

mod artifacts;
mod environment;

use super::{native::Setup, producer::Product, results::case_id, wire};
use crate::CaseId;
use crate::contract::{CaseSubset, RustCaseMode};
pub(super) use artifacts::cohort_digests;
pub(super) use environment::Environments;
use nextest_runner::config::elements::ThreadsRequired;
use nextest_runner::list::TestList;
use std::collections::{BTreeMap, BTreeSet};

fn added_cases(planned: &[CaseId], discovered: &[CaseId]) -> Option<Vec<CaseId>> {
    let planned = planned.iter().filter(|id| !super::super::is_doc(id));
    let expected: BTreeSet<_> = planned.collect();
    let actual: BTreeSet<_> = discovered.iter().collect();
    if !expected.is_subset(&actual) || actual.len() != discovered.len() {
        return None;
    }
    Some(
        actual
            .difference(&expected)
            .map(|case| (*case).clone())
            .collect(),
    )
}

pub(super) fn approved(
    request: &wire::Request,
    setup: &Setup<'_>,
    cases: &TestList<'_>,
    product: &Product,
    discovered: &[CaseId],
    current: &BTreeMap<String, [u8; 32]>,
) -> Option<CaseSubset> {
    let plan = request.subset.as_ref()?;
    let added = added_cases(plan.inventory(), discovered)?;
    // Doctests still use their own whole-suite Cargo pass.
    if request.filter.is_some()
        || request.around.is_some()
        || plan.run().len() == plan.inventory().len()
        || (added.is_empty() && !plan.run().iter().any(|id| !super::super::is_doc(id)))
        || plan
            .inventory()
            .iter()
            .any(|id| super::super::is_doc(id) && !plan.runs(id))
        || !setup.profile.setup_scripts(cases).is_empty()
        || setup
            .launch
            .target_runner
            .all_build_platforms()
            .iter()
            .any(|(_, runner)| runner.is_some())
        || !product.proved()
        || plan.mode() != product.mode
        || (plan.mode() == RustCaseMode::RetiredExecutables && !added.is_empty())
    {
        return None;
    }
    let hedge = if plan.mode() == RustCaseMode::RetiredExecutables {
        plan.required_runtime_hedges(current)?
    } else {
        Vec::new()
    };
    expand(plan, setup, cases, product, current, &added, &hedge)
}

pub(super) fn omissions_unchanged(
    plan: &CaseSubset,
    cases: &TestList<'_>,
    product: &Product,
    root: &std::path::Path,
    deadline: std::time::Instant,
    environments: &Environments,
) -> bool {
    if product.mode == RustCaseMode::RetiredExecutables && !product.all_unchanged() {
        return false;
    }
    let current = cohort_digests(root, cases, product, deadline, environments);
    plan.executable_digests()
        .iter()
        .all(|(id, expected)| current.get(id) == Some(expected))
}

#[derive(Default)]
struct Cohort {
    ran: bool,
    whole: bool,
    omitted: Vec<CaseId>,
}

fn expand(
    plan: &CaseSubset,
    setup: &Setup<'_>,
    cases: &TestList<'_>,
    product: &Product,
    current: &BTreeMap<String, [u8; 32]>,
    added: &[CaseId],
    hedge: &[CaseId],
) -> Option<CaseSubset> {
    let mut cohorts = BTreeMap::<_, Cohort>::new();
    for test in cases
        .iter_tests()
        .filter(|test| test.test_info.filter_match.is_match())
    {
        let case = case_id(test.id());
        let suite = test.suite_info;
        let cohort = cohorts.entry(&suite.binary_id).or_default();
        let settings = setup
            .profile
            .settings_for(cases.mode(), &test.to_test_query());
        cohort.whole |= settings.test_group().custom_name().is_some()
            || settings.threads_required() != ThreadsRequired::Count(1)
            || settings.run_wrapper().is_some()
            || setup
                .profile
                .list_settings_for(&suite.to_binary_query())
                .list_wrapper()
                .is_some();
        if plan.runs(&case)
            || added.binary_search(&case).is_ok()
            || hedge.binary_search(&case).is_ok()
        {
            cohort.ran = true;
            continue;
        }
        if cohort.omitted.is_empty() && !product.check(suite.binary_path.as_std_path()) {
            return None;
        }
        cohort.omitted.push(case);
    }
    finish(
        plan,
        cohorts
            .into_iter()
            .map(|(id, cohort)| (id.as_str(), cohort)),
        current,
        added,
        hedge,
    )
}

fn finish<'a>(
    plan: &CaseSubset,
    cohorts: impl Iterator<Item = (&'a str, Cohort)>,
    current: &BTreeMap<String, [u8; 32]>,
    added: &[CaseId],
    hedge: &[CaseId],
) -> Option<CaseSubset> {
    let mut run = plan.run().to_vec();
    run.extend_from_slice(added);
    run.extend(hedge.iter().filter(|case| !plan.runs(case)).cloned());
    let mut keep = BTreeMap::new();
    for (id, cohort) in cohorts.filter(|(_, cohort)| !cohort.omitted.is_empty()) {
        let current = current.get(id)?;
        let expected = plan.executable_digests().get(id)?;
        if current == expected && !(cohort.whole && cohort.ran) {
            keep.insert(id.to_owned(), *expected);
        } else {
            run.extend(cohort.omitted);
        }
    }
    if keep.is_empty() {
        return None;
    }
    let mut inventory = plan.inventory().to_vec();
    inventory.extend_from_slice(added);
    let applied = CaseSubset::new(inventory, run)
        .ok()?
        .with_mode(plan.mode())
        .bind_executables(keep)
        .ok()?;
    plan.permits(&applied).then_some(applied)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fresh_discovery_keeps_added_cases_runnable_and_refuses_missing_and_repeated_cases() {
        let a = CaseId("p a".into());
        let b = CaseId("p b".into());
        let c = CaseId("p c".into());
        let planned = [a.clone(), b.clone()];
        assert_eq!(
            added_cases(&planned, &[b.clone(), a.clone()]),
            Some(Vec::new())
        );
        assert_eq!(added_cases(&planned, std::slice::from_ref(&a)), None);
        assert_eq!(
            added_cases(&planned, &[a.clone(), b, c.clone()]),
            Some(vec![c])
        );
        assert_eq!(added_cases(&planned, &[a.clone(), a]), None);
    }

    #[test]
    fn a_freshly_changed_cohort_is_added_and_an_unproved_one_refuses_the_plan() {
        let a = CaseId("changed a".into());
        let b = CaseId("unchanged b".into());
        let c = CaseId("changed c".into());
        let plan = CaseSubset::new(vec![a.clone(), b.clone(), c.clone()], vec![a.clone()])
            .unwrap()
            .bind_executables(BTreeMap::from([
                ("changed".into(), [1; 32]),
                ("unchanged".into(), [2; 32]),
            ]))
            .unwrap();
        let cohorts = || {
            [
                (
                    "changed",
                    Cohort {
                        ran: true,
                        whole: false,
                        omitted: vec![c.clone()],
                    },
                ),
                (
                    "unchanged",
                    Cohort {
                        omitted: vec![b.clone()],
                        ..Cohort::default()
                    },
                ),
            ]
            .into_iter()
        };
        let mut current =
            BTreeMap::from([("changed".into(), [3; 32]), ("unchanged".into(), [2; 32])]);
        let new = CaseId("changed new".into());
        let expanded = finish(&plan, cohorts(), &current, std::slice::from_ref(&new), &[]).unwrap();
        assert_eq!(expanded.run(), &[a, c.clone(), new]);
        assert!(!expanded.runs(&b));
        current.remove("unchanged");
        assert!(finish(&plan, cohorts(), &current, &[], &[]).is_none());
    }
}
