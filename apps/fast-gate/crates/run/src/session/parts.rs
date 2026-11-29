//! Run ordered leaf targets under their parent's admission, with a log per leaf.

use super::{
    Move, Phase, Request, TargetReport, exit_of, faulted, spare_filter_misses, steps, target,
};
use crate::CaseId;
use crate::contract::Filter;
use crate::driver::Event;
use crate::machine::LoadWatch;
use crate::process::Launcher;
use crate::verdict::TargetStatus;
use fast_gate_diag::{Diagnostic, codes::run as code};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

pub enum PartReport {
    Result {
        name: String,
        status: TargetStatus,
        tool: Option<String>,
        log: PathBuf,
        wall: Duration,
        filterable: bool,
        skipped: usize,
    },
    Filtered {
        name: String,
    },
    NotRun {
        name: String,
    },
}

impl PartReport {
    pub fn name(&self) -> &str {
        match self {
            Self::Result { name, .. } | Self::Filtered { name } | Self::NotRun { name } => name,
        }
    }
}

pub(super) fn case_name(part: &str, id: &str) -> String {
    format!("{part}::{id}")
}

pub(super) fn run(
    req: &Request<'_>,
    parent: &target::In<'_>,
    names: &[String],
    watch: &LoadWatch,
    done: &mut steps::Done,
    progress: &mut dyn FnMut(Event<'_>),
    phase: &mut Phase,
) -> TargetReport {
    let started = Instant::now();
    let log_name = format!("{}.log", parent.name);
    let log = req.dir.path().join(&log_name);
    let folder = match req.dir.claim_child(parent.name) {
        Ok(folder) => folder,
        Err(why) => {
            return faulted(
                parent.name,
                log,
                Diagnostic::error(&code::CANNOT_START, why),
            );
        }
    };
    let logger = match Launcher::new(req.root, &[], &BTreeMap::new(), req.dir, &log_name, None) {
        Ok(logger) => logger,
        Err(d) => return faulted(parent.name, log, *d),
    };
    let input = target::In {
        dir: &folder,
        ..*parent
    };
    let collected = collect(req, &input, names, watch, done, progress, phase);
    let mut report = report(parent, names, collected);
    for part in &report.parts {
        logger.note(&format!("part {}: {}", part.name(), part.status_name()));
    }
    report.log = log;
    report.wall = started.elapsed();
    report
}

enum Selection {
    All,
    Case(Filter),
    Excluded,
}

impl Selection {
    fn for_part(part: &str, filter: Option<&Filter>) -> Self {
        let Some(Filter::Case(id)) = filter else {
            return Self::All;
        };
        match id.0.strip_prefix(&format!("{part}::")) {
            Some(raw) if !raw.is_empty() => Self::Case(Filter::Case(CaseId(raw.to_owned()))),
            _ => Self::Excluded,
        }
    }
}

struct Collected {
    observed: Vec<TargetReport>,
    untouched: Vec<String>,
}

fn collect(
    req: &Request<'_>,
    parent: &target::In<'_>,
    names: &[String],
    watch: &LoadWatch,
    done: &mut steps::Done,
    progress: &mut dyn FnMut(Event<'_>),
    phase: &mut Phase,
) -> Collected {
    let mut observed = Vec::new();
    for (offset, name) in names.iter().enumerate() {
        let selected = Selection::for_part(name, parent.filter);
        let filter = match &selected {
            Selection::All => parent.filter,
            Selection::Case(filter) => Some(filter),
            Selection::Excluded => continue,
        };
        let Some(run) = req.config.runs.get(name) else {
            observed.push(target::unknown(req, name));
            return Collected {
                observed,
                untouched: names[offset + 1..].to_vec(),
            };
        };
        let part = target::In {
            name,
            run,
            filter,
            part: Some((name, offset)),
            ..*parent
        };
        let leaf = one(req, &part, watch, done, progress, phase);
        let next = Admission::after(&leaf, req.fail_fast);
        observed.push(leaf);
        if next == Admission::Stop {
            let untouched = names[offset + 1..]
                .iter()
                .filter(|name| {
                    !matches!(
                        Selection::for_part(name, parent.filter),
                        Selection::Excluded
                    )
                })
                .cloned()
                .collect::<Vec<_>>();
            if matches!(phase, Phase::Around(_)) {
                phase.advance(Move::Part {
                    target: parent.name.to_owned(),
                    part: name.to_owned(),
                    untouched: untouched.clone(),
                });
            }
            return Collected {
                observed,
                untouched,
            };
        }
    }
    Collected {
        observed,
        untouched: Vec::new(),
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Admission {
    Continue,
    Stop,
}

impl Admission {
    fn after(leaf: &TargetReport, fail_fast: bool) -> Self {
        if leaf.filter_missed || leaf.status == TargetStatus::Passed {
            return Self::Continue;
        }
        if leaf.status != TargetStatus::Failed
            || fail_fast
            || leaf
                .diagnostics
                .iter()
                .any(|d| d.code.id == code::TARGET_FAILED.id)
        {
            Self::Stop
        } else {
            Self::Continue
        }
    }
}

fn one(
    req: &Request<'_>,
    part: &target::In<'_>,
    watch: &LoadWatch,
    done: &mut steps::Done,
    progress: &mut dyn FnMut(Event<'_>),
    phase: &mut Phase,
) -> TargetReport {
    if let Some((step, why)) = steps::run_needed(req, part.run, done, part.slice) {
        return steps::blocked(req, part.name, &step, why.as_deref());
    }
    target::run(req, part, watch, progress, phase)
}

fn report(parent: &target::In<'_>, names: &[String], mut results: Collected) -> TargetReport {
    let target = parent.name;
    let mut combined = TargetReport {
        name: target.to_owned(),
        status: TargetStatus::NoTests,
        cases: Vec::new(),
        skipped: 0,
        diagnostics: Vec::new(),
        filter_missed: results.observed.iter().all(|p| p.filter_missed),
        tool: None,
        filterable: false,
        wall: Duration::ZERO,
        peak_bytes: None,
        peak_scope: "none",
        log: PathBuf::new(),
        parts: Vec::new(),
    };
    spare_filter_misses(&mut results.observed);
    combined.status = match exit_of(&results.observed) {
        0 => TargetStatus::Passed,
        1 => TargetStatus::Failed,
        2 if combined.filter_missed => TargetStatus::NoTests,
        _ => TargetStatus::NotRun,
    };
    if results.observed.is_empty() {
        combined.diagnostics.push(Diagnostic::error(
            &code::FILTER_MATCHES_NOTHING,
            format!("target `{target}`: no part matches the requested case"),
        ));
        combined.status = TargetStatus::NoTests;
    }
    let mut observed = results.observed.into_iter().peekable();
    for name in names {
        let part = if observed.peek().is_some_and(|leaf| leaf.name == *name) {
            merge(
                &mut combined,
                observed.next().expect("the part was observed"),
            )
        } else if results.untouched.contains(name) {
            PartReport::NotRun { name: name.clone() }
        } else {
            PartReport::Filtered { name: name.clone() }
        };
        combined.parts.push(part);
    }
    combined
}

fn merge(combined: &mut TargetReport, leaf: TargetReport) -> PartReport {
    combined.peak_bytes = combined.peak_bytes.max(leaf.peak_bytes);
    if combined.peak_bytes.is_some() {
        combined.peak_scope = "cgroup slice";
    }
    combined.skipped += leaf.skipped;
    combined.diagnostics.extend(leaf.diagnostics);
    combined
        .cases
        .extend(leaf.cases.into_iter().map(|mut case| {
            case.result.id.0 = case_name(&leaf.name, &case.result.id.0);
            case
        }));
    if leaf.filter_missed {
        PartReport::Filtered { name: leaf.name }
    } else {
        PartReport::Result {
            name: leaf.name,
            status: leaf.status,
            tool: leaf.tool,
            log: leaf.log,
            wall: leaf.wall,
            filterable: leaf.filterable,
            skipped: leaf.skipped,
        }
    }
}

impl PartReport {
    pub fn status_name(&self) -> &'static str {
        match self {
            Self::Result { status, .. } => status.name(),
            Self::Filtered { .. } => "filtered",
            Self::NotRun { .. } => "not_run",
        }
    }
}
