use super::super::evidence::CaseOutcome;
use super::{CheckResult, Evidence, FailureId, Log, Selection, fault, io_fault, read};
use crate::commands::land::postsubmit::checks::Suite;
use crate::commands::run::postsubmit::Target;
use fastgate_diag::{Diagnostic, Result, codes::run::NO_REPORT};
use fastgate_queue::landing::PostsubmitVerdict;
use fastgate_run::{CaseId, CaseStatus};
use std::collections::BTreeSet;
use std::path::Path;

pub(super) fn plan(
    targets: &[String],
    only: Option<&BTreeSet<FailureId>>,
    parity: bool,
) -> Result<Vec<Selection>> {
    if let Some(ids) = only {
        return ids
            .iter()
            .map(|id| {
                let Suite::Target(name) = &id.suite else {
                    return Err(fault(
                        "postsubmit cannot replay a legacy case in a configured target",
                    ));
                };
                if !targets.contains(name) {
                    return Err(fault(format!(
                        "postsubmit replay target `{name}` is missing or opt-in"
                    )));
                }
                let case = if id.binary.is_empty() {
                    id.case.clone()
                } else {
                    format!("{} {}", id.binary, id.case)
                };
                Ok(Selection {
                    targets: vec![name.clone()],
                    case: Some(case),
                })
            })
            .collect();
    }
    if targets.is_empty() {
        return if parity {
            Ok(Vec::new())
        } else {
            Err(fault("postsubmit has no automatic test targets"))
        };
    }
    Ok(vec![Selection {
        targets: targets.to_vec(),
        case: None,
    }])
}

pub(super) struct Retired<'a> {
    pub(super) head: &'a str,
    pub(super) config: &'a str,
    pub(super) lease: &'a str,
    pub(super) status: i32,
}

pub(super) fn check(
    reports: &Path,
    retired: Retired<'_>,
    plan: &[Selection],
    only: Option<&BTreeSet<FailureId>>,
    parity: Option<Result<CheckResult>>,
    log: &mut Log,
) -> Result<CheckResult> {
    let mut result = CheckResult::empty();
    let mut complete = retired.status == 0;
    if let Some(legacy) = parity {
        match legacy {
            Ok(mut legacy) => {
                result
                    .aggregate_failures
                    .append(&mut legacy.aggregate_failures);
                result.merge(legacy);
            }
            Err(why) => {
                log.line(&why.to_string()).map_err(io_fault)?;
                complete = false;
            }
        }
    }
    for (index, row) in plan.iter().enumerate() {
        if let Err(why) = collect(reports, index, &retired, row, &mut result) {
            log.line(&why.to_string()).map_err(io_fault)?;
            complete = false;
        }
    }
    if complete {
        result.verdict = if !result.failures.is_empty() || !result.aggregate_failures.is_empty() {
            PostsubmitVerdict::Red
        } else if only.is_none() || result.absent.is_empty() {
            PostsubmitVerdict::Passed
        } else {
            PostsubmitVerdict::CouldNotRun
        };
    } else if only.is_some() || result.failures.is_empty() && result.aggregate_failures.is_empty() {
        return Err(Diagnostic::error(
            &NO_REPORT,
            "postsubmit could not account for every configured test result",
        )
        .into());
    }
    Ok(result)
}

fn collect(
    reports: &Path,
    index: usize,
    retired: &Retired<'_>,
    requested: &Selection,
    result: &mut CheckResult,
) -> Result<()> {
    let evidence: Evidence = read(&reports.join(format!("test-{index}.json")))?;
    if evidence.head != retired.head
        || evidence.config != retired.config
        || evidence.lease != retired.lease
        || !evidence.targets.keys().eq(requested.targets.iter())
    {
        return Err(fault(
            "postsubmit evidence did not match the checked head, config, grant and targets",
        ));
    }
    let mut executable = true;
    for (name, target) in evidence.targets {
        executable &= collect_target(&name, target, requested.case.as_deref(), result)?;
    }
    if !executable || evidence.exit > 2 || (evidence.exit == 2 && requested.case.is_none()) {
        return Err(fault("a configured test target could not finish"));
    }
    Ok(())
}

fn collect_target(
    name: &str,
    target: Target,
    requested: Option<&str>,
    result: &mut CheckResult,
) -> Result<bool> {
    match target {
        Target::Incomplete => Ok(false),
        Target::Absent => {
            let id =
                requested.ok_or_else(|| fault("postsubmit full target reported an absent case"))?;
            result.add(case_id(name, id.into()), CaseOutcome::Absent)?;
            Ok(true)
        }
        Target::Complete {
            cases,
            aggregate_failed,
        } => {
            if let Some(id) = requested
                && (aggregate_failed || cases.len() != 1 || !cases.contains_key(id))
            {
                return Err(fault("postsubmit did not run exactly the requested case"));
            }
            for (id, status) in cases {
                let outcome = match status {
                    CaseStatus::Passed => CaseOutcome::Passed,
                    CaseStatus::Failed => CaseOutcome::Failed,
                    _ => return Err(fault("postsubmit reported a nonterminal case")),
                };
                result.add(case_id(name, id), outcome)?;
            }
            if aggregate_failed {
                result.aggregate_failures.push(name.to_owned());
            }
            Ok(true)
        }
    }
}

fn case_id(name: &str, id: String) -> FailureId {
    let id = CaseId(id);
    FailureId {
        suite: Suite::Target(name.to_owned()),
        binary: id.group().unwrap_or_default().to_owned(),
        case: id.name().to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn incomplete_replay_has_a_could_not_run_diagnostic() {
        let target = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target");
        let reports = tempfile::tempdir_in(target).unwrap();
        let evidence = Evidence {
            head: "head".into(),
            config: "config".into(),
            lease: "lease".into(),
            exit: 3,
            targets: BTreeMap::from([("service".into(), Target::Incomplete)]),
        };
        let reports = reports.path();
        std::fs::write(
            reports.join("test-0.json"),
            serde_json::to_vec(&evidence).unwrap(),
        )
        .unwrap();
        let mut log = Log::create(&reports.join("log")).unwrap();
        let case = "suite::integration example";
        let only = BTreeSet::from([case_id("service", case.into())]);
        let retired = Retired {
            head: "head",
            config: "config",
            lease: "lease",
            status: 0,
        };
        let plan = [Selection {
            targets: vec!["service".into()],
            case: Some(case.into()),
        }];
        let why = check(reports, retired, &plan, Some(&only), None, &mut log).unwrap_err();
        assert_eq!(why.code.id, NO_REPORT.id);
    }

    #[test]
    fn replay_accounts_for_the_exact_case_even_when_two_binaries_use_the_same_name() {
        let requested = "first::integration shared_case";
        let mut result = CheckResult::empty();
        let other = Target::Complete {
            cases: BTreeMap::from([("second::integration shared_case".into(), CaseStatus::Passed)]),
            aggregate_failed: false,
        };
        assert!(collect_target("service", other, Some(requested), &mut result).is_err());
        assert!(
            !collect_target("service", Target::Incomplete, Some(requested), &mut result).unwrap()
        );
        assert!(result.absent.is_empty());
        assert!(collect_target("service", Target::Absent, Some(requested), &mut result).unwrap());
        assert_eq!(
            result.absent,
            BTreeSet::from([case_id("service", requested.into())])
        );
    }

    #[test]
    fn aggregate_red_is_retained_beside_a_case_from_another_target() {
        let mut result = CheckResult::empty();
        let failed = Target::Complete {
            cases: BTreeMap::from([("delivery::integration check".into(), CaseStatus::Failed)]),
            aggregate_failed: false,
        };
        let opaque = Target::Complete {
            cases: BTreeMap::new(),
            aggregate_failed: true,
        };
        collect_target("service", failed, None, &mut result).unwrap();
        collect_target("wrapper", opaque, None, &mut result).unwrap();
        assert_eq!(result.failures.len(), 1);
        assert_eq!(result.aggregate_failures, ["wrapper"]);
    }
}
