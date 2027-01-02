//! All that is known of one target of a run that ended, for the mouse over its row.

use super::NOT_KEPT;
use crate::cx::Cx;
use crate::fmt;
use crate::model::runs::outcome;
use crate::model::spent::{Own, before, busy, own, started};
use crate::pages::said::Tip;
use crate::theme::Phase;
use fastgate_base::wait_for::WaitFor;
use fastgate_status::{CaseCounts, ReusedPass, Switch, TargetCost};

/// All that is known of a target that failed or was given up before it began.
pub(crate) fn never_started(name: &str) -> Tip {
    let (sign, word, _) = outcome(fastgate_status::outcome::NOT_RUN);
    Tip::new(format!("{sign} {name} {word}")).fact("Took", "nothing: it never started")
}

/// All that is kept of one target.
pub(crate) fn target(cx: &Cx<'_>, target: &TargetCost) -> Tip {
    if !started(target) {
        return never_started(&target.target);
    }
    let (sign, word, _) = outcome(&target.status);
    let kept = |says: Option<String>| says.unwrap_or_else(|| NOT_KEPT.to_owned());
    let threads = busy(target).map(|n| format!("{} busy on average", fmt::threads(n)));
    let idle = target.cpu.read().and_then(|cpu| cpu.waiting_ms);
    let idle = idle.map(|ms| format!("{} in which none of its processes ran", fmt::took(ms)));
    let started = target.start_ms;
    let tip = Tip::new(format!("{sign} {} {word}", target.target))
        .fact("Took", fmt::took(target.wall_ms))
        .maybe(
            "Started",
            started.map(|ms| format!("{} into the run", fmt::took(ms))),
        );
    let held = &target.held;
    let queued = held.queued_for.as_deref().and_then(WaitFor::of);
    let tip = tip
        .maybe("Before it", wait(held.queued_ms, queued))
        .maybe("Held up", wait(held.room_ms, Some(WaitFor::Room)));
    times(tip, target)
        .maybe("Tests", target.cases.as_ref().map(cases))
        .fact("Threads", kept(threads))
        .maybe("Idle", idle)
        .fact("Memory", memory(target))
        .fact("Written", written(cx, target))
}

/// `40s for threads`. Less than a tenth of a second is no wait.
fn wait(ms: Option<u64>, why: Option<WaitFor>) -> Option<String> {
    let ms = ms.filter(|ms| *ms >= 100)?;
    Some(format!("{} {}", fmt::took(ms), why?.text()))
}

/// What it wrote, or why nobody counted it and what a person can do about that.
fn written(cx: &Cx<'_>, target: &TargetCost) -> String {
    if let Some(wrote) = target.writes.read() {
        return fmt::disk(wrote.bytes);
    }
    let Some(why) = target.writes.why() else {
        return NOT_KEPT.to_owned();
    };
    // How the counter names it: more than one launcher was at work.
    if !why.contains("overlapped") {
        return format!("{NOT_KEPT}: {why}");
    }
    let mut abilities = cx.doc.capabilities.iter();
    let off = abilities.any(|c| c.name == "io-accounting" && c.state != Switch::On);
    let turn_on = match off {
        true => " Turn it on: page Global, f.",
        false => "",
    };
    format!(
        "{NOT_KEPT}: other checks ran beside it, and it is counted only while one runs alone.{turn_on}"
    )
}

/// What its time went into, or why nobody can say.
fn times(tip: Tip, target: &TargetCost) -> Tip {
    let phases = target.phases.read();
    let took = |ms: Option<u64>| ms.filter(|ms| *ms > 0).map(fmt::took);
    let (before, waited) = before(target);
    let waited = took(Some(waited)).map(|ms| match before {
        Phase::Waited => format!("{ms} for a build it shares"),
        _ => format!("{ms} to get ready"),
    });
    let built = took(phases.and_then(|p| p.build_ms));
    let built = built.map(|ms| format!("{ms}{}", placed(target)));
    let lock = took(phases.and_then(|p| p.lock_wait_ms));
    let lock = lock.map(|ms| format!("{ms} of the build waited for another build"));
    let tip = tip
        .maybe("Waited", waited)
        .maybe("Built", built)
        .maybe("Held up", lock)
        .maybe("Tested", took(phases.and_then(|p| p.test_ms)));
    match own(target) {
        Own::Unknown => {
            let why = target.phases.why().unwrap_or_default();
            tip.fact("Its parts", format!("{}: {why}", fmt::UNKNOWN))
        }
        Own::Tested if target.kind != "test" => tip.fact("Counts as", "testing, as every check"),
        Own::Tested => tip.fact("Counts as", "testing, because it names no part of its time"),
        Own::Timed { .. } => tip,
    }
}

/// Where the build went and the recorded reason, as ` on disk: no RAM cache limit is set`.
fn placed(target: &TargetCost) -> String {
    let place = match target.placement.as_deref() {
        None => return String::new(),
        Some("ram") => "in RAM cache",
        Some("mixed") => "partly in RAM cache",
        Some(_) => "on disk",
    };
    match target.placement_reason.as_deref() {
        Some(why) => format!(" {place}: {why}"),
        None => format!(" {place}"),
    }
}

fn cases(cases: &CaseCounts) -> String {
    let kinds = [
        (cases.passed, "passed"),
        (cases.failed, "failed"),
        (cases.skipped, "skipped"),
        (cases.not_run, "not run"),
        (cases.overlap.unwrap_or(0), "overlap"),
    ];
    let said = kinds.iter().filter(|(n, _)| *n > 0);
    let said: Vec<String> = said
        .map(|(n, word)| format!("{} {word}", fmt::number((*n).into())))
        .collect();
    match said.is_empty() {
        true => "none".to_owned(),
        false => said.join(", "),
    }
}

fn memory(target: &TargetCost) -> String {
    let average = target
        .average_bytes
        .map(|n| format!("{} on average", fmt::gib(n)));
    let most = target
        .peak_bytes
        .map(|n| format!("{} at most", fmt::gib(n)));
    let said: Vec<String> = [average, most].into_iter().flatten().collect();
    match said.is_empty() {
        true => NOT_KEPT.to_owned(),
        false => said.join(", "),
    }
}

pub(crate) fn reused(pass: &ReusedPass) -> Tip {
    let saved = pass
        .saved_ms
        .map(|ms| format!("{}, what that run took", fmt::took(ms)));
    Tip::new(format!("✓ {} reused", pass.target))
        .fact("Why", "Nothing it reads has changed since it last passed.")
        .maybe("Saved", saved)
}
