//! The targets a run's report lists: what each one that ran cost, and which passes it reused.

use super::{Stages, rows, why_ran};
use fastgate_analytics::commands::{
    Busy, Cases, Measured, Parts, Phases, Reused, TargetCost, Waits,
};
use fastgate_analytics::outcome;
use serde_json::Value;
use std::time::Duration;

/// Every target that did not reuse a pass, in the report's order.
pub(super) fn run(doc: &Value, stages: &Stages, chose_cases: bool) -> Vec<TargetCost> {
    rows(doc, "targets")
        .filter(|target| origin(target).is_none())
        .filter_map(|target| cost(target, stages, chose_cases))
        .collect()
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
        why_ran: None,
        placement: None,
        peak_bytes: None,
        average_bytes: None,
        log: None,
    })
}

pub(super) fn reused(doc: &Value) -> Vec<Reused> {
    rows(doc, "targets")
        .filter_map(|target| {
            Some(Reused {
                target: target["name"].as_str()?.to_owned(),
                origin: origin(target)?.to_owned(),
                saved: None,
            })
        })
        .collect()
}

pub(super) fn origin(target: &Value) -> Option<&str> {
    target["reused"]["origin"].as_str()
}

fn cost(target: &Value, stages: &Stages, chose_cases: bool) -> Option<TargetCost> {
    let name = target["name"].as_str()?;
    let wall = target["wall_ms"]
        .as_f64()
        .filter(|ms| *ms > 0.0)
        .map_or(Duration::ZERO, |ms| Duration::from_secs_f64(ms / 1000.0));
    let started = !wall.is_zero();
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
        cpu: ran(started, cut, || busy(target)),
        phases: ran(started, cut, || phases(&target["phases"])),
        waits: match cut {
            true => Waits::default(),
            false => waits(target),
        },
        // A run of chosen cases looks for no pass, and its own row says that it chose them.
        why_ran: (started && !chose_cases)
            .then(|| why_ran::of(target))
            .flatten(),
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

fn busy(target: &Value) -> Measured<Busy> {
    target["cpu_ms"]
        .as_u64()
        .map(|cpu| Busy {
            cpu: Duration::from_millis(cpu),
            waiting: millis(&target["waiting_ms"]),
        })
        .ok_or_else(|| "this system did not count its processor time".into())
}

fn phases(phases: &Value) -> Measured<Phases> {
    if !phases.is_object() {
        return Err("a part of it did not report its building and testing".into());
    }
    Ok(Phases {
        build: millis(&phases["build_ms"]),
        test: millis(&phases["test_ms"]),
        lock_wait: millis(&phases["lock_wait_ms"]),
    })
}

fn waits(target: &Value) -> Waits {
    let others = millis(&target["others_wait_ms"]);
    // The report leaves the broker out for a target without a database, which waits for none.
    let none = others.map(|_| Duration::ZERO);
    Waits {
        others,
        broker: millis(&target["broker_wait_ms"]).or(none),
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

fn millis(value: &Value) -> Option<Duration> {
    value.as_u64().map(Duration::from_millis)
}

fn text(value: &Value) -> Option<String> {
    value
        .as_str()
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}
