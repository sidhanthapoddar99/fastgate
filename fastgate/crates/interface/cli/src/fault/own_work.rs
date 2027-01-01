//! A run of which fastgate's own work took a large part.

use super::{Found, Kind, Measured, beside_nobody};
use fastgate_base::format::duration;
use fastgate_base::trace::StageSpan;
use std::collections::BTreeMap;

/// Reading a large project for the first time takes some seconds. This is far beyond that.
const LONG_MS: f64 = 30_000.0;

/// Its part of the whole run above which a user feels it: a quarter.
const PART: f64 = 0.25;

/// How many of its longest stages the report names.
const NAMED: usize = 2;

enum Work {
    /// Only fastgate's own code works in it: it reads files, decides and writes its records.
    Own,
    /// Other stages lie in it, or waits that it does not tell apart, so it says nothing by itself.
    Around,
    /// A program, a wait, a build, a test, or a stage that nobody has sorted yet.
    Other,
}

fn work(stage: &str) -> Work {
    match stage {
        "config_load"
        | "gate_files"
        | "report"
        | "cache_before_snapshot"
        | "cache_checkout_list"
        | "cache_checkout_stamps"
        | "cache_collect_watch_listing"
        | "cache_confirm_snapshot"
        | "cache_decide_all"
        | "cache_every_ignored"
        | "cache_export_before"
        | "cache_export_metadata"
        | "cache_export_watch_listing"
        | "cache_git_state"
        | "cache_ignored_list"
        | "cache_ignored_stamps"
        | "cache_ignored_walk"
        | "cache_input_stamps"
        | "cache_input_watch"
        | "cache_look_after_build_folders"
        | "cache_owners"
        | "cache_project_inputs"
        | "cache_store_snapshot"
        | "cache_store_write" => Work::Own,
        "change_detection"
        | "cli_parse"
        | "coordinator_reuse"
        | "coordinator_scope_start"
        | "gate_reuse"
        | "queue_sizing"
        | "run_setup"
        | "scope_retire"
        | "scope_start"
        | "selection"
        | "session_re_exec"
        | "worker_start"
        | "worker_verify" => Work::Around,
        _ => Work::Other,
    }
}

type Span = (f64, f64);

pub(super) fn slow(of: &Measured<'_>) -> Option<Found> {
    let (stages, lead_ms) = of.stages?;
    let whole_ms = of.whole.as_secs_f64() * 1000.0;
    let at = |ms: f64| (ms - lead_ms).clamp(0.0, whole_ms);
    let span = |stage: &StageSpan| (at(stage.start_ms), at(stage.end_ms));
    let mut own: BTreeMap<&str, Vec<Span>> = BTreeMap::new();
    // One that adds up many calls says when the first began and the last ended, not when it worked.
    let single = |stage: &&StageSpan| stage.total_ms.is_none();
    for stage in stages.iter().filter(single) {
        if matches!(work(&stage.name), Work::Own) {
            own.entry(&stage.name).or_default().push(span(stage));
        }
    }
    let mine = joined(own.values().flatten().copied().collect());
    if !large(length(&mine), whole_ms) {
        return None;
    }
    let other = stages.iter();
    let other = other.filter(|stage| matches!(work(&stage.name), Work::Other));
    let other = joined(other.map(span).collect());
    let alone = length(&mine) - shared(&mine, &other);
    if !large(alone, whole_ms) || !beside_nobody(of.widths?, of.most_threads?) {
        return None;
    }
    Some(found(of.command, (alone, whole_ms), own))
}

fn large(ms: f64, whole_ms: f64) -> bool {
    ms > LONG_MS && ms > whole_ms * PART
}

fn found(command: &str, (ms, whole_ms): (f64, f64), own: BTreeMap<&str, Vec<Span>>) -> Found {
    let time = |ms: f64| duration(ms as u64);
    let stages = own.into_iter();
    let mut stages: Vec<_> = stages
        .map(|(name, spans)| (length(&joined(spans)), name))
        .collect();
    stages.sort_by(|a, b| b.0.total_cmp(&a.0));
    let named = stages.iter().take(NAMED);
    let named: Vec<_> = named
        .map(|(ms, name)| format!("`{name}` with {}", time(*ms)))
        .collect();
    let title = format!(
        "fastgate's own work took {} of a {command} of {}",
        time(ms),
        time(whole_ms)
    );
    let happened = format!(
        "{title}. In that time no build, test, recipe, service, tool or wait went on. The queue saw \
         no other run and a computer that was all but idle. Its longest stages: {}.",
        named.join(" and ")
    );
    Found {
        kind: Kind::SlowItself,
        title,
        happened,
    }
}

/// The same moments as spans in their order, none of which touches the next.
fn joined(mut spans: Vec<Span>) -> Vec<Span> {
    spans.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut all: Vec<Span> = Vec::new();
    for (from, to) in spans {
        match all.last_mut() {
            Some(last) if from <= last.1 => last.1 = last.1.max(to),
            _ => all.push((from, to)),
        }
    }
    all
}

fn length(spans: &[Span]) -> f64 {
    spans.iter().map(|(from, to)| to - from).sum()
}

/// How long both went on at once. Each is [`joined`].
fn shared(one: &[Span], two: &[Span]) -> f64 {
    let (mut a, mut b, mut ms) = (0, 0, 0.0);
    while let (Some(x), Some(y)) = (one.get(a), two.get(b)) {
        ms += (x.1.min(y.1) - x.0.max(y.0)).max(0.0);
        if x.1 < y.1 {
            a += 1;
        } else {
            b += 1;
        }
    }
    ms
}
