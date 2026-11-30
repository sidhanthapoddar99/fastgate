//! A target's input audit, and the path inventory the cache may independently verify.

mod coverage;
pub(crate) mod policy;
mod providers;
pub(crate) mod store;

use super::{load_args::load_args, run};
use crate::frame::spec::{Doc, Example, Exit, Failure, Group, Outcome, Spec};
use crate::runview;
use clap::{Arg, Command};
use fast_gate_config::Loaded;
use fast_gate_diag::{Diagnostic, codes::run as code};
use fast_gate_git::Repo;
use fast_gate_home::{Home, ProjectId};
use fast_gate_run::session::{Observations, Report, TargetReport};
use std::path::Path;

pub const SPEC: Spec = Spec {
    name: "audit",
    group: Group::Lint,
    command,
    run: run::audit,
    docs: &[Doc {
        path: "audit",
        examples: &[
            Example {
                run: "fast-gate audit t",
                does: "Record the paths a named target and its children read",
            },
            Example {
                run: "fast-gate audit t --config fast-gate.toml --tier fast --budget 1m",
                does: "Run t under the input recorder and check the paths against its declarations",
            },
        ],
        failing: &[Example {
            run: "fast-gate audit no-such-target",
            does: "Exit 2: the named target is unknown",
        }],
        related: &["check", "run"],
        exit_codes: &[
            (0, "the target passed and no strict audit finding failed"),
            (1, "the target or its strict input audit failed"),
            (2, "the target or project configuration is invalid"),
            (3, "the audit could not record or check the input inventory"),
        ],
        schema: Some(include_str!("../../../../../schemas/commands/audit.json")),
        env: None,
    }],
    env: run::RUN_VARS,
};

fn command() -> Command {
    Command::new("audit")
        .about("Run one target under the observed-inputs recorder")
        .arg(
            Arg::new("targets")
                .value_name("TARGET")
                .required(true)
                .help("Record this named target, including opt-in targets and child processes"),
        )
        .args(load_args())
}

pub(super) fn observations(
    loaded: &Loaded,
    names: &[String],
    audit: bool,
) -> fast_gate_diag::Result<Option<Observations>> {
    if !audit {
        return Ok(None);
    }
    let repo = Repo::open(&loaded.root)?;
    policy::for_run(loaded, &repo, names, audit)
        .map_err(|why| Box::new(Diagnostic::error(&code::AUDIT_INCOMPLETE, why)))
}

pub(super) fn finish(
    loaded: &Loaded,
    home: &Home,
    project: &ProjectId,
    commit: Option<String>,
    clean_at_start: bool,
    report: &Report,
    exit: Exit,
) -> Result<Outcome, Failure> {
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
    let inventory = coverage::Inventory::read(&repo, loaded)?;
    let (mut all, unkeyable) = findings(loaded, &inventory, target);
    let clean_source = clean_at_start && source_is_clean(&repo, &commit);
    if !clean_source {
        all.push(need_audit(
            &target.name,
            "the audited source could not be verified at HEAD",
        ));
    }
    if let Some(fault) = environment_fault(loaded, &target.name) {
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
    store::save(home, project, &target.name, &audit)
        .map_err(|why| Diagnostic::error(&code::AUDIT_INCOMPLETE, why))?;
    let strict = loaded.project.target[&target.name].value.audit.strict;
    let count: usize = audit.runs.iter().map(|run| run.inputs.len()).sum();
    let mut outcome = Outcome::new()
        .text(format!(
            "fast-gate audit {} recorded {count} input observations at {}\nlog: {}\n",
            target.name,
            audit.commit,
            target.log.display()
        ))
        .field("target", &target.name)
        .field("log", &target.log)
        .field("audit", &audit)
        .diagnostics(coverage::severity(all, strict))
        .diagnostics(unkeyable)
        .exit(exit);
    if !passed {
        outcome = outcome.next("fast-gate check");
    }
    Ok(outcome)
}

pub(super) fn source_is_clean(repo: &Repo, commit: &str) -> bool {
    repo.clean_at(commit, |path| !fast_gate_observe::forbidden(path))
        .unwrap_or(false)
}

fn findings(
    loaded: &Loaded,
    inventory: &coverage::Inventory,
    target: &TargetReport,
) -> (Vec<Diagnostic>, Vec<Diagnostic>) {
    let mut inputs = Vec::new();
    let mut incomplete = Vec::new();
    if target.observations.is_empty() {
        incomplete.push(need_audit(&target.name, "the target produced no trace"));
    } else if matches!(
        target.status,
        fast_gate_run::TargetStatus::NotRun | fast_gate_run::TargetStatus::NoTests
    ) {
        incomplete.push(need_audit(&target.name, "the full target did not run"));
    }
    for evidence in &target.observations {
        let lane = &evidence.identity().lane;
        let Some(name) = observed_target(loaded, &target.name, lane) else {
            incomplete.push(need_audit(
                &target.name,
                "the recording names an unknown part",
            ));
            continue;
        };
        inputs.extend(inventory.issues(loaded, &target.name, name, evidence.inputs()));
        let strict = loaded.project.target[&target.name].value.audit.strict;
        incomplete.extend(coverage::unkeyable(name, evidence.unkeyable(), strict));
    }
    (inputs, incomplete)
}

fn observed_target<'a>(loaded: &Loaded, target: &'a str, lane: &'a str) -> Option<&'a str> {
    match &loaded.config.runs.get(target)?.kind {
        fast_gate_config::RunKind::Parts(parts) => {
            parts.iter().any(|part| part == lane).then_some(lane)
        }
        _ => (lane == "whole").then_some(target),
    }
}

fn environment_fault(loaded: &Loaded, name: &str) -> Option<Diagnostic> {
    let bound = |name: &str| {
        loaded.config.runs.get(name).is_some_and(|run| {
            loaded.project.target[name]
                .value
                .audit
                .environment
                .as_ref()
                .is_some_and(|names| fast_gate_run::session::has_persistent_environment(run, names))
        })
    };
    let verified = match loaded.config.runs.get(name).map(|run| &run.kind) {
        Some(fast_gate_config::RunKind::Parts(parts)) => parts.iter().all(|part| bound(part)),
        _ => bound(name),
    };
    (!verified).then(|| {
        need_audit(
            name,
            "the audit environment cannot be verified from the execution settings",
        )
    })
}

pub(super) fn check(loaded: &Loaded) -> Result<Vec<Diagnostic>, Failure> {
    let home = fast_gate_home::locate()?;
    let strict = loaded.project.target.values().any(|t| t.value.audit.strict);
    if !strict && !fast_gate_home::Area::Runs.path(&home.path).is_dir() {
        return Ok(Vec::new());
    }
    let project = runview::project_id(loaded)?;
    let repo = Repo::open(&loaded.root)?;
    let inventory = coverage::Inventory::read(&repo, loaded)?;
    let rules = store::stamp(loaded);
    let source = repo.head()?.filter(|commit| source_is_clean(&repo, commit));
    let mut findings = Vec::new();
    for (name, target) in &loaded.project.target {
        let observed = check_target(
            loaded,
            &home.path,
            &project,
            &inventory,
            name,
            &rules,
            source.as_deref(),
        );
        findings.extend(coverage::severity(observed, target.value.audit.strict));
    }
    Ok(findings)
}

fn check_target(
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

fn need_audit(target: &str, why: &str) -> Diagnostic {
    Diagnostic::error(&code::AUDIT_INCOMPLETE, format!("target `{target}`: {why}"))
        .next(format!("fast-gate audit {target}"))
}

fn digest(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}
