//! Run ordered leaf targets under their parent's admission, with a log per leaf.

use super::{Move, Phase, Request, TargetReport, faulted, spare_filter_miss, steps, target};
use crate::CaseId;
use crate::contract::Filter;
use crate::driver::Event;
use crate::machine::LoadWatch;
use crate::process::Launcher;
use crate::verdict::TargetStatus;
use fastgate_diag::{Diagnostic, codes::run as code};
use serde::Serialize;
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
        reason: Option<StopReason>,
    },
    Filtered {
        name: String,
    },
    NotRun {
        name: String,
        reason: StopReason,
    },
}

impl PartReport {
    pub fn name(&self) -> &str {
        match self {
            Self::Result { name, .. } | Self::Filtered { name } | Self::NotRun { name, .. } => name,
        }
    }
}

#[cfg(test)]
mod tests;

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
    let logger = match Launcher::new(
        req.root,
        &[],
        &BTreeMap::new(),
        req.dir,
        &log_name,
        None,
        parent.share,
    ) {
        Ok(logger) => logger,
        Err(d) => return faulted(parent.name, log, *d),
    };
    let input = target::In {
        dir: &folder,
        ..*parent
    };
    let collected = collect(req, &input, names, watch, done, progress, phase);
    let mut report = report(parent, collected);
    for part in &report.parts {
        logger.note(&format!("part {}: {}", part.name(), part.status_name()));
    }
    report.log = log;
    report.wall = started.elapsed();
    report
}

pub(super) enum Selection {
    All,
    Case(Filter),
    Excluded,
}

impl Selection {
    pub(super) fn for_part(part: &str, filter: Option<&Filter>) -> Self {
        let Some(Filter::Case(id)) = filter else {
            return Self::All;
        };
        match id.0.strip_prefix(&format!("{part}::")) {
            Some(raw) if !raw.is_empty() => Self::Case(Filter::Case(CaseId(raw.to_owned()))),
            _ => Self::Excluded,
        }
    }
}

enum Part {
    Observed(Box<TargetReport>, Option<StopReason>),
    Filtered(String),
    Halted { name: String, reason: StopReason },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    CaseFailure,
    BuildFailure,
    CouldNotRun,
}

#[derive(Debug, PartialEq, Eq)]
enum Admission<'a> {
    Ready,
    Halted { part: &'a str, reason: StopReason },
}

impl<'a> Admission<'a> {
    fn advance(&mut self, part: &'a str, outcome: target::Outcome, fail_fast: bool) {
        use target::Outcome;
        if matches!(self, Self::Halted { .. }) {
            unreachable!("a halted target cannot run another part");
        }
        *self = match (outcome, fail_fast) {
            (Outcome::Passed | Outcome::Filtered, _)
            | (Outcome::Failed(StopReason::CaseFailure), false) => Self::Ready,
            (Outcome::Failed(reason), _) => Self::Halted { part, reason },
        }
    }
}

fn collect(
    req: &Request<'_>,
    parent: &target::In<'_>,
    names: &[String],
    watch: &LoadWatch,
    done: &mut steps::Done,
    progress: &mut dyn FnMut(Event<'_>),
    phase: &mut Phase,
) -> Vec<Part> {
    let mut admission = Admission::Ready;
    let mut parts = Vec::new();
    for (offset, name) in names.iter().enumerate() {
        let selected = Selection::for_part(name, parent.filter);
        let filter = match &selected {
            Selection::All => parent.filter,
            Selection::Case(filter) => Some(filter),
            Selection::Excluded => {
                parts.push(Part::Filtered(name.clone()));
                continue;
            }
        };
        if let Admission::Halted { reason, .. } = admission {
            parts.push(Part::Halted {
                name: name.clone(),
                reason,
            });
            continue;
        }
        let leaf = match req.config.runs.get(name) {
            Some(run) => {
                let part = target::In {
                    name,
                    run,
                    filter,
                    part: Some(target::Part {
                        parent: parent.name,
                        index: offset,
                    }),
                    ..*parent
                };
                one(req, &part, parent.run, watch, done, progress, phase)
            }
            None => target::Leaf::blocked(target::unknown(req, name)),
        };
        let reason = match &leaf.outcome {
            target::Outcome::Failed(reason) => Some(*reason),
            _ => None,
        };
        admission.advance(name, leaf.outcome, req.fail_fast);
        parts.push(Part::Observed(Box::new(leaf.report), reason));
    }
    if let (Admission::Halted { part, .. }, Phase::Around(_)) = (admission, &*phase) {
        phase.advance(Move::Part {
            target: parent.name.to_owned(),
            part: part.to_owned(),
            untouched: parts
                .iter()
                .filter_map(|record| match record {
                    Part::Halted { name, .. } => Some(name.clone()),
                    _ => None,
                })
                .collect(),
        });
    }
    parts
}

fn one(
    req: &Request<'_>,
    part: &target::In<'_>,
    parent: &fastgate_workspace::config::Run,
    watch: &LoadWatch,
    done: &mut steps::Done,
    progress: &mut dyn FnMut(Event<'_>),
    phase: &mut Phase,
) -> target::Leaf {
    if let Some((step, why)) = steps::run_needed(req, part.run, done, part.slice, part.share) {
        let report = steps::blocked(req, part.name, &step, why.as_deref());
        return target::Leaf::blocked(report);
    }
    if let Some((step, why)) = steps::verify_needed(req, parent) {
        return target::Leaf::blocked(steps::blocked(req, part.name, &step, Some(&why)));
    }
    target::run(req, part, watch, progress, phase, None, part.compiler)
}

fn report(parent: &target::In<'_>, records: Vec<Part>) -> TargetReport {
    let target = parent.name;
    let filter_missed = !records
        .iter()
        .any(|record| matches!(record, Part::Observed(leaf, _) if !leaf.filter_missed));
    let mut combined = TargetReport {
        reused: None,
        name: target.to_owned(),
        status: TargetStatus::NoTests,
        cases: Vec::new(),
        skipped: 0,
        diagnostics: Vec::new(),
        filter_missed,
        tool: None,
        filterable: false,
        build_mode: None,
        shared_build: None,
        binaries: Vec::new(),
        stale_guard: None,
        compiled_inputs: None,
        wall: Duration::ZERO,
        peak_bytes: None,
        build_placement: crate::placement::Placement::Disk("no workload started".into()),
        writes: Err("no workload started"),
        peak_scope: "none",
        busy: None,
        phases: Default::default(),
        log: PathBuf::new(),
        parts: Vec::new(),
    };
    let exit = merge_parts(&mut combined, records);
    combined.status = match exit {
        Some(0) => TargetStatus::Passed,
        Some(1) => TargetStatus::Failed,
        Some(2) if filter_missed => TargetStatus::NoTests,
        Some(_) => TargetStatus::NotRun,
        None => {
            combined.diagnostics.push(Diagnostic::error(
                &code::FILTER_MATCHES_NOTHING,
                format!("target `{target}`: no part matches the requested case"),
            ));
            TargetStatus::NoTests
        }
    };
    combined
}

fn merge_parts(combined: &mut TargetReport, records: Vec<Part>) -> Option<u8> {
    let mut exit = None::<u8>;
    for record in records {
        let part = match record {
            Part::Observed(mut leaf, reason) => {
                if !combined.filter_missed {
                    spare_filter_miss(&mut leaf);
                }
                if exit.is_none() {
                    combined.build_placement = leaf.build_placement.clone();
                } else if combined.build_placement.name() != leaf.build_placement.name() {
                    combined.build_placement = crate::placement::Placement::Mixed;
                }
                combined.writes = if exit.is_none() {
                    leaf.writes
                } else {
                    combined.writes.and_then(|before| {
                        before.combine(leaf.writes?).ok_or(
                            "the parts used different write counters or the total overflowed",
                        )
                    })
                };
                combined.busy = match exit {
                    None => leaf.busy,
                    Some(_) => crate::process::busy::both(combined.busy, leaf.busy),
                };
                combined.phases = combined.phases.and(leaf.phases);
                exit = Some(exit.unwrap_or(0).max(leaf.exit()));
                merge(combined, *leaf, reason)
            }
            Part::Halted { name, reason } => PartReport::NotRun { name, reason },
            Part::Filtered(name) => PartReport::Filtered { name },
        };
        combined.parts.push(part);
    }
    exit
}

fn merge(
    combined: &mut TargetReport,
    leaf: TargetReport,
    reason: Option<StopReason>,
) -> PartReport {
    combined.peak_bytes = combined.peak_bytes.max(leaf.peak_bytes);
    combined.peak_scope = super::peak_scope(combined.peak_bytes);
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
            reason,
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
