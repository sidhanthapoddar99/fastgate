//! Chooses the execution and environment that are allowed to produce input evidence.

use super::{Request, target};
use crate::CaseId;
use crate::contract::{CaseSubset, RustCaseEvidence};
use crate::verdict::CaseStatus;
use fastgate_config::{Run, RunKind};
use fastgate_observe::{Policy, Recorder, RunIdentity, Unkeyable, probe};
use std::collections::BTreeMap;

/// Targets selected for a fresh audit or a full, recordable execution.
pub struct Observations {
    pub policy: Policy,
    pub targets: BTreeMap<String, Option<Vec<String>>>,
    pub audit: bool,
    pub result_cache: bool,
    /// A complete question log for the tree cache, instead of ordinary input stamps.
    pub narrow: bool,
    /// The Fastgate home authorized to hold persistent recorded test scratch.
    pub stable_temp_home: Option<std::path::PathBuf>,
}

pub(super) struct Watched {
    pub recorder: Recorder,
    pub environment: Option<BTreeMap<String, String>>,
    pub narrow: bool,
}

/// The full discovered inventory and closed case observations from the primary verdict.
pub struct RustCaseRecordings {
    pub inventory: Vec<CaseId>,
    pub evidence: Box<RustCaseEvidence>,
    pub producer: Option<crate::folder::RustProducerLease>,
}

/// Private results of the applied internal selection, before case IDs are masked.
pub struct SubsetVerdict {
    pub applied: CaseSubset,
    pub cases: Vec<(CaseId, CaseStatus)>,
}

pub(super) fn rust_cases(req: &Request<'_>, target: &target::In<'_>) -> bool {
    req.record_rust_cases
        && req.queue_job
        && req.staging.is_none()
        && target.part.is_none()
        && target.filter.is_none()
        && target.run.wrap.is_empty()
        && matches!(&target.run.kind, RunKind::Nextest(settings) if settings.embedded)
}

pub(super) fn target(
    req: &Request<'_>,
    t: &target::In<'_>,
) -> fastgate_diag::Result<Option<Watched>> {
    if rust_cases(req, t) {
        return Ok(None);
    }
    observe(req, t, None)
}

pub(super) fn file(
    req: &Request<'_>,
    t: &target::In<'_>,
    file: &str,
) -> fastgate_diag::Result<Option<Watched>> {
    observe(req, t, Some(crate::command::per_file::lane(file)))
}

fn observe(
    req: &Request<'_>,
    t: &target::In<'_>,
    file_lane: Option<String>,
) -> fastgate_diag::Result<Option<Watched>> {
    let Some(plan) = req.observation else {
        return Ok(None);
    };
    let (target, lane) = t
        .part
        .map_or((t.name, "whole"), |part| (part.parent, t.name));
    let lane = file_lane.unwrap_or_else(|| lane.to_owned());
    let Some(allowed) = plan
        .targets
        .get(t.name)
        .or_else(|| plan.targets.get(target))
    else {
        return Ok(None);
    };
    if !plan.audit && (t.filter.is_some() || (t.part.is_some() && !plan.result_cache)) {
        return Ok(None);
    }
    if plan.result_cache {
        let mut recorder = Recorder::new(
            plan.policy.clone(),
            RunIdentity {
                run_id: req.run_id.to_owned(),
                target: target.to_owned(),
                lane,
            },
        );
        if plan.narrow {
            configure_narrow(&mut recorder, req, t);
        } else {
            recorder.ordinary();
            recorder.scratch(req.scratch.path().to_owned());
            if let Some(cwd) = &t.run.cwd {
                recorder.working_dir(cwd.clone());
            }
        }
        return Ok(Some(Watched {
            recorder,
            environment: None,
            narrow: plan.narrow,
        }));
    }
    let environment = allowed
        .as_ref()
        .and_then(|names| scrubbed_environment(t.run, names, |name| t.lease_value(name)));
    if !plan.audit && environment.is_none() {
        return Ok(None);
    }
    let identity = RunIdentity {
        run_id: req.run_id.to_owned(),
        target: target.to_owned(),
        lane,
    };
    let mut recorder = Recorder::new(plan.policy.clone(), identity);
    recorder.scratch(req.scratch.path().to_owned());
    if let Some(cwd) = &t.run.cwd {
        recorder.working_dir(cwd.clone());
    }
    recorder.environment(allowed.iter().flatten().cloned());
    let parent_steps = t.part.and_then(|part| req.config.runs.get(part.parent));
    for step in t
        .run
        .needs
        .iter()
        .chain(parent_steps.into_iter().flat_map(|run| &run.needs))
    {
        recorder.refuse(Unkeyable::UnobservedStep(step.clone()));
    }
    if let Some(manifest) = manifest(t.run) {
        let root = req.root.to_owned();
        let manifest = manifest.to_owned();
        let discovered = probe::within(probe::deadline(None), move || {
            crate::nextest::workspace::root_of(&root, &manifest)
        })
        .map_err(|why| {
            Box::new(fastgate_diag::Diagnostic::error(
                &fastgate_diag::codes::run::AUDIT_INCOMPLETE,
                format!("audit Cargo workspace discovery could not complete: {why}"),
            ))
        })?;
        match discovered {
            Ok(root) => recorder.cargo_workspace(root),
            Err(_) => recorder.refuse(Unkeyable::UnsupportedOperation(
                "cargo-workspace".to_owned(),
            )),
        }
    }
    if environment.is_none() {
        recorder.refuse(Unkeyable::InheritedEnvironment);
    }
    Ok(Some(Watched {
        recorder,
        environment,
        narrow: false,
    }))
}

fn configure_narrow(recorder: &mut Recorder, req: &Request<'_>, t: &target::In<'_>) {
    recorder.narrow();
    let cwd = t.run.cwd.as_deref().unwrap_or(req.root);
    match (cwd.canonicalize(), req.scratch.path().canonicalize()) {
        (Ok(cwd), Ok(scratch)) => {
            recorder.working_dir(cwd);
            recorder.scratch(scratch);
        }
        _ => recorder.refuse(Unkeyable::UnboundPath),
    }
    let parent = t.part.and_then(|part| req.config.runs.get(part.parent));
    for step in t
        .run
        .needs
        .iter()
        .chain(parent.into_iter().flat_map(|run| &run.needs))
    {
        recorder.refuse(Unkeyable::UnobservedStep(step.clone()));
    }
}

/// The same exact environment used for a simple command and for its cache lookup. Returns none
/// when a runner requires a private report or staging environment that the key cannot model yet.
pub fn scrubbed_environment(
    run: &Run,
    names: &[String],
    lease_value: impl Fn(&str) -> Option<String>,
) -> Option<BTreeMap<String, String>> {
    if !can_scrub(run, names) {
        return None;
    }
    let mut env = run.env.clone();
    for name in names {
        if env.contains_key(name) {
            continue;
        }
        if let Some(value) = lease_value(name) {
            env.insert(name.clone(), value);
        } else if !fastgate_queue::LEASE_ENV_NAMES.contains(&name.as_str())
            && let Some(value) = std::env::var_os(name)
        {
            env.insert(name.clone(), value.into_string().ok()?);
        }
    }
    env.insert("_".into(), "/usr/bin/strace".into());
    Some(env)
}

/// Saved audits bind settings in the project stamp. Ambient variables belong to live runs only.
pub fn has_persistent_environment(run: &Run, names: &[String]) -> bool {
    can_scrub(run, names) && names.iter().all(|name| run.env.contains_key(name))
}

fn can_scrub(run: &Run, names: &[String]) -> bool {
    if !matches!(run.kind, RunKind::Command { junit: false, .. }) || !run.needs.is_empty() {
        return false;
    }
    names
        .iter()
        .chain(run.env.keys())
        .all(|name| keyable_name(name))
}

fn keyable_name(name: &str) -> bool {
    !unsafe_in_guard(name)
}

pub(super) fn unsafe_in_guard(name: &str) -> bool {
    !crate::process::scope::valid_name(name)
        || fastgate_process::sandbox::launch::reserved_environment_name(name)
        || name.starts_with("LD_")
        || name.starts_with("FASTGATE_GUARD_")
        || matches!(name, "BASH_ENV" | "ENV" | "GLIBC_TUNABLES" | "LOCPATH")
}

fn manifest(run: &Run) -> Option<&str> {
    match &run.kind {
        RunKind::Nextest(run) => Some(&run.build.manifest),
        RunKind::CargoTest(run) => Some(&run.build.manifest),
        _ => None,
    }
}
