//! Carry the normal runner's adjudicated cases back to the postsubmit supervisor.

use crate::frame::spec::Failure;
use clap::{Arg, ArgAction, value_parser};
use fastgate_queue::{Class, Lease, Priority};
use fastgate_run::session::{Report, TargetReport};
use fastgate_run::verdict::{CaseStatus, TargetStatus, Why};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;

pub(crate) const ARG: &str = "postsubmit-evidence";
pub(crate) const PROTECTED: &str = "postsubmit-protected";
pub(crate) const LIMIT: usize = 32 * 1024 * 1024;

pub(super) fn arg() -> Arg {
    Arg::new(ARG)
        .long(ARG)
        .hide(true)
        .value_parser(value_parser!(PathBuf))
        .requires_all(["targets", "no-cache", "no-fail-fast"])
        .conflicts_with_all(["changed", "filter", "test-presubmit"])
}

pub(super) fn protected_arg() -> Arg {
    Arg::new(PROTECTED)
        .long(PROTECTED)
        .hide(true)
        .action(ArgAction::SetTrue)
        .requires(ARG)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Evidence {
    pub lease: String,
    pub head: String,
    pub config: String,
    pub exit: u8,
    pub targets: BTreeMap<String, Target>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Target {
    Complete {
        cases: BTreeMap<String, CaseStatus>,
        aggregate_failed: bool,
    },
    Absent,
    Incomplete,
}

pub(super) fn require_grant(
    required: bool,
    protected: bool,
    lease: Option<&fastgate_queue::Lease>,
) -> Result<(), Failure> {
    if required && !lease.is_some_and(|lease| matches_grant(lease, protected)) {
        return Err(super::machine::unleased());
    }
    Ok(())
}

pub(crate) fn matches_grant(lease: &Lease, protected: bool) -> bool {
    if protected {
        let who = &lease.record().ticket.who;
        who.class == Class::Suite && who.priority == Priority::Normal
    } else {
        lease.is_speculative()
    }
}

pub(crate) fn config_digest(loaded: &fastgate_config::Loaded) -> Result<String, Failure> {
    let bytes = serde_json::to_vec(&loaded.project).map_err(super::machine::output_fault)?;
    Ok(fastgate_tree::Digest(Sha256::digest(bytes).into()).to_string())
}

pub(super) fn write(
    path: Option<&PathBuf>,
    machine: Option<&super::machine::Reserved>,
    head: Option<&str>,
    report: &Report,
    home: &fastgate_home::Home,
    loaded: &fastgate_config::Loaded,
) -> Result<(), Failure> {
    let Some(path) = path else {
        return Ok(());
    };
    let lease = machine
        .ok_or_else(super::machine::unleased)?
        .postsubmit_lease();
    let Some(head) = head else {
        return Err(super::machine::fault("postsubmit has no checked commit"));
    };
    let keys = home.existing_case_keys()?;
    let mut targets = BTreeMap::new();
    for target in &report.targets {
        if targets
            .insert(target.name.clone(), summarize(target, keys.as_ref()))
            .is_some()
        {
            return Err(super::machine::fault("postsubmit saw a repeated target"));
        }
    }
    let evidence = Evidence {
        lease: lease.into(),
        head: head.into(),
        config: config_digest(loaded)?,
        exit: report.exit(),
        targets,
    };
    let bytes =
        crate::frame::emit::bounded_json(&evidence, LIMIT).map_err(super::machine::output_fault)?;
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .and_then(|mut file| file.write_all(bytes.as_bytes()))
        .map_err(super::machine::output_fault)
}

fn summarize(target: &TargetReport, keys: Option<&fastgate_home::CaseKeys>) -> Target {
    if target.filter_missed && target.status == TargetStatus::NoTests {
        return Target::Absent;
    }
    if target.exit() > 1 || target.status == TargetStatus::NoTests {
        return Target::Incomplete;
    }
    let mut cases = BTreeMap::new();
    let mut aggregate_failed = false;
    for case in &target.cases {
        if case.result.reused
            || case.result.retry_count_unknown
            || !case.result.earlier.is_empty()
            || case.result.retries.is_some_and(|retries| retries != 0)
            || matches!(case.status, CaseStatus::Unjudged | CaseStatus::NotRun)
        {
            return Target::Incomplete;
        }
        if replayable(target, case, keys) {
            if cases
                .insert(case.result.id.0.clone(), case.status)
                .is_some()
            {
                return Target::Incomplete;
            }
        } else {
            aggregate_failed |= case.status == CaseStatus::Failed;
        }
    }
    aggregate_failed |=
        target.exit() == 1 && !cases.values().any(|status| *status == CaseStatus::Failed);
    Target::Complete {
        cases,
        aggregate_failed,
    }
}

fn replayable(
    target: &TargetReport,
    case: &fastgate_run::verdict::Judged,
    keys: Option<&fastgate_home::CaseKeys>,
) -> bool {
    let id = &case.result.id;
    let raw = keys.is_some_and(|keys| case.case_key.as_ref() == Some(&keys.for_case(&id.0)));
    let filterable = target.filterable
        || target.parts.iter().any(|part| {
            matches!(part, fastgate_run::session::PartReport::Result { name, filterable: true, .. }
                if id.0.strip_prefix(name).is_some_and(|suffix| suffix.starts_with("::")))
        });
    filterable
        && raw
        && !id.is_doctest()
        && !case.result.whole
        && matches!(case.why, None | Some(Why::Failed))
}
