//! A finished run as the fields of `run --json`. The shape is
//! `schemas/commands/run.json`. The summary always counts what was selected, run and not run, and
//! names what selection left out and why.

use super::Picked;
use super::failures::{self, Failure};
use super::overlap::{self, Ran};
use crate::frame::spec::Outcome;
use fastgate_base::starter::Starter;
use fastgate_base::time::millis;
use fastgate_run::CaseStatus;
use fastgate_run::judge::said::Folders;
use fastgate_run::session::{PartReport, Report, ReusedPass, TargetReport};
use serde::Serialize;
use serde_json::{Value, json};
use std::path::Path;

/// What the output shows beside the report.
pub(crate) struct Shown<'a> {
    pub verdict_notes:
        &'a std::collections::BTreeMap<String, fastgate_cache::ordinary::VerdictNote>,
    /// Each target's shadow record, in a run that reuses nothing and records what it would have.
    pub shadow: &'a std::collections::BTreeMap<String, fastgate_run::verdict_cache::Shadow>,
    pub explain_cache: bool,
    pub runs: &'a std::collections::BTreeMap<String, fastgate_workspace::config::Run>,
    pub setting_sources: &'a std::collections::BTreeMap<
        String,
        std::collections::BTreeMap<String, fastgate_workspace::config::Place>,
    >,
    pub lease: Option<&'a fastgate_queue::Lease>,
    pub reserve: &'a fastgate_workspace::config::global::Reserve,
    /// Raw `--set <key>=<value>` overrides passed to this run, in order.
    pub set_overrides: &'a [&'a str],
    pub picked: &'a Picked,
    pub root: &'a Path,
    pub report: &'a Report,
    pub run_id: &'a str,
    pub run_dir: &'a Path,
    /// The most lines of failures shown.
    pub max_output: usize,
    /// How the run was started, without its targets and filter, for each failure's rerun.
    pub rerun: &'a str,
}

impl<'a> Shown<'a> {
    fn folders(&self, target: &str) -> Folders<'a> {
        let root = self.root;
        let run = self.runs.get(target);
        run.map_or(Folders { root, cwd: root }, |run| Folders::of(root, run))
    }
}

/// A worker can be running under a parent grant. Name the owner and keep the
/// admission snapshot distinct from today's live protection and the leaf width.
pub(crate) fn admission(lease: &fastgate_queue::Lease) -> Value {
    let grant = lease.record().grant;
    json!({
        "run_id": lease.run(),
        "threads": grant.threads,
        "memory_bytes": grant.memory,
        "reserve_threads": grant.reserve.map(|r| r.threads),
        "reserve_memory_bytes": grant.reserve.map(|r| r.memory),
        "memory_floor_bytes": grant.reserve.map(|r| r.floor),
    })
}

/// Configured admission settings. An absent memory amount uses the machine-dependent default.
pub(crate) fn reserve(settings: &fastgate_workspace::config::global::Reserve) -> Value {
    json!({"cpu":settings.cpu.value,"memory":settings.memory.as_ref().map(|m| &m.value),"memory_floor":settings.memory_floor.value})
}

/// Case counts of one target or of the run.
#[derive(Debug, Clone, Copy, Default, Serialize)]
pub(crate) struct Counts {
    pub selected: usize,
    pub passed: usize,
    pub failed: usize,
    pub not_run: usize,
    pub unjudged: usize,
    /// Reported as skipped by the runner; not selected.
    pub skipped: usize,
}

impl Counts {
    fn of(t: &TargetReport) -> Self {
        if let Some(reused) = &t.reused {
            return Self {
                selected: reused.passed,
                passed: reused.passed,
                skipped: t.skipped,
                ..Self::default()
            };
        }
        let mut counts = Self::of_rows(&t.cases, t.skipped);
        counts.reused(t.parts.iter().filter_map(PartReport::reused));
        counts
    }

    /// Adds the cases of the passes that parts reused, which no row lists.
    fn reused<'a>(&mut self, passes: impl IntoIterator<Item = &'a ReusedPass>) {
        for pass in passes {
            self.selected += pass.passed;
            self.passed += pass.passed;
        }
    }

    fn of_rows<'a>(
        rows: impl IntoIterator<Item = &'a fastgate_run::verdict::Judged>,
        skipped: usize,
    ) -> Self {
        let mut counts = Self {
            skipped,
            ..Self::default()
        };
        for row in rows {
            counts.selected += 1;
            match row.status {
                CaseStatus::Passed => counts.passed += 1,
                CaseStatus::Failed => counts.failed += 1,
                CaseStatus::NotRun => counts.not_run += 1,
                CaseStatus::Unjudged => counts.unjudged += 1,
            }
        }
        counts
    }

    fn add(&mut self, o: Self) {
        self.selected += o.selected;
        self.passed += o.passed;
        self.failed += o.failed;
        self.not_run += o.not_run;
        self.unjudged += o.unjudged;
        self.skipped += o.skipped;
    }
}

pub(crate) fn outcome(s: &Shown<'_>) -> Outcome {
    let mut fails = failures::collect(&s.report.targets, &|name| s.folders(name), s.rerun);
    if let Some(stop) = &s.report.stopped
        && let Some(case) = &stop.first_case
        && let Some(i) = fails
            .iter()
            .position(|f| f.target == stop.target && f.case == case.0)
    {
        fails[..=i].rotate_right(1);
    }
    let (_, truncated) = failures::text(&fails, s.max_output);
    let mut total = Counts::default();
    for t in &s.report.targets {
        total.add(counts(s.report, t));
    }
    let mut o = Outcome::new();
    for (k, v) in fields(s, total, &fails, truncated) {
        o = o.field(k, v);
    }
    if let Some(details) = super::failure_output::Details::of(&s.report.targets).field() {
        o = o.field("failure_output", details);
    }
    if let Some(first) = fails.first() {
        o = o.next(first.rerun.clone());
    } else {
        o = o.next("fastgate times --slowest 10");
    }
    o
}

fn fields(
    s: &Shown<'_>,
    total: Counts,
    fails: &[Failure],
    truncated: bool,
) -> Vec<(&'static str, Value)> {
    let mut ran = false;
    let mut targets: Value = s
        .report
        .targets
        .iter()
        .map(|target| {
            let row = target_json(s, target, ran);
            ran |= target.reused.is_none() && !target.wall.is_zero();
            row
        })
        .collect();
    let mut cases = json!(total);
    overlap::note(&mut targets, &mut cases, &overlapping(s));
    let (steps, left_out) = steps_and_left_out(s);
    let mut fields = vec![
        ("run_id", json!(s.run_id)),
        ("run_dir", json!(s.run_dir)),
        ("started_by", json!(Starter::of_this_process())),
        ("base", json!(s.picked.base)),
        ("no_work", json!(s.report.no_work)),
        ("stopped", super::stopped::document(s)),
        ("queue", json!(s.report.queue)),
        ("reserve", reserve(s.reserve)),
        ("admission", s.lease.map_or(Value::Null, admission)),
        ("width", json!(s.report.width)),
        (
            "machine",
            json!({"load_max": s.report.seen.load_max, "over_full": s.report.seen.over_full}),
        ),
        ("targets", targets),
        ("steps", json!(steps)),
        ("left_out", json!(left_out)),
        ("cases", cases),
        (
            "failures",
            json!(&fails[..fails.len().min(failures::MAX_FAILURES)]),
        ),
        (
            "truncated",
            json!(truncated || fails.len() > failures::MAX_FAILURES),
        ),
    ];
    if !s.set_overrides.is_empty() {
        fields.push(("set", json!(s.set_overrides)));
    }
    fields
}

/// The cases that more than one target of the report judged, without those a tool answered from a
/// result it had saved.
fn overlapping(s: &Shown<'_>) -> overlap::Found {
    let judged = |row: &&fastgate_run::verdict::Judged| {
        matches!(row.status, CaseStatus::Passed | CaseStatus::Failed)
            && row.result.replayed == fastgate_run::Replay::No
    };
    let ran = s.report.targets.iter().map(|target| Ran {
        target: &target.name,
        cases: Some(
            (target.cases.iter().filter(judged))
                .map(|row| row.result.id.0.as_str())
                .collect(),
        ),
    });
    overlap::count(s.runs, s.root, &ran.collect::<Vec<_>>())
}

/// One step in either a coordinator or a worker report.
pub(crate) fn step(st: &fastgate_run::session::StepReport) -> Value {
    let mut doc =
        json!({"name": st.name, "passed": st.passed, "wall_ms": ms(st.wall), "log": st.log});
    if let Some(room) = &st.start_wait {
        doc["start_wait"] = json!(room);
    }
    doc
}

fn steps_and_left_out(s: &Shown<'_>) -> (Vec<Value>, Vec<Value>) {
    let steps = s.report.steps.iter().map(step).collect();
    let left_out = s
        .picked
        .left_out
        .iter()
        .map(|(t, w)| json!({"target": t, "why": w}))
        .collect();
    (steps, left_out)
}

fn counts(report: &Report, target: &TargetReport) -> Counts {
    let mut counts = Counts::of(target);
    let unrun = omitted(report, target).count();
    counts.selected += unrun;
    counts.not_run += unrun;
    counts
}

fn omitted<'a>(
    report: &'a Report,
    target: &'a TargetReport,
) -> impl Iterator<Item = &'a fastgate_run::CaseId> {
    report
        .stopped
        .as_ref()
        .filter(|stop| stop.target == target.name)
        .and_then(|stop| stop.not_run.as_ref())
        .into_iter()
        .flatten()
        .filter(|id| !target.cases.iter().any(|row| row.result.id == **id))
}

/// What the target waited for, before and while it ran.
fn waits(doc: &mut Value, t: &TargetReport, ran: bool) {
    if let Some(ms) = t.in_run_queue_ms {
        doc["in_run_queue_ms"] = json!(ms);
        doc["in_run_queue_reason"] = json!(if ran { "serial" } else { "setup" });
    }
    for (key, wait) in [
        ("others_wait_ms", t.waits.others),
        ("broker_wait_ms", t.waits.broker),
    ] {
        if let Some(wait) = wait {
            doc[key] = json!(wait.as_millis() as u64);
        }
    }
    if let Some(left) = &t.left_running {
        doc["left_running"] = json!(left);
    }
    if let Some(room) = &t.start_wait {
        doc["start_wait"] = json!(room);
    }
}

fn target_json(shown: &Shown<'_>, t: &TargetReport, ran: bool) -> Value {
    let report = shown.report;
    let mut doc = json!({
        "name": t.name,
        "status": t.status.name(),
        "tool": t.tool,
        "wall_ms": ms(t.wall),
        "peak_bytes": t.peak_bytes,
        "average_bytes": t.average.map(|held| held.bytes()),
        "peak_scope": t.peak_scope,
        "write_bytes": t.writes.ok().map(|used| used.bytes),
        "write_source": t.writes.map_or("unknown", |used| used.source),
        "write_reason": t.writes.err(),
        "build_placement": t.build_placement.name(),
        "build_placement_reason": t.build_placement.reason(),
        "log": t.log,
        "cases": counts(report, t),
    });
    waits(&mut doc, t, ran);
    if let Some(build) = t.build_mode {
        doc["rust_build"] = json!(build);
    }
    if let Some(jobs) = t.phases.jobs {
        doc["compiler_jobs"] = json!({"start": jobs.start, "most": jobs.most});
    }
    if let Some(guard) = &t.stale_guard {
        doc["stale_build_guard"] = json!(guard);
    }
    if let Some(reused) = &t.reused {
        doc["reused"] = super::reused::document(&reused.origin, reused.passed as u64);
    }
    if let Some(skipped) = super::skip_list::document(t, shown.runs) {
        doc["skip_list"] = skipped;
    }
    if let Some(cached) = super::cached::document(&t.cases) {
        doc["cached_by_go"] = cached;
    }
    if let Some(note) = shown.verdict_notes.get(&t.name) {
        doc["cache"] = json!(note);
    }
    if let Some(shadow) = shown.shadow.get(&t.name) {
        doc["shadow"] = json!(shadow);
    }
    if shown.explain_cache
        && let Some(detail) = super::cache::detail(&t.name, shown.runs)
    {
        doc["build_cache"] = json!(detail);
    }
    if let Some(run) = shown.runs.get(&t.name) {
        let report = fastgate_workspace::config::TargetSettingsReport {
            settings: run.settings.clone(),
            sources: shown
                .setting_sources
                .get(&t.name)
                .cloned()
                .unwrap_or_default(),
        };
        doc["settings"] = json!(report);
    }
    let cpu = t.busy.map(|b| millis(b.cpu));
    busy_fields(&mut doc, cpu, t.busy.map(|b| millis(b.waiting)), ms(t.wall));
    doc["phases"] = super::phases::of(t);
    if !t.parts.is_empty() {
        doc["parts"] = json!(
            t.parts
                .iter()
                .map(|p| part_json(report, t, p, shown))
                .collect::<Vec<_>>()
        );
    }
    doc
}

/// What the target's cgroup measured: its CPU time and the time none of its processes ran, and
/// from them its effective width, the cores it kept busy on average, and its waiting share of the
/// wall time. Each is `null` when no cgroup measured it, never 0.
pub(crate) fn busy_fields(
    doc: &mut Value,
    cpu_ms: Option<u64>,
    waiting_ms: Option<u64>,
    wall_ms: f64,
) {
    let of_wall = |ms: u64| (wall_ms > 0.0).then(|| ms as f64 / wall_ms);
    doc["cpu_ms"] = json!(cpu_ms);
    doc["idle_ms"] = json!(waiting_ms);
    // Keep the original name for readers of earlier reports.
    doc["waiting_ms"] = json!(waiting_ms);
    doc["effective_width"] = json!(cpu_ms.and_then(of_wall).map(|w| round_to(w, 10.0)));
    doc["waiting_share"] = json!(
        waiting_ms
            .and_then(of_wall)
            .map(|w| round_to(w.min(1.0), 100.0))
    );
}

fn round_to(x: f64, per: f64) -> f64 {
    (x * per).round() / per
}

fn part_json(report: &Report, t: &TargetReport, part: &PartReport, shown: &Shown<'_>) -> Value {
    if let PartReport::NotRun { name, reason } = part {
        return json!({"name": name, "status": part.status_name(), "cases": null, "reason": reason});
    }
    let PartReport::Result {
        name,
        tool,
        log,
        wall,
        skipped,
        ..
    } = part
    else {
        return json!({"name": part.name(), "status": part.status_name(), "cases": null});
    };
    let prefix = format!("{name}::");
    let rows = t
        .cases
        .iter()
        .filter(|row| row.result.id.0.starts_with(&prefix));
    let mut cases = Counts::of_rows(rows, *skipped);
    cases.reused(part.reused());
    let unrun = omitted(report, t)
        .filter(|id| id.0.starts_with(&prefix))
        .count();
    cases.selected += unrun;
    cases.not_run += unrun;
    let mut doc = json!({
        "name": name,
        "status": part.status_name(),
        "tool": tool,
        "log": log,
        "wall_ms": ms(*wall),
        "cases": cases,
    });
    if let Some(reused) = part.reused() {
        doc["reused"] = super::reused::document(&reused.origin, reused.passed as u64);
    }
    if let Some(note) = shown.verdict_notes.get(name) {
        doc["cache"] = json!(note);
    }
    doc
}

fn ms(d: std::time::Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_peak_scopes_are_the_ones_the_schema_names() {
        use fastgate_exec::capabilities::PeakKind;
        let schema = include_str!("../../../../../schemas/commands/run.json");
        for kind in [
            PeakKind::ChargedPages,
            PeakKind::Commit,
            PeakKind::Footprint,
        ] {
            assert!(
                schema.contains(&format!("\"{}\"", kind.scope())),
                "{kind:?}"
            );
        }
    }
}
