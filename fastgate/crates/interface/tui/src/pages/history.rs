//! History: finished runs, newest first, searchable and filtered by project.

use crate::app::App;
use crate::fmt;
use crate::theme::{CHECK, CROSS, WARN};
use crate::widgets::{self, card};
use fastgate_base::format;
use fastgate_status::RunResult;
use ratatui::Frame;
use ratatui::layout::{Constraint, Rect};
use ratatui::style::Color;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Cell, Row};
use std::collections::BTreeSet;

/// The runs the filter and the search keep, newest first.
pub(super) fn runs(app: &App) -> Vec<&RunResult> {
    let Some(h) = app.status.as_ref().and_then(|s| s.history.read()) else {
        return Vec::new();
    };
    let needle = app.search.to_lowercase();
    h.runs
        .iter()
        .filter(|r| app.shows(&r.project))
        .filter(|r| needle.is_empty() || matches(r, &needle))
        .collect()
}

fn matches(r: &RunResult, needle: &str) -> bool {
    let has = |s: &str| s.to_lowercase().contains(needle);
    has(&r.id)
        || has(&r.project)
        || has(&r.worktree)
        || r.targets.iter().any(|t| has(&t.target))
        || r.failures.iter().any(|c| has(&c.case_id))
}

/// The run at `at` in the list History shows.
pub(crate) fn run_at(app: &App, at: usize) -> Option<&RunResult> {
    runs(app).into_iter().nth(at)
}

/// A run's outcome: failed when a target failed, passed when every target passed.
fn outcome(r: &RunResult, app: &App) -> (&'static str, Color) {
    let t = &app.theme;
    if r.targets.iter().any(|x| x.status == "failed") {
        (CROSS, t.bad())
    } else if !r.targets.is_empty() && r.targets.iter().all(|x| x.status == "passed") {
        (CHECK, t.ok())
    } else {
        (WARN, t.warn())
    }
}

/// One line about a run, for the Now page.
pub(super) fn result_line(r: &RunResult, app: &App) -> Line<'static> {
    let t = &app.theme;
    let (glyph, color) = outcome(r, app);
    let time = target_time(r);
    Line::from(vec![
        Span::styled(format!("{glyph} "), t.s(color)),
        Span::styled(format!("{:<24}", fmt::fit(&r.project, 24)), t.s_text()),
        Span::styled(
            format!("{:<16}", fmt::fit(&fmt::folder(r.worktree.as_ref()), 16)),
            t.s_dim(),
        ),
        Span::styled(format!("{:>8}  ", format::duration(time)), t.s_text()),
        Span::styled(
            format!(
                "{}, {} · ",
                fmt::count(r.targets.len() as u64, "target"),
                cases(r)
            ),
            t.s_dim(),
        ),
        Span::styled(fmt::ago(started(r), app.now_ms), t.s_faint()),
    ])
}

/// The targets' times added up. Targets that ran side by side make it more than the run took,
/// so it is labelled as target time.
pub(super) fn target_time(r: &RunResult) -> u64 {
    r.targets.iter().map(|x| x.wall_ms).sum()
}

/// Each case counted once, however many attempts it took. A case whose target passed failed an
/// attempt and passed a retry, so it is flaky, not failed.
pub(super) fn case_counts(r: &RunResult) -> (usize, usize) {
    let mut failed = BTreeSet::new();
    let mut flaky = BTreeSet::new();
    for c in &r.failures {
        let target_failed = r
            .targets
            .iter()
            .any(|t| t.target == c.target && t.status == "failed");
        let set = if target_failed {
            &mut failed
        } else {
            &mut flaky
        };
        set.insert((c.target.as_str(), c.case_id.as_str()));
    }
    (failed.len(), flaky.len())
}

/// "2 failed cases", with ", 1 flaky" when a case passed on a retry.
pub(crate) fn cases(r: &RunResult) -> String {
    let (failed, flaky) = case_counts(r);
    let mut text = fmt::count(failed as u64, "failed case");
    if flaky > 0 {
        text.push_str(&format!(", {flaky} flaky"));
    }
    text
}

fn started(r: &RunResult) -> u64 {
    u64::try_from(r.started_ms).unwrap_or(0)
}

pub(super) fn draw(f: &mut Frame, area: Rect, app: &App) {
    let Some(s) = &app.status else { return };
    let t = &app.theme;
    let title = if app.search.is_empty() {
        "Runs".to_owned()
    } else {
        format!("Runs matching \"{}\"", app.search)
    };
    let inner = card(f, area, &title, t);
    if widgets::part(f, inner, &s.history, t).is_none() {
        return;
    }
    let list = runs(app);
    if list.is_empty() {
        widgets::text(f, inner, vec![Line::styled("no run matches", t.s_dim())]);
        return;
    }
    let rows: Vec<Row> = list.iter().map(|r| run_row(r, app)).collect();
    widgets::table(
        f,
        inner,
        &[
            "",
            "when",
            "project",
            "worktree",
            "target time",
            "targets",
            "failed",
            "run",
        ],
        &[
            Constraint::Length(1),
            Constraint::Length(12),
            Constraint::Max(24),
            Constraint::Max(18),
            Constraint::Length(11),
            Constraint::Length(7),
            Constraint::Length(6),
            Constraint::Fill(1),
        ],
        rows,
        Some(app.selected()),
        t,
    );
}

fn run_row(r: &RunResult, app: &App) -> Row<'static> {
    let t = &app.theme;
    let (glyph, color) = outcome(r, app);
    let time = target_time(r);
    let (failed_cases, flaky) = case_counts(r);
    let failed = if failed_cases == 0 {
        t.s_dim()
    } else {
        t.s(t.bad())
    };
    let failed_text = if flaky > 0 {
        format!("{failed_cases} +{flaky}")
    } else {
        failed_cases.to_string()
    };
    Row::new(vec![
        Cell::from(Span::styled(glyph, t.s(color))),
        Cell::from(Span::styled(fmt::ago(started(r), app.now_ms), t.s_dim())),
        Cell::from(r.project.clone()),
        Cell::from(fmt::folder(r.worktree.as_ref())),
        Cell::from(format::duration(time)),
        Cell::from(r.targets.len().to_string()),
        Cell::from(Span::styled(failed_text, failed)),
        Cell::from(Span::styled(r.id.clone(), t.s_faint())),
    ])
}
