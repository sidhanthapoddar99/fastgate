//! What set the end of a run: the target that ended last, and before it each target whose end, or
//! whose build, let the next one start.

use crate::numbers::{self, millis};
use fastgate_analytics::commands::{Command, TargetCost};
use serde::Serialize;
use std::time::Duration;

/// A target that starts this soon after another one's end or build was waiting for it.
const RIGHT_AFTER: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct End {
    /// From the target that started the way to the one that ended last.
    pub way: Vec<Step>,
    /// The target that ended last before the last one of the way, when more than one ran: how much
    /// earlier the run could have ended at most by making only the last one faster.
    pub before: Option<Before>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Step {
    pub target: String,
    /// Only its build was on the way, which the next target needed too.
    pub only_build: bool,
    /// Both from the command's start.
    pub start_ms: u64,
    pub end_ms: u64,
    pub built_ms: Option<u64>,
    pub tested_ms: Option<u64>,
    pub lock_wait_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Before {
    pub target: String,
    pub earlier_ms: u64,
}

type Spanned<'a> = (&'a TargetCost, (Duration, Duration));

pub(super) fn of(run: &Command) -> Option<End> {
    let spans = spans(run)?;
    let (last, others) = spans.split_last()?;
    let before = others.last().map(|(target, (_, end))| Before {
        target: target.target.clone(),
        earlier_ms: millis(last.1.1.saturating_sub(*end)),
    });
    Some(End {
        way: way(*last, others),
        before,
    })
}

/// When the targets ran, the one that ended last at the end. `None` when one of them does not say,
/// because it can be the one that ended last.
fn spans(run: &Command) -> Option<Vec<Spanned<'_>>> {
    let ran = |target: &&TargetCost| target.span.is_some() || !target.wall.is_zero();
    let spans = run.targets.iter().filter(ran);
    let spans = spans.map(|target| Some((target, target.span?)));
    let mut spans = spans.collect::<Option<Vec<Spanned<'_>>>>()?;
    spans.sort_by_key(|(_, (_, end))| *end);
    Some(spans)
}

/// When its first target started and its last one ended, from the command's start. `None` when none
/// ran, or one does not say it.
pub(crate) fn from_first_to_last(run: &Command) -> Option<(Duration, Duration)> {
    let spans = spans(run)?;
    let (_, (_, end)) = *spans.last()?;
    let start = spans.iter().map(|(_, (start, _))| *start).min()?;
    Some((start, end))
}

/// The target that ended last, and how long it still ran after every other one had ended. `None`
/// when not every target says when it ran.
pub(crate) fn alone_at_the_end(run: &Command) -> Option<(&TargetCost, Duration)> {
    let spans = spans(run)?;
    let ((target, (start, end)), others) = spans.split_last()?;
    let others = others.last().map_or(Duration::ZERO, |(_, (_, end))| *end);
    Some((*target, end.saturating_sub(others.max(*start))))
}

/// The way to `last` through `others`.
fn way(last: Spanned<'_>, others: &[Spanned<'_>]) -> Vec<Step> {
    let mut way = vec![step(last)];
    let mut at = last;
    while let Some((next, step)) = builder(at, others).or_else(|| ended_before(at, others)) {
        way.push(step);
        at = next;
    }
    way.reverse();
    way
}

/// The target whose build `at` waited for, because one build served both.
fn builder<'a>(at: Spanned<'_>, others: &[Spanned<'a>]) -> Option<(Spanned<'a>, Step)> {
    let start = at.1.0;
    if numbers::build_wait(at.0)?.is_zero() {
        return None;
    }
    let built = |other: &Spanned<'a>| {
        let (target, (began, _)) = *other;
        let build = target.phases.as_ref().ok()?.build?;
        let end = began.saturating_add(build);
        let near = began < start && end.abs_diff(start) <= RIGHT_AFTER;
        near.then_some((*other, end))
    };
    let (found, end) =
        (others.iter().filter_map(built)).min_by_key(|(_, end)| end.abs_diff(start))?;
    let step = Step {
        only_build: true,
        end_ms: millis(end),
        tested_ms: Some(0),
        ..step(found)
    };
    Some((found, step))
}

/// The target whose end came right before the start of `at`.
fn ended_before<'a>(at: Spanned<'_>, others: &[Spanned<'a>]) -> Option<(Spanned<'a>, Step)> {
    let start = at.1.0;
    let right_before = |(_, (began, end)): &&Spanned<'a>| {
        // Each step goes to an earlier start, so the way ends.
        *began < start && *end <= start && start - *end <= RIGHT_AFTER
    };
    let found = others.iter().filter(right_before);
    let found = found.max_by_key(|(_, (_, end))| *end)?;
    Some((*found, step(*found)))
}

fn step((target, (start, end)): Spanned<'_>) -> Step {
    let phase = |time: Option<Duration>| time.map(millis);
    Step {
        target: target.target.clone(),
        only_build: false,
        start_ms: millis(start),
        end_ms: millis(end),
        built_ms: phase(numbers::phase(target, |p| p.build)),
        tested_ms: phase(numbers::phase(target, |p| p.test)),
        lock_wait_ms: phase(numbers::phase(target, |p| p.lock_wait)),
    }
}
