//! What opens over a page: the keys, and one finished run with its targets, its failed cases and
//! the end of a target's log.

use crate::app::{App, RunView};
use crate::fmt;
use crate::theme::CROSS;
use crate::widgets::{self, card};
use fast_gate_status::RunResult;
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Cell, Clear, Paragraph, Row};

/// The keys, and the promise that the view only reads.
const KEYS: [(&str, &str); 13] = [
    ("1 … 9", "open a page"),
    ("Tab  ← →", "the next or the last page"),
    ("↑ ↓  j k", "move through rows; PgUp PgDn, g G jump"),
    ("Enter", "History: open a run · Settings: use a theme"),
    ("/", "History: search runs, targets and failed cases"),
    (
        "p",
        "one project, then the next; every project after the last",
    ),
    ("r", "read everything again now, the build disk too"),
    ("?", "this help"),
    ("q  Esc", "quit, or close what is open"),
    ("", ""),
    (
        "",
        "The view only reads: each change is a fast-gate command,",
    ),
    (
        "",
        "and Settings names the one for each capability. A value",
    ),
    ("", "that could not be read shows as unknown, never as 0."),
];

/// The keys, in a box sized to them in the middle of `area`.
pub fn help(f: &mut Frame, area: Rect, app: &App) {
    let t = &app.theme;
    let (w, h) = (74.min(area.width), (KEYS.len() as u16 + 2).min(area.height));
    let box_ = Rect::new(
        area.x + (area.width - w) / 2,
        area.y + (area.height - h) / 2,
        w,
        h,
    );
    f.render_widget(Clear, box_);
    let inner = card(f, box_, "Keys", t);
    let lines: Vec<Line> = KEYS
        .iter()
        .map(|(k, v)| {
            Line::from(vec![
                Span::styled(format!("{k:<12}"), t.s_accent()),
                Span::styled((*v).to_owned(), t.s_text()),
            ])
        })
        .collect();
    f.render_widget(Paragraph::new(lines), inner);
}

/// The open run over the whole of `area`.
pub fn run(f: &mut Frame, area: Rect, app: &App, view: &RunView) {
    let t = &app.theme;
    let run = app
        .status
        .as_ref()
        .and_then(|s| s.history.read())
        .and_then(|h| h.runs.iter().find(|r| r.id == view.run));
    let inner = card(f, area, &format!("Run {}", view.run), t);
    let Some(run) = run else {
        let gone = "the store no longer keeps this run";
        widgets::text(f, inner, vec![Line::styled(gone, t.s_dim())]);
        return;
    };
    let failures = run.failures.len().min(6) as u16;
    let [head, targets, cases, title, log] = Layout::vertical([
        Constraint::Length(2),
        Constraint::Length(run.targets.len().min(6) as u16 + 2),
        Constraint::Length(failures + 2),
        Constraint::Length(1),
        Constraint::Min(3),
    ])
    .areas(inner);
    widgets::text(f, head, vec![Line::styled(about(run), t.s_dim())]);
    target_table(f, targets, run, view, app);
    widgets::text(f, cases, failed_cases(run, failures as usize, app));
    widgets::text(
        f,
        title,
        vec![Line::styled(log_title(run, view), t.s_faint())],
    );
    log_tail(f, log, view, app);
}

/// The run's project, worktree, commit, version and filter.
fn about(run: &RunResult) -> String {
    let commit = run
        .commit
        .as_deref()
        .map_or_else(|| "–".into(), |c| fmt::fit(c, 12));
    let filter = run
        .filter
        .as_ref()
        .map(|x| format!(" · filter {x}"))
        .unwrap_or_default();
    format!(
        "{} · {} · commit {commit} · fast-gate {}{filter}",
        run.project, run.worktree, run.fast_gate
    )
}

/// Each target's result, time and peak memory, the one whose log shows selected.
fn target_table(f: &mut Frame, area: Rect, run: &RunResult, view: &RunView, app: &App) {
    let t = &app.theme;
    let rows: Vec<Row> = run
        .targets
        .iter()
        .map(|x| {
            let color = match x.status.as_str() {
                "passed" => t.ok(),
                "failed" => t.bad(),
                _ => t.warn(),
            };
            let early = if x.complete { "" } else { "stopped early" };
            Row::new(vec![
                Cell::from(Span::styled(x.status.clone(), t.s(color))),
                Cell::from(x.target.clone()),
                Cell::from(fmt::duration(x.wall_ms)),
                widgets::cell(fmt::known(x.peak_bytes, fmt::bytes), t),
                Cell::from(Span::styled(early, t.s_dim())),
            ])
        })
        .collect();
    widgets::table(
        f,
        area,
        &["result", "target", "time", "peak", ""],
        &[
            Constraint::Length(8),
            Constraint::Max(28),
            Constraint::Length(8),
            Constraint::Length(10),
            Constraint::Fill(1),
        ],
        rows,
        Some(view.target),
        t,
    );
}

/// The first `shown` failed cases, each with its attempt and time.
fn failed_cases(run: &RunResult, shown: usize, app: &App) -> Vec<Line<'static>> {
    let t = &app.theme;
    let count = fmt::count(run.failures.len() as u64, "failed case");
    let mut lines = vec![Line::styled(count, t.s_dim())];
    lines.extend(run.failures.iter().take(shown).map(|c| {
        let attempt = format!(
            " (attempt {}, {})",
            c.attempt,
            fmt::known(c.duration_ms, fmt::duration)
        );
        Line::from(vec![
            Span::styled(format!("{CROSS} "), t.s(t.bad())),
            Span::styled(format!("{} · {}", c.target, c.case_id), t.s_text()),
            Span::styled(attempt, t.s_faint()),
        ])
    }));
    lines
}

/// Whose log shows, and where it is.
fn log_title(run: &RunResult, view: &RunView) -> String {
    match run.targets.get(view.target) {
        Some(x) => match &x.log {
            Some(path) => format!("── the end of {}'s log · {path}", x.target),
            None => format!("── {} kept no log", x.target),
        },
        None => "── log".to_owned(),
    }
}

/// The end of the chosen target's log, scrolled up by `view.scroll` lines.
fn log_tail(f: &mut Frame, area: Rect, view: &RunView, app: &App) {
    let t = &app.theme;
    let text = match &view.log {
        None => return,
        Some(Err(why)) => {
            let line = Line::styled(format!("log: {why}"), t.s_dim());
            widgets::text(f, area, vec![line]);
            return;
        }
        Some(Ok(text)) => text,
    };
    let lines: Vec<&str> = text.lines().collect();
    let end = lines.len().saturating_sub(view.scroll.min(lines.len()));
    let start = end.saturating_sub(area.height as usize);
    let shown: Vec<Line> = lines[start..end]
        .iter()
        .map(|l| Line::styled((*l).to_owned(), t.s_text()))
        .collect();
    f.render_widget(Paragraph::new(shown), area);
}
