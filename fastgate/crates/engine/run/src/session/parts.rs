//! Run ordered leaf targets under their parent's admission, with a log per leaf.

use super::{
    Move, Phase, Request, ReusedPass, Stage, TargetReport, faulted, launch, reuse,
    reused_after_steps, reused_by, spare_filter_miss, steps, target,
};
use crate::CaseId;
use crate::contract::Filter;
use crate::process::Launcher;
use crate::verdict::TargetStatus;
use crate::verdict_cache;
use fastgate_diag::room::Room;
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
        /// The verified pass it reused, so none of it ran.
        reused: Option<Box<ReusedPass>>,
        /// As [`TargetReport::build_mode`] of the part.
        build_mode: Option<&'static str>,
        /// As [`TargetReport::first_red_ms`] of the part.
        first_red_ms: Option<u64>,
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

    pub fn reused(&self) -> Option<&ReusedPass> {
        match self {
            Self::Result { reused, .. } => reused.as_deref(),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests;

pub(crate) fn case_name(part: &str, id: &str) -> String {
    format!("{part}::{id}")
}

pub(super) fn run(
    req: &Request<'_>,
    parent: &target::In<'_>,
    names: &[String],
    stage: &mut Stage<'_>,
    mut cache: Option<&mut verdict_cache::Run<'_>>,
) -> TargetReport {
    let started = Instant::now();
    let parts = names.iter().filter_map(|name| {
        let run = req.config.runs.get(name)?;
        Some(target::In {
            name,
            run,
            ..*parent
        })
    });
    let passes = reuse::look_up(
        req,
        parts,
        &parent.run.needs,
        cache.as_deref_mut(),
        stage.done,
    );
    // The parent's steps run before any part, and not at all when every part that runs reuses its
    // pass. A worker with one assigned part checks the parent inside one(), so a
    // blocked step still reports the exact leaf its coordinator expects.
    if req.part.is_none()
        && !names.iter().all(|name| {
            let excluded = matches!(Selection::for_part(name, req.filter), Selection::Excluded);
            excluded || passes.contains_key(name)
        })
    {
        if let Some(by) =
            (req.recipes).and_then(|(blocks, moment)| blocks.blocked(parent.name, moment))
        {
            return steps::behind_recipe(parent.name, by);
        }
        if let Some((step, why)) = steps::run_needed(
            req,
            parent.run,
            cache.as_deref_mut(),
            (stage.done, stage.progress),
            parent.slice,
            parent.share,
        ) {
            return steps::blocked(req, parent.name, &step, why.as_deref());
        }
    }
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
        (req.dir, &log_name),
        None,
        parent.share,
        &req.redactor,
    ) {
        Ok(logger) => logger,
        Err(d) => return faulted(parent.name, log, *d),
    };
    let input = target::In {
        dir: &folder,
        ..*parent
    };
    let collected = collect(req, &input, names, stage, (passes, cache));
    let mut report = report(parent.name, collected);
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
    stage: &mut Stage<'_>,
    (mut passes, mut cache): (reuse::Passes, Option<&mut verdict_cache::Run<'_>>),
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
                let pass = passes.remove(name);
                let leaf = one(req, &part, parent.run, stage, (pass, cache.as_deref_mut()));
                stage.serial.finished(req, &part, leaf.retired);
                leaf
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
    if let (Admission::Halted { part, .. }, Phase::Around(_)) = (admission, &*stage.phase) {
        stage.phase.advance(Move::Part {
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
    stage: &mut Stage<'_>,
    (pass, mut cache): (
        Option<verdict_cache::Reused>,
        Option<&mut verdict_cache::Run<'_>>,
    ),
) -> target::Leaf {
    if let Some(report) = reused_by(part, pass, cache.as_deref_mut()) {
        return target::Leaf::reused(report);
    }
    // Check the parent here for a single assigned leaf or a pass we could not keep.
    if let Some((blocks, moment)) = req.recipes {
        let parent_name = part.part.map(|info| info.parent);
        for owner in parent_name.into_iter().chain([part.name]) {
            if let Some(by) = blocks.blocked(owner, moment) {
                return target::Leaf::blocked(steps::behind_recipe(part.name, by));
            }
        }
    }
    for run in [parent, part.run] {
        if let Some((step, why)) = steps::run_needed(
            req,
            run,
            cache.as_deref_mut(),
            (stage.done, stage.progress),
            part.slice,
            part.share,
        ) {
            let report = steps::blocked(req, part.name, &step, why.as_deref());
            return target::Leaf::blocked(report);
        }
    }
    if let Some(report) = reused_after_steps(part, cache.as_deref_mut()) {
        return target::Leaf::reused(report);
    }
    // Another part may have written files since the parts were looked up together.
    let leaf = launch(req, part, stage, cache.as_deref_mut());
    if let Some(cache) = cache {
        cache.part_ended(&leaf.report);
    }
    leaf
}

/// Render a coordinator hit through the same single-part report as a worker.
pub fn reused_part(parent: &str, leaf: TargetReport) -> TargetReport {
    let log = leaf.log.clone();
    let mut result = report(parent, vec![Part::Observed(Box::new(leaf), None)]);
    result.log = log;
    result
}

fn report(target: &str, records: Vec<Part>) -> TargetReport {
    let filter_missed = !records
        .iter()
        .any(|record| matches!(record, Part::Observed(leaf, _) if !leaf.filter_missed));
    let mut combined = TargetReport {
        filter_missed,
        ..TargetReport::unmeasured(
            target,
            TargetStatus::NoTests,
            PathBuf::new(),
            super::NOTHING_STARTED,
        )
    };
    let answered = records.iter().all(|record| match record {
        Part::Observed(leaf, _) => leaf.reused.is_some(),
        Part::Filtered(_) => true,
        Part::Halted { .. } => false,
    });
    let exit = merge_parts(&mut combined, records);
    combined.reused = answered.then(|| reused_whole(&combined.parts)).flatten();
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

/// The pass of a target that ran no part: the first pass's origin, and all the cases that the parts
/// passed.
fn reused_whole(parts: &[PartReport]) -> Option<ReusedPass> {
    let passes: Vec<_> = parts.iter().filter_map(PartReport::reused).collect();
    Some(ReusedPass {
        origin: passes.first()?.origin.clone(),
        passed: passes.iter().map(|pass| pass.passed).sum(),
        after_steps: None,
        chosen: None,
    })
}

fn merge_parts(combined: &mut TargetReport, records: Vec<Part>) -> Option<u8> {
    let mut exit = None::<u8>;
    let mut waits = None::<super::Waits>;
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
                combined.average = match exit {
                    None => leaf.average,
                    Some(_) => crate::process::busy::memory::both(combined.average, leaf.average),
                };
                combined.phases = combined.phases.and(leaf.phases);
                // The parts ran one after another, and one that reused its pass waited for nobody.
                if !leaf.wall.is_zero() {
                    waits = Some(waits.map_or(leaf.waits, |before| before.and(leaf.waits)));
                }
                let starts = combined.start_wait.take().into_iter();
                combined.start_wait = starts.chain(leaf.start_wait.take()).reduce(Room::and);
                exit = Some(exit.unwrap_or(0).max(leaf.exit()));
                merge(combined, *leaf, reason)
            }
            Part::Halted { name, reason } => PartReport::NotRun { name, reason },
            Part::Filtered(name) => PartReport::Filtered { name },
        };
        combined.parts.push(part);
    }
    combined.waits = waits.unwrap_or_default();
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
    combined.skip_list.add(&leaf.name, leaf.skip_list);
    combined.untested.extend(leaf.untested);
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
            reused: leaf.reused.map(Box::new),
            build_mode: leaf.build_mode,
            first_red_ms: leaf.first_red_ms,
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
