//! Analytics: per project, its runs and their trend, its cache hits and the time they saved, its
//! use now, the disk its worktrees' builds hold against the whole, and its cached suggestions.

mod insights;

use crate::app::App;
use crate::fmt;
use crate::widgets::{self, bar, card, cell, spark, tail};
use fastgate_base::format;
use fastgate_status::{Analytics, ProjectStats, WorktreeBuild};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Cell, Paragraph, Row};

fn projects(app: &App) -> Vec<&ProjectStats> {
    app.status
        .as_ref()
        .and_then(|s| s.analytics.read())
        .map_or_else(Vec::new, |a| {
            a.projects
                .iter()
                .filter(|p| app.shows(&p.project))
                .collect()
        })
}

pub(super) fn rows(app: &App) -> usize {
    projects(app).len()
}

pub(super) fn draw(f: &mut Frame, area: Rect, app: &App) {
    let Some(s) = &app.status else { return };
    let t = &app.theme;
    let insights_height = s
        .insights
        .as_ref()
        .map_or(0, |_| (area.height / 3).clamp(6, 9));
    let disk_height = area.height.saturating_sub(insights_height + 4).clamp(4, 10);
    let [top, middle, bottom] = Layout::vertical([
        Constraint::Min(4),
        Constraint::Length(insights_height),
        Constraint::Length(disk_height),
    ])
    .areas(area);
    // Runs and times count the newest runs on the machine, hits every hit the store kept, so the
    // title says which window each column reads.
    let title = format!(
        "Projects · runs and times: the newest {} on this machine · hits: all time",
        fastgate_status::HISTORY_RUNS
    );
    let inner = card(f, top, &title, t);
    if let Some(a) = widgets::part(f, inner, &s.analytics, t) {
        projects_table(f, inner, app);
        let inner = card(f, bottom, "Build disk by worktree", t);
        builds(f, inner, a, app);
    }
    if let Some(part) = &s.insights {
        insights::draw(f, middle, part, app);
    }
}

const HEADER: [&str; 9] = [
    "project",
    "runs",
    "pass/fail",
    "median",
    "trend",
    "hits",
    "saved",
    "CPU",
    "memory",
];

const WIDTHS: [Constraint; 9] = [
    Constraint::Max(24),
    Constraint::Length(4),
    Constraint::Length(9),
    Constraint::Length(7),
    Constraint::Length(12),
    Constraint::Length(7),
    Constraint::Length(7),
    Constraint::Length(7),
    Constraint::Length(9),
];

/// The projects' table, and under it a line for each project whose runs other projects' runs
/// hold, in the Machine page's words, because the CPU and memory cells have no room to say where.
fn projects_table(f: &mut Frame, area: Rect, app: &App) {
    let t = &app.theme;
    let shown = projects(app);
    let notes: Vec<Line> = shown
        .iter()
        .filter_map(|p| elsewhere_line(p, app))
        .collect();
    let below = u16::try_from(notes.len()).unwrap_or(u16::MAX);
    let [table, below] =
        Layout::vertical([Constraint::Min(3), Constraint::Length(below)]).areas(area);
    widgets::table(
        f,
        table,
        &HEADER,
        &WIDTHS,
        shown.iter().map(|p| project_row(p, app)).collect(),
        Some(app.selected()),
        t,
    );
    if !notes.is_empty() {
        f.render_widget(Paragraph::new(notes), below);
    }
}

/// Where a project's use is measured when other projects' runs hold some of its runs.
fn elsewhere_line(p: &ProjectStats, app: &App) -> Option<Line<'static>> {
    let elsewhere = fmt::elsewhere(p.charged_runs, &p.counted_in)?;
    let text = format!("{:<24}{}", fmt::fit(&p.project, 23), elsewhere.text);
    Some(Line::styled(text, app.theme.s_dim()))
}

fn builds(f: &mut Frame, area: Rect, a: &Analytics, app: &App) {
    let t = &app.theme;
    let Some(b) = widgets::part(f, area, &a.builds, t) else {
        return;
    };
    let mut lines = vec![Line::styled(
        format!(
            "{} over {} worktrees{}, measured {}",
            format::bytes(b.bytes),
            b.worktrees.len(),
            if b.unknown.is_empty() {
                ""
            } else {
                " at least"
            },
            fmt::ago(b.measured_at_ms, app.now_ms)
        ),
        t.s_dim(),
    )];
    let width = (area.width as usize).saturating_sub(62).max(8);
    let shown: Vec<_> = b
        .worktrees
        .iter()
        .filter(|w| w.project.as_deref().is_none_or(|p| app.shows(p)))
        .collect();
    // One row for the summary; when they do not all fit, the last row says how many are left.
    let room = (area.height as usize).saturating_sub(1);
    let fits = if shown.len() > room {
        room.saturating_sub(1)
    } else {
        shown.len()
    };
    lines.extend(
        shown[..fits]
            .iter()
            .map(|w| worktree_line(w, b.bytes, width, app)),
    );
    if fits < shown.len() {
        let rest = &shown[fits..];
        let bytes: u64 = rest.iter().filter_map(|w| w.bytes).sum();
        lines.push(Line::styled(
            format!(
                "+{} more, {}",
                fmt::count(u32::try_from(rest.len()).unwrap_or(u32::MAX), "worktree"),
                format::bytes(bytes)
            ),
            t.s_faint(),
        ));
    }
    lines.extend(
        b.unknown
            .iter()
            .map(|u| Line::styled(u.clone(), t.s_faint())),
    );
    widgets::text(f, area, lines);
}

/// One worktree's build disk, against the whole.
fn worktree_line(w: &WorktreeBuild, total: u64, width: usize, app: &App) -> Line<'static> {
    let t = &app.theme;
    let pct = w.bytes.and_then(|n| fmt::pct(n as f64, total as f64));
    let mut spans = vec![Span::styled(
        format!("{:<22}", fmt::fit(&fmt::folder(&w.worktree), 22)),
        t.s_text(),
    )];
    spans.extend(bar(t, pct, width));
    spans.push(Span::styled(
        format!(
            " {:>10}  {}",
            fmt::known(w.bytes, format::bytes),
            fmt::fit(w.project.as_deref().unwrap_or(""), 26)
        ),
        t.s_dim(),
    ));
    Line::from(spans)
}

/// One project: its runs, their trend, its cache hits and its use now.
fn project_row(p: &ProjectStats, app: &App) -> Row<'static> {
    let t = &app.theme;
    let trend: Vec<Option<f64>> = tail(&p.run_ms, 12)
        .iter()
        .map(|ms| Some(*ms as f64))
        .collect();
    let top = p.run_ms.iter().copied().max().unwrap_or(0) as f64;
    // Every live run inside other projects' runs: its use is there, as the line below the table
    // says, never a measured 0.
    let (cpu, memory) = if fmt::elsewhere(p.charged_runs, &p.counted_in).is_some_and(|e| e.all) {
        ("inside".to_owned(), "inside".to_owned())
    } else {
        (
            fmt::known(p.cpu_threads, fmt::threads),
            fmt::known(p.memory, format::bytes),
        )
    };
    Row::new(vec![
        Cell::from(p.project.clone()),
        Cell::from(p.runs.to_string()),
        Cell::from(Line::from(vec![
            Span::styled(p.passed.to_string(), t.s(t.ok())),
            Span::styled(" / ", t.s_faint()),
            Span::styled(p.failed.to_string(), t.s(t.bad())),
        ])),
        cell(
            none_yet(p, fmt::known(p.median_run_ms, format::duration)),
            t,
        ),
        Cell::from(Span::styled(spark(&trend, top), t.s_accent())),
        // Hits are counted over all time, so a project with no recent run still shows its own.
        cell(fmt::known(p.cache_hits, |n| n.to_string()), t),
        cell(fmt::known(p.saved_ms, format::duration), t),
        cell(cpu, t),
        cell(memory, t),
    ])
}

/// A project with no run among the newest has no time to show: a dash, because nothing failed to
/// be read.
fn none_yet(p: &ProjectStats, value: String) -> String {
    if p.runs == 0 { "–".to_owned() } else { value }
}
