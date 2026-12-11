//! Timings: every target's times, the slowest cases, and the cases getting slower.

use crate::app::App;
use crate::fmt;
use crate::widgets::{self, card};
use fastgate_base::format;
use fastgate_status::{CaseTimes, TargetTimes};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Color;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Cell, Row};

fn targets(app: &App) -> Vec<&TargetTimes> {
    app.status
        .as_ref()
        .and_then(|s| s.timings.read())
        .map_or_else(Vec::new, |x| {
            x.targets.iter().filter(|t| app.shows(&t.project)).collect()
        })
}

pub(super) fn rows(app: &App) -> usize {
    targets(app).len()
}

pub(super) fn draw(f: &mut Frame, area: Rect, app: &App) {
    let Some(s) = &app.status else { return };
    let t = &app.theme;
    let [top, bottom] = Layout::vertical([Constraint::Min(6), Constraint::Length(12)]).areas(area);
    let inner = card(f, top, "Targets, slowest first", t);
    let Some(x) = widgets::part(f, inner, &s.timings, t) else {
        return;
    };
    let rows: Vec<Row> = targets(app)
        .iter()
        .map(|x| {
            let change = x.previous_ms.map(|p| fmt::change(x.last_ms, p));
            Row::new(vec![
                Cell::from(x.project.clone()),
                Cell::from(x.target.clone()),
                Cell::from(format::duration(x.last_ms)),
                Cell::from(format::duration(x.p50_ms)),
                Cell::from(format::duration(x.p95_ms)),
                Cell::from(Span::styled(
                    change.clone().unwrap_or_else(|| "new".into()),
                    t.s(trend(x.last_ms, x.p50_ms, app)),
                )),
                Cell::from(format!("{}", x.runs)),
            ])
        })
        .collect();
    widgets::table(
        f,
        inner,
        &[
            "project", "target", "last", "median", "p95", "change", "runs",
        ],
        &[
            Constraint::Max(26),
            Constraint::Max(24),
            Constraint::Length(8),
            Constraint::Length(8),
            Constraint::Length(8),
            Constraint::Length(7),
            Constraint::Length(5),
        ],
        rows,
        Some(app.selected()),
        t,
    );
    let [slow, slower] =
        Layout::horizontal([Constraint::Percentage(50), Constraint::Percentage(50)]).areas(bottom);
    let age = x
        .cases
        .read()
        .map(|lists| format!(" · read {}", fmt::ago(lists.read_at_ms, app.now_ms)))
        .unwrap_or_default();
    let inner = card(f, slow, &format!("Slowest cases{age}"), t);
    if let Some(lists) = widgets::part(f, inner, &x.cases, t) {
        widgets::text(f, inner, cases(&lists.slowest, app, false, inner.width));
    }
    let inner = card(f, slower, "Getting slower (newest against median)", t);
    if let Some(lists) = widgets::part(f, inner, &x.cases, t) {
        widgets::text(f, inner, cases(&lists.slowing, app, true, inner.width));
    }
}

/// Red when the newest time is over a fifth above the median, green when under it.
fn trend(last: u64, median: u64, app: &App) -> Color {
    let t = &app.theme;
    if last as f64 > median as f64 * 1.2 {
        t.bad()
    } else if last < median {
        t.ok()
    } else {
        t.dim()
    }
}

fn cases(list: &[CaseTimes], app: &App, growth: bool, width: u16) -> Vec<Line<'static>> {
    let t = &app.theme;
    let kept: Vec<&CaseTimes> = list.iter().filter(|c| app.shows(&c.project)).collect();
    if kept.is_empty() {
        return vec![Line::styled("none yet", t.s_dim())];
    }
    kept.iter()
        .map(|c| {
            let lead = if growth {
                fmt::change(c.last_ms, c.p50_ms)
            } else {
                format::duration(c.last_ms)
            };
            Line::from(vec![
                Span::styled(format!("{lead:>8} "), t.s(trend(c.last_ms, c.p50_ms, app))),
                Span::styled(
                    fmt::fit(
                        &format!("{} · {}", c.target, c.case_id),
                        usize::from(width).saturating_sub(10),
                    ),
                    t.s_text(),
                ),
            ])
        })
        .collect()
}
