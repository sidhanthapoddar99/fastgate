//! A target's input audit, and the path inventory the cache may independently verify.

mod coverage;
pub(crate) mod policy;
mod providers;
pub(crate) mod store;
mod verification;

use super::{load_args::load_args, run};
use crate::frame::spec::{Doc, Example, Failure, Group, Outcome, Spec};
use crate::runview;
use clap::{Arg, ArgAction, Command};
use fast_gate_config::Loaded;
use fast_gate_diag::{Diagnostic, codes::run as code};
use fast_gate_git::Repo;
use fast_gate_home::{Home, ProjectId};
use fast_gate_observe::probe;
use fast_gate_run::session::{Observations, Report, TargetReport};
use std::{path::Path, time::Instant};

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
            Example {
                run: "fast-gate audit bundle --prepare --case reader::reader --help",
                does: "Show the flags for recording the prepare plan of one case",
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
        wrapper: false,
    }],
    env: run::RUN_VARS,
};

fn command() -> Command {
    Command::new("audit")
        .about("Run one target under the observed-inputs recorder")
        .arg(
            Arg::new("targets")
                .value_name("TARGET")
                .num_args(1..)
                .required(true)
                .help("Record one named target, or a selection of targets with --prepare"),
        )
        .arg(
            Arg::new("prepare")
                .long("prepare")
                .action(ArgAction::SetTrue)
                .help("Record the shared producer and verify its declared writes"),
        )
        .arg(
            Arg::new("case")
                .long("case")
                .value_name("ID")
                .requires("prepare")
                .help("Verify only the prepare plan for this exact case"),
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
    let root = loaded.root.clone();
    let repo = verification::read("repository discovery", probe::deadline(None), move || {
        Repo::open(&root)
    })??;
    policy::for_run(loaded, &repo, names, audit)
        .map_err(|why| Box::new(Diagnostic::error(&code::AUDIT_INCOMPLETE, why)))
}

pub(super) fn finish(
    loaded: &Loaded,
    home: &Home,
    project: &ProjectId,
    commit: Option<String>,
    clean_at_start: bool,
    report: Report,
    rerun: &str,
) -> Result<Outcome, Failure> {
    let exit = run::worst(&report);
    let failures = runview::failures::collect(&report.targets, rerun);
    let failure_text = runview::failures::text(&failures, 30).0;
    let loaded = loaded.clone();
    let until = probe::deadline(None);
    let verified = verification::read("post-run verification", until, move || {
        verification::inventory(&loaded, commit, clean_at_start, &report, until)
    })??;
    let audit = store::save(home, project, &verified.target, verified.audit, until)
        .map_err(|why| Diagnostic::error(&code::AUDIT_INCOMPLETE, why))?;
    let count: usize = audit.runs.iter().map(|run| run.inputs.len()).sum();
    let mut outcome = Outcome::new()
        .text(format!(
            "fast-gate audit {} recorded {count} input observations at {}\nlog: {}\n{failure_text}",
            verified.target,
            audit.commit,
            verified.log.display()
        ))
        .field("target", &verified.target)
        .field("log", &verified.log)
        .field("audit", &audit)
        .diagnostics(verified.findings)
        .exit(exit);
    if !audit.passed {
        outcome = outcome.next("fast-gate check");
    }
    Ok(outcome)
}

pub(super) fn source_at_start(root: &Path) -> fast_gate_diag::Result<(Option<String>, bool)> {
    let root = root.to_owned();
    verification::read("source verification", probe::deadline(None), move || {
        let repo = Repo::open(&root)?;
        let head = repo.head()?;
        let clean = head
            .as_deref()
            .is_some_and(|commit| verification::source_is_clean(&repo, commit));
        Ok((head, clean))
    })?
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
    let loaded = loaded.clone();
    let until = probe::deadline(None);
    verification::read("saved audit verification", until, move || {
        check_saved(&loaded, until)
    })?
}

fn check_saved(loaded: &Loaded, until: Instant) -> Result<Vec<Diagnostic>, Failure> {
    let home = fast_gate_home::locate()?;
    let strict = loaded.project.target.values().any(|t| t.value.audit.strict);
    if !strict && !fast_gate_home::Area::Runs.path(&home.path).is_dir() {
        return Ok(Vec::new());
    }
    let project = runview::project_id(loaded)?;
    let repo = Repo::open(&loaded.root)?;
    let inventory = coverage::Inventory::read(&repo, loaded, until)?;
    let rules = store::stamp(loaded);
    let source = repo
        .head()?
        .filter(|commit| verification::source_is_clean(&repo, commit));
    let mut findings = Vec::new();
    for (name, target) in &loaded.project.target {
        let observed = verification::check_target(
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

fn need_audit(target: &str, why: &str) -> Diagnostic {
    Diagnostic::error(&code::AUDIT_INCOMPLETE, format!("target `{target}`: {why}"))
        .next(format!("fast-gate audit {target}"))
}

pub(super) fn digest(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}
