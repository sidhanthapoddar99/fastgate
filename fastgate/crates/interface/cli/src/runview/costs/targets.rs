//! The targets a run's report lists: what each one that ran cost, and which passes it reused.

use super::{Stages, builds, kinds, why_ran};
use crate::runview::facts::{Facts, RAM_WRITE_BYTES};
use crate::runview::rows;
use fastgate_analytics::commands::{
    Busy, Cases, Held, Measured, Parts, Phases, Reused, TargetCost, Waits,
};
use fastgate_analytics::outcome;
use fastgate_base::rerun_cause::RerunCause;
use serde_json::Value;
use std::time::Duration;

/// Every target that did not reuse a pass, in the report's order.
pub(super) fn run(doc: &Value, stages: &Stages) -> Vec<TargetCost> {
    let ran = kinds::tests(doc).filter(|target| origin(target).is_none());
    ran.filter_map(|target| cost(target, stages)).collect()
}

/// Why the numbers of a stopped run are not known.
pub(super) const STOPPED: &str = "it was stopped before it reported what it did";

/// The target of a run that was stopped while it worked. With more than one, which of them had
/// started is not known, so none is named.
pub(super) fn stopped(picked: &[String], parts: Option<&Parts>) -> Option<TargetCost> {
    let ([name], Some(parts)) = (picked, parts) else {
        return None;
    };
    Some(TargetCost {
        kind: "test".into(),
        target: name.clone(),
        status: outcome::INTERRUPTED.into(),
        span: None,
        wall: parts.finished,
        cases: None,
        writes: Err(STOPPED.into()),
        cpu: Err(STOPPED.into()),
        phases: Err(STOPPED.into()),
        waits: Waits::default(),
        held: Held::default(),
        why_ran: None,
        ram_bytes: None,
        ram_skipped: None,
        rebuilt: Vec::new(),
        rerun_cause: None,
        placement: None,
        peak_bytes: None,
        average_bytes: None,
        log: None,
    })
}

pub(super) fn reused(doc: &Value) -> Vec<Reused> {
    kinds::tests(doc)
        .filter_map(|target| {
            Some(Reused {
                target: target["name"].as_str()?.to_owned(),
                origin: origin(target)?.to_owned(),
                saved: None,
                saved_bytes: None,
            })
        })
        .collect()
}

pub(super) fn origin(target: &Value) -> Option<&str> {
    target["reused"]["origin"].as_str()
}

/// Whether the target ran and reported what it did.
pub(super) fn told(target: &Value) -> bool {
    origin(target).is_none() && !wall(target).is_zero() && !cut_short(target)
}

fn wall(target: &Value) -> Duration {
    target["wall_ms"]
        .as_f64()
        .filter(|ms| *ms > 0.0)
        .map_or(Duration::ZERO, |ms| Duration::from_secs_f64(ms / 1000.0))
}

fn cost(target: &Value, stages: &Stages) -> Option<TargetCost> {
    let name = target["name"].as_str()?;
    let wall = wall(target);
    let started = !wall.is_zero();
    let facts = Facts::read(target);
    // What it had done by then went with its worker.
    let cut = started && cut_short(target);
    let status = match cut {
        true => outcome::INTERRUPTED,
        false => target["status"].as_str()?,
    };
    Some(TargetCost {
        kind: "test".into(),
        target: name.to_owned(),
        status: status.to_owned(),
        span: stages.extent(name),
        wall,
        cases: cases(&target["cases"]),
        writes: ran(started, cut, || writes(target)),
        cpu: ran(started, cut, || busy(&facts)),
        phases: ran(started, cut, || phases(&facts)),
        waits: match cut {
            true => Waits::default(),
            false => waits(&facts),
        },
        held: match cut {
            true => Held::default(),
            false => builds::held(target),
        },
        why_ran: started.then(|| why_ran::of(target)).flatten(),
        ram_bytes: (started && !cut).then(|| to_ram(target)).flatten(),
        ram_skipped: facts.ram_skipped.filter(|_| started),
        rebuilt: facts.rebuilt,
        rerun_cause: started.then(|| rerun_cause_of(target)).flatten(),
        placement: target["build_placement"].as_str().map(|name| {
            let reason = target["build_placement_reason"].as_str();
            (name.to_owned(), reason.map(str::to_owned))
        }),
        peak_bytes: target["peak_bytes"].as_u64(),
        average_bytes: target["average_bytes"].as_u64(),
        log: text(&target["log"]),
    })
}

/// Whether the target was stopped at work: by a person, or because another one failed.
pub(super) fn cut_short(target: &Value) -> bool {
    matches!(
        target["state"].as_str(),
        Some("stopped" | "fail_fast_after_exec")
    )
}

fn ran<T>(started: bool, cut: bool, read: impl FnOnce() -> Measured<T>) -> Measured<T> {
    match (started, cut) {
        (true, true) => Err(STOPPED.into()),
        (true, false) => read(),
        (false, _) => Err("it never started".into()),
    }
}

fn writes(target: &Value) -> Measured<(u64, String)> {
    match (
        target["write_bytes"].as_u64(),
        text(&target["write_source"]),
    ) {
        (Some(bytes), Some(source)) => Ok((bytes, source)),
        _ => Err(text(&target["write_reason"])
            .unwrap_or_else(|| "the report gives no reason".to_owned())),
    }
}

/// What its compilers wrote to memory. Only a build with a folder there has a count, which is null
/// when it could not be measured.
pub(super) fn to_ram(target: &Value) -> Option<u64> {
    let had_folder = matches!(target["build_placement"].as_str(), Some("ram" | "mixed"));
    match target.get(RAM_WRITE_BYTES) {
        Some(wrote) => wrote.as_u64(),
        None => (!had_folder).then_some(0),
    }
}

fn busy(facts: &Facts) -> Measured<Busy> {
    let cpu = facts
        .cpu_ms
        .ok_or("this system did not count its processor time")?;
    Ok(Busy {
        cpu: Duration::from_millis(cpu),
        waiting: facts.waiting_ms.map(Duration::from_millis),
    })
}

fn phases(facts: &Facts) -> Measured<Phases> {
    let phases = facts
        .phases
        .ok_or("a part of it did not report its building and testing")?;
    Ok(Phases {
        build: phases.build_ms.map(Duration::from_millis),
        test: phases.test_ms.map(Duration::from_millis),
        lock_wait: phases.lock_wait_ms.map(Duration::from_millis),
    })
}

fn waits(facts: &Facts) -> Waits {
    Waits {
        others: facts.others_wait_ms.map(Duration::from_millis),
    }
}

fn cases(counts: &Value) -> Option<Cases> {
    let count = |key: &str| {
        let count = counts[key].as_u64()?;
        Some(u32::try_from(count).unwrap_or(u32::MAX))
    };
    Some(Cases {
        passed: count("passed")?,
        failed: count("failed")?,
        skipped: count("skipped")?,
        not_run: count("not_run")?.saturating_add(count("unjudged")?),
        overlap: match counts.get("overlap") {
            Some(_) => count("overlap"),
            None => Some(0),
        },
    })
}

fn text(value: &Value) -> Option<String> {
    value
        .as_str()
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

fn rerun_cause_of(target: &Value) -> Option<RerunCause> {
    if let Some(raw) = target["cache"].get("rerun_cause") {
        let parsed: RerunCause = serde_json::from_value(raw.clone()).ok()?;
        return (!parsed.is_empty()).then_some(parsed);
    }
    let mut recipes = Vec::new();
    for part in rows(target, "parts") {
        if let Some(raw) = part["cache"].get("rerun_cause")
            && let Ok(parsed) = serde_json::from_value::<RerunCause>(raw.clone())
        {
            recipes.extend(parsed.recipes);
        }
    }
    (!recipes.is_empty()).then_some(RerunCause { recipes })
}
