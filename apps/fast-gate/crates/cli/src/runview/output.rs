//! A finished run as text and as the fields of `run --json`. The shape is
//! `schemas/commands/run.json`. The summary always counts what was selected, run and not run, and
//! names what selection left out and why.

use super::Picked;
use super::failures::{self, Failure};
use crate::frame::spec::Outcome;
use fast_gate_run::session::{Report, TargetReport};
use fast_gate_run::{CaseStatus, TargetStatus};
use serde::Serialize;
use serde_json::{Value, json};
use std::path::Path;

/// What the output shows beside the report.
pub struct Shown<'a> {
    pub picked: &'a Picked,
    pub report: &'a Report,
    pub run_id: &'a str,
    pub run_dir: &'a Path,
    /// The most lines of failures shown.
    pub max_output: usize,
    /// Only the summary.
    pub quiet: bool,
    /// How the run was started, without its targets and filter, for each failure's rerun.
    pub rerun: &'a str,
}

/// Case counts of one target or of the run.
#[derive(Debug, Clone, Copy, Default, Serialize)]
pub struct Counts {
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
        let n = |s: CaseStatus| t.cases.iter().filter(|c| c.status == s).count();
        Self {
            selected: t.cases.len(),
            passed: n(CaseStatus::Passed),
            failed: n(CaseStatus::Failed),
            not_run: n(CaseStatus::NotRun),
            unjudged: n(CaseStatus::Unjudged),
            skipped: t.skipped,
        }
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

pub fn outcome(s: &Shown<'_>) -> Outcome {
    let fails = failures::collect(&s.report.targets, s.rerun);
    let (fail_text, truncated) = failures::text(&fails, s.max_output);
    let mut total = Counts::default();
    let mut body = format!("fast-gate run: {}\n", s.picked.header);
    for t in &s.report.targets {
        let c = Counts::of(t);
        total.add(c);
        if !s.quiet {
            body.push_str(&target_line(t, c));
        }
    }
    // The failures' own text says what it left out and where it is, within its line limit.
    if !s.quiet {
        body.push_str(&fail_text);
    }
    body.push_str(&summary(s, total));
    let mut o = Outcome::new().text(body);
    for (k, v) in fields(s, total, &fails, truncated) {
        o = o.field(k, v);
    }
    if let Some(first) = fails.first() {
        o = o.next(first.rerun.clone());
    } else {
        o = o.next("fast-gate times --slowest 10");
    }
    o
}

fn target_line(t: &TargetReport, c: Counts) -> String {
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
    format!(
        "  {:<8} {}  {} case(s){extra}  {:.1}s{peak}\n",
        t.status.name(),
        t.name,
        c.selected,
        t.wall.as_secs_f64()
    )
}

fn summary(s: &Shown<'_>, total: Counts) -> String {
    let r = s.report;
    let count = |st: TargetStatus| r.targets.iter().filter(|t| t.status == st).count();
    let mut out = format!(
        "summary: {} target(s) selected: {} passed, {} failed, {} not run, {} no tests; cases: {} selected, {} passed, {} failed, {} not run, {} unjudged, {} skipped\n",
        r.targets.len(),
        count(TargetStatus::Passed),
        count(TargetStatus::Failed),
        count(TargetStatus::NotRun),
        count(TargetStatus::NoTests),
        total.selected,
        total.passed,
        total.failed,
        total.not_run,
        total.unjudged,
        total.skipped,
    );
    if let Some(fast_gate_run::session::NoWork::EveryChangeIgnored) = r.no_work {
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
    let targets: Vec<Value> = s.report.targets.iter().map(target_json).collect();
    let (steps, left_out) = steps_and_left_out(s);
    vec![
        ("run_id", json!(s.run_id)),
        ("run_dir", json!(s.run_dir)),
        ("base", json!(s.picked.base)),
        ("no_work", json!(s.report.no_work)),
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
    ]
}

/// The steps that ran, and the targets left out, each with why.
fn steps_and_left_out(s: &Shown<'_>) -> (Vec<Value>, Vec<Value>) {
    let steps = s
        .report
        .steps
        .iter()
        .map(|st| json!({"name": st.name, "passed": st.passed, "wall_ms": ms(st.wall), "log": st.log}))
        .collect();
    let left_out = s
        .picked
        .left_out
        .iter()
        .map(|(t, w)| json!({"target": t, "why": w}))
        .collect();
    (steps, left_out)
}

fn target_json(t: &TargetReport) -> Value {
    json!({
        "name": t.name,
        "status": t.status.name(),
        "tool": t.tool,
        "wall_ms": ms(t.wall),
        "peak_bytes": t.peak_bytes,
        "peak_scope": t.peak_scope,
        "log": t.log,
        "cases": Counts::of(t),
    })
}

/// Bytes in MiB below a GiB, else in GiB.
fn bytes(b: u64) -> String {
    let mib = b as f64 / f64::from(1u32 << 20);
    if mib < 1024.0 {
        format!("{mib:.0} MiB")
    } else {
        format!("{:.1} GiB", mib / 1024.0)
    }
}

fn ms(d: std::time::Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}
