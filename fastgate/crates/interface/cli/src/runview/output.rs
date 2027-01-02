//! A finished run as the fields of `run --json`. The shape is
//! `schemas/commands/run.json`. The summary always counts what was selected, run and not run, and
//! names what selection left out and why.

use super::Picked;
use super::facts::{Facts, worked};
use super::failures::{self, Failure};
use super::overlap::{self, Ran};
use super::proof;
use crate::frame::spec::Outcome;
use crate::selection::step::Step;
use fastgate_base::starter::Starter;
use fastgate_run::judge::said::Folders;
use fastgate_run::session::{PartReport, Report, ReusedPass, TargetReport};
use fastgate_run::{CaseStatus, TargetStatus};
use serde::Serialize;
use serde_json::{Value, json};
use std::path::Path;

/// What the output shows beside the report.
pub(crate) struct Shown<'a> {
    pub verdict_notes:
        &'a std::collections::BTreeMap<String, fastgate_cache::ordinary::VerdictNote>,
    pub explain_cache: bool,
    pub runs: &'a std::collections::BTreeMap<String, fastgate_workspace::config::Run>,
    pub model: &'a fastgate_workspace::select::Model,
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
    /// The word for the kind of check that `target` is.
    fn kind(&self, target: &str) -> &'static str {
        let target = self.model.targets.get(target);
        target
            .map_or(Step::Test, |target| Step::of(target.rung))
            .word()
    }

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
    let mut admission = json!({
        "run_id": lease.run(),
        "threads": grant.threads,
        "memory_bytes": grant.memory,
        "reserve_threads": grant.reserve.map(|r| r.threads),
        "reserve_memory_bytes": grant.reserve.map(|r| r.memory),
        "memory_floor_bytes": grant.reserve.map(|r| r.floor),
    });
    let external = lease.external_memory();
    if external > 0 {
        admission["runner_memory_bytes"] = grant.memory.saturating_sub(external).into();
        admission["service_memory_bytes"] = external.into();
        admission["services"] = json!(
            lease
                .record()
                .ticket
                .ask
                .services
                .values()
                .map(|s| s.name.as_str())
                .collect::<std::collections::BTreeSet<_>>()
        );
    }
    admission
}

/// Configured admission settings. An absent memory amount uses the machine-dependent default.
pub(crate) fn reserve(settings: &fastgate_workspace::config::global::Reserve) -> Value {
    json!(settings.settings())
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
    let mut after = false;
    let mut targets: Value = s
        .report
        .targets
        .iter()
        .map(|target| {
            let mut row = target_json(s, target, after);
            row["kind"] = json!(s.kind(&target.name));
            after |= worked(target);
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
    fields.extend(not_taken(s.picked));
    if !s.set_overrides.is_empty() {
        fields.push(("set", json!(s.set_overrides)));
    }
    fields
}

/// What the command line left out of the run, where it left something out.
pub(crate) fn not_taken(picked: &super::Picked) -> impl Iterator<Item = (&'static str, Value)> {
    let not_asked = super::not_asked::NotAsked::of(picked.asked.clone());
    let not_asked = not_asked.map(|names| ("only_when_asked", names.document()));
    let narrowed = picked.narrowed.as_ref();
    let narrowed = narrowed.map(|narrowed| ("narrowed", json!(narrowed)));
    not_asked.into_iter().chain(narrowed)
}

/// The counts of a run in which no target ran.
pub(crate) fn no_cases() -> Value {
    json!(Counts::default())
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
    let mut doc = json!({"name": st.name, "passed": st.passed, "started_ms": st.started_ms,
            "wall_ms": ms(st.wall), "cpu_ms": st.cpu.map(ms), "log": st.log});
    if let Some(cache) = &st.ram_cache {
        doc["ram_cache"] = json!(cache);
    }
    if let Some(room) = &st.start_wait {
        doc["start_wait"] = json!(room);
    }
    doc
}

fn steps_and_left_out(s: &Shown<'_>) -> (Vec<Value>, Vec<Value>) {
    // The targets of one run share its steps, and they are of one kind.
    let first = s.picked.targets.first();
    let kind = first.map_or(Step::Test.word(), |name| s.kind(name));
    let steps = s.report.steps.iter().map(|ran| {
        let mut row = step(ran);
        row["kind"] = json!(kind);
        row
    });
    let steps = steps.collect();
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

fn target_json(shown: &Shown<'_>, t: &TargetReport, after: bool) -> Value {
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
    let facts = Facts::of(t, after);
    facts.write_waits(&mut doc);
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
    if !t.untested.is_empty()
        || (t.status == fastgate_run::TargetStatus::Passed
            && t.reused.is_none()
            && doc["cases"]["selected"] == 0)
    {
        doc["untested"] = json!(t.untested);
    }
    super::cached::write(&mut doc, &t.cases);
    if let Some(note) = shown.verdict_notes.get(&t.name) {
        doc["cache"] = json!(note);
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
    facts.write_used(&mut doc, ms(t.wall));
    if t.parts.is_empty() {
        let end = proof::End {
            note: shown.verdict_notes.get(&t.name),
            reused: t.reused.is_some(),
            red: t.status == TargetStatus::Failed,
            build: t.build_mode,
            first_red_ms: t.first_red_ms,
        };
        doc["proof"] = end.document();
    } else {
        doc["parts"] = json!(
            t.parts
                .iter()
                .map(|p| part_json(report, t, p, shown))
                .collect::<Vec<_>>()
        );
    }
    doc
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
        status,
        reused,
        build_mode,
        first_red_ms,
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
    let note = shown.verdict_notes.get(name);
    if let Some(note) = note {
        doc["cache"] = json!(note);
    }
    let end = proof::End {
        note,
        reused: reused.is_some(),
        red: *status == TargetStatus::Failed,
        build: *build_mode,
        first_red_ms: *first_red_ms,
    };
    doc["proof"] = end.document();
    doc
}

fn ms(d: std::time::Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

#[cfg(test)]
mod tests {
    #[test]
    fn step_cpu_time_keeps_zero_distinct_from_unknown() {
        use std::time::Duration;
        let mut row = fastgate_run::session::StepReport {
            cpu: None,
            ram_cache: None,
            name: "generate".into(),
            passed: true,
            started_ms: Some(1),
            wall: Duration::from_millis(4),
            log: "generate.log".into(),
            why: None,
            unkept: None,
            start_wait: None,
        };
        assert_eq!(
            super::step(&row).get("cpu_ms"),
            Some(&serde_json::Value::Null)
        );
        row.cpu = Some(Duration::ZERO);
        assert_eq!(super::step(&row)["cpu_ms"], 0.0);
        row.cpu = Some(Duration::from_micros(8500));
        assert_eq!(super::step(&row)["cpu_ms"], 8.5);
    }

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
