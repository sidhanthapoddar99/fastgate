//! Bounded audit verification reads and the inventory they produce.

use super::{coverage, environment_fault, need_audit, observed_target, store};
use crate::frame::spec::Failure;
use fast_gate_config::Loaded;
use fast_gate_diag::{Diagnostic, codes::run as code};
use fast_gate_git::Repo;
use fast_gate_home::ProjectId;
use fast_gate_observe::probe;
use fast_gate_run::session::Report;
use std::{
    io,
    path::{Path, PathBuf},
    time::Instant,
};

pub(super) struct VerifiedAudit {
    pub audit: store::Audit,
    pub target: String,
    pub log: PathBuf,
    pub findings: Vec<Diagnostic>,
}

pub(super) fn inventory(
    loaded: &Loaded,
    commit: Option<String>,
    clean_at_start: bool,
    report: &Report,
    until: Instant,
) -> Result<VerifiedAudit, Failure> {
    let target = report.targets.first().ok_or_else(|| {
        Diagnostic::error(
            &code::AUDIT_INCOMPLETE,
            "the selected target has no run report",
        )
    })?;
    let repo = Repo::open(&loaded.root)?;
    let current = repo.head()?;
    let commit = commit
        .filter(|before| current.as_ref() == Some(before))
        .ok_or_else(|| {
            Diagnostic::error(
                &code::AUDIT_INCOMPLETE,
                "the repository HEAD was missing or changed during the audit",
            )
        })?;
    let inventory = coverage::Inventory::read(&repo, loaded, until)?;
    let (mut all, unkeyable) = super::findings(loaded, &inventory, target);
    let clean_source = clean_at_start && source_is_clean(&repo, &commit);
    if !clean_source {
        all.push(super::need_audit(
            &target.name,
            "the audited source could not be verified at HEAD",
        ));
    }
    if let Some(fault) = super::environment_fault(loaded, &target.name) {
        all.push(fault);
    }
    let passed = all.is_empty() && unkeyable.is_empty();
    let audit = store::Audit::new(
        commit,
        store::stamp(loaded),
        clean_source,
        passed,
        &target.observations,
    );
    let strict = loaded.project.target[&target.name].value.audit.strict;
    let mut findings = coverage::severity(all, strict);
    findings.extend(unkeyable);
    Ok(VerifiedAudit {
        audit,
        target: target.name.clone(),
        log: target.log.clone(),
        findings,
    })
}

pub(super) fn source_is_clean(repo: &Repo, commit: &str) -> bool {
    repo.clean_at(commit, |path| !fast_gate_observe::forbidden(path))
        .unwrap_or(false)
}

pub(super) fn read<T: Send + 'static>(
    operation: &str,
    until: Instant,
    read: impl FnOnce() -> T + Send + 'static,
) -> fast_gate_diag::Result<T> {
    probe::within(until, read).map_err(|why| {
        Box::new(Diagnostic::error(
            &code::AUDIT_INCOMPLETE,
            fault(operation, &why),
        ))
    })
}

pub(super) fn fault(operation: &str, why: &io::Error) -> String {
    if why.kind() == io::ErrorKind::TimedOut {
        format!("audit {operation} timed out")
    } else {
        format!("audit {operation} could not complete: {why}")
    }
}

pub(super) fn check_target(
    loaded: &Loaded,
    home: &Path,
    project: &ProjectId,
    inventory: &coverage::Inventory,
    name: &str,
    rules: &str,
    source: Option<&str>,
) -> Vec<Diagnostic> {
    let strict = loaded.project.target[name].value.audit.strict;
    let audit = match store::read(home, project, name) {
        Ok(Some(audit)) if !audit.fresh(rules, loaded.project.audit.max_age_seconds, name) => {
            return vec![need_audit(
                name,
                "the audit is stale or its execution settings changed",
            )];
        }
        Ok(Some(audit)) if audit.clean_source && source == Some(audit.commit.as_str()) => audit,
        Ok(Some(_)) => {
            return vec![need_audit(
                name,
                "the audited source changed or is unverified",
            )];
        }
        Ok(None) if strict => return vec![need_audit(name, "the target has no audit")],
        Ok(None) => return Vec::new(),
        Err(why) => return vec![need_audit(name, &why)],
    };
    let mut findings: Vec<_> = environment_fault(loaded, name).into_iter().collect();
    for run in &audit.runs {
        let Some(target) = observed_target(loaded, name, &run.identity.lane) else {
            findings.push(need_audit(name, "the audit names an unknown part"));
            continue;
        };
        findings.extend(inventory.issues(loaded, name, target, &run.inputs));
        findings.extend(coverage::unkeyable(target, &run.unkeyable, strict));
    }
    if !audit.passed && findings.is_empty() {
        findings.push(need_audit(name, "the recorded inventory did not pass"));
    }
    findings
}
