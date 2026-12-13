//! A finished run as text and as the fields of `run --json`. The shape is
//! `schemas/commands/run.json`. The summary always counts what was selected, run and not run, and
//! names what selection left out and why.

use super::Picked;
use super::failures::{self, Failure};
use crate::frame::spec::Outcome;
use fastgate_base::format::bytes;
use fastgate_base::time::millis;
use fastgate_run::session::{PartReport, Report, TargetReport};
use fastgate_run::{CaseStatus, TargetStatus};
use serde::Serialize;
use serde_json::{Value, json};
use std::fmt::Write;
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
    /// Raw `--set <key>=<value>` overrides passed to this run, in order.
    pub set_overrides: &'a [&'a str],
    pub picked: &'a Picked,
    pub report: &'a Report,
    pub run_id: &'a str,
    pub run_dir: &'a Path,
    /// The most lines of failures shown.
    pub max_output: usize,
    /// How the run was started, without its targets and filter, for each failure's rerun.
    pub rerun: &'a str,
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
        Self::of_rows(&t.cases, t.skipped)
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
    let mut fails = failures::collect(&s.report.targets, s.rerun);
    let stop = s.report.stopped.as_ref();
    if let Some((stop, case)) = stop.and_then(|stop| stop.first_case.as_ref().map(|id| (stop, id)))
        && let Some(i) = fails
            .iter()
            .position(|f| f.target == stop.target && f.case == case.0)
    {
        fails[..=i].rotate_right(1);
    }
    let (_, truncated) = failures::text(&fails, s.max_output);
    let mut total = Counts::default();
    let mut body = format!("fastgate run: {}\n", s.picked.header);
    if let Some(stop) = stop {
        body.push_str(&super::stopped::first(stop));
        body.push_str(&super::stopped::remainder(s, stop));
    }
    for t in &s.report.targets {
        let c = counts(s.report, t);
        total.add(c);
        if s.explain_cache
            && let Some(detail) = super::cache::detail(&t.name, s.runs)
        {
            let _ = writeln!(body, "  build cache {detail}");
        }
        body.push_str(&target_line(t, c));
        if let Some(guard) = &t.stale_guard {
            let _ = writeln!(
                body,
                "  stale-build guard rebuilt {} of {} unit(s) for {} of {} file(s): {} <- {}",
                guard.units.len(),
                guard.total_units,
                guard.files.len(),
                guard.total_files,
                guard.units.join(", "),
                guard.files.join(", "),
            );
        }
        for part in &t.parts {
            let _ = writeln!(body, "  {}  {}", part.status_name(), part.name());
        }
    }
    body.push_str(&summary(s, total));
    let mut o = Outcome::new().text(body);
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

fn target_line(t: &TargetReport, c: Counts) -> String {
    if let Some(reused) = &t.reused {
        return format!(
            "  passed   {}  {} case(s)  reused from {}\n",
            t.name, c.selected, reused.origin
        );
    }
    let mut extra = Vec::new();
    for (n, what) in [
        (c.failed, "failed"),
        (c.not_run, "not run"),
        (c.unjudged, "unjudged"),
        (c.skipped, "skipped"),
    ] {
        if n > 0 {
            extra.push(format!("{n} {what}"));
        }
    }
    let extra = if extra.is_empty() {
        String::new()
    } else {
        format!(", {}", extra.join(", "))
    };
    let peak = t
        .peak_bytes
        .map(|b| format!("  peak {}", bytes(b)))
        .unwrap_or_default();
    let writes = t.writes.map_or_else(
        |why| format!("writes unknown ({why})"),
        |used| format!("{} written ({})", bytes(used.bytes), used.source),
    );
    let placement = t.build_placement.name();
    let placement_reason = t
        .build_placement
        .reason()
        .map(|why| format!(" ({why})"))
        .unwrap_or_default();
    format!(
        "  {:<8} {}  {} case(s){extra}  {:.1}s{peak}  {writes}  build {placement}{placement_reason}\n",
        t.status.name(),
        t.name,
        c.selected,
        t.wall.as_secs_f64()
    )
}

fn summary(s: &Shown<'_>, total: Counts) -> String {
    let r = s.report;
    let count = |st: TargetStatus| r.targets.iter().filter(|t| t.status == st).count();
    let untouched = r
        .stopped
        .as_ref()
        .map_or(0, |stop| stop.untouched_targets.len());
    let mut out = format!(
        "summary: {} target(s) selected: {} passed, {} failed, {} not run, {} no tests; cases: {} selected, {} passed, {} failed, {} not run, {} unjudged, {} skipped\n",
        r.targets.len() + untouched,
        count(TargetStatus::Passed),
        count(TargetStatus::Failed),
        count(TargetStatus::NotRun) + untouched,
        count(TargetStatus::NoTests),
        total.selected,
        total.passed,
        total.failed,
        total.not_run,
        total.unjudged,
        total.skipped,
    );
    if let Some(fastgate_run::session::NoWork::EveryChangeIgnored) = r.no_work {
        out.push_str("no tests needed because every changed path was ignored\n");
    }
    if !s.picked.left_out.is_empty() {
        let mut why: std::collections::BTreeMap<&str, usize> = std::collections::BTreeMap::new();
        for (_, w) in &s.picked.left_out {
            *why.entry(w.as_str()).or_default() += 1;
        }
        let parts: Vec<String> = why.iter().map(|(w, n)| format!("{n} {w}")).collect();
        out.push_str(&format!("left out: {}\n", parts.join("; ")));
    }
    out.push_str(&format!(
        "machine: queue {}, width {}; logs: {}\n",
        r.queue,
        r.width,
        s.run_dir.display()
    ));
    out
}

fn fields(
    s: &Shown<'_>,
    total: Counts,
    fails: &[Failure],
    truncated: bool,
) -> Vec<(&'static str, Value)> {
    let targets: Vec<Value> = s
        .report
        .targets
        .iter()
        .map(|target| target_json(s, target))
        .collect();
    let (steps, left_out) = steps_and_left_out(s);
    let mut fields = vec![
        ("run_id", json!(s.run_id)),
        ("run_dir", json!(s.run_dir)),
        ("base", json!(s.picked.base)),
        ("no_work", json!(s.report.no_work)),
        ("stopped", super::stopped::document(s)),
        ("queue", json!(s.report.queue)),
        ("width", json!(s.report.width)),
        (
            "machine",
            json!({"load_max": s.report.seen.load_max, "over_full": s.report.seen.over_full}),
        ),
        ("targets", json!(targets)),
        ("steps", json!(steps)),
        ("left_out", json!(left_out)),
        ("cases", json!(total)),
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

/// The steps that ran, and the targets left out, each with why.
fn steps_and_left_out(s: &Shown<'_>) -> (Vec<Value>, Vec<Value>) {
    let steps = s
        .report
        .steps
        .iter()
        .map(|st| {
            let row = json!({"name": st.name, "passed": st.passed, "wall_ms": ms(st.wall), "log": st.log});
            row
        })
        .collect();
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

fn target_json(shown: &Shown<'_>, t: &TargetReport) -> Value {
    let report = shown.report;
    let mut doc = json!({
        "name": t.name,
        "status": t.status.name(),
        "tool": t.tool,
        "wall_ms": ms(t.wall),
        "peak_bytes": t.peak_bytes,
        "peak_scope": t.peak_scope,
        "write_bytes": t.writes.ok().map(|used| used.bytes),
        "write_source": t.writes.map_or("unknown", |used| used.source),
        "write_reason": t.writes.err(),
        "build_placement": t.build_placement.name(),
        "build_placement_reason": t.build_placement.reason(),
        "log": t.log,
        "cases": counts(report, t),
    });
    if let Some(build) = t.build_mode {
        doc["rust_build"] = json!(build);
    }
    if let Some(guard) = &t.stale_guard {
        doc["stale_build_guard"] = json!(guard);
    }
    if let Some(reused) = &t.reused {
        doc["reused"] = json!(reused);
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
                .map(|p| part_json(report, t, p))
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

fn part_json(report: &Report, t: &TargetReport, part: &PartReport) -> Value {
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
    let unrun = omitted(report, t)
        .filter(|id| id.0.starts_with(&prefix))
        .count();
    cases.selected += unrun;
    cases.not_run += unrun;
    json!({
        "name": name,
        "status": part.status_name(),
        "tool": tool,
        "log": log,
        "wall_ms": ms(*wall),
        "cases": cases,
    })
}

fn ms(d: std::time::Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_exec::process::writes::Usage;

    fn measured(peak: u64, written: u64) -> TargetReport {
        TargetReport {
            reused: None,
            name: "api".into(),
            status: TargetStatus::Passed,
            cases: Vec::new(),
            skipped: 0,
            diagnostics: Vec::new(),
            filter_missed: false,
            tool: None,
            filterable: true,
            build_mode: None,
            shared_build: None,
            binaries: Vec::new(),
            stale_guard: None,
            compiled_inputs: None,
            wall: std::time::Duration::from_millis(1_250),
            peak_bytes: Some(peak),
            build_placement: fastgate_run::placement::Placement::Disk("test fixture".into()),
            writes: Ok(Usage {
                bytes: written,
                source: "getrusage",
            }),
            peak_scope: "none",
            busy: None,
            phases: Default::default(),
            log: "/l".into(),
            parts: Vec::new(),
        }
    }

    #[test]
    fn a_target_line_writes_bytes_in_the_one_shape_every_view_uses() {
        let line = target_line(&measured(384 << 20, 512), Counts::default());
        assert!(
            line.contains("  peak 384.0 MiB  512 B written (getrusage)  "),
            "{line}"
        );
        let line = target_line(&measured(3 << 29, 4 << 20), Counts::default());
        assert!(
            line.contains("  peak 1.5 GiB  4.0 MiB written (getrusage)  "),
            "{line}"
        );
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
