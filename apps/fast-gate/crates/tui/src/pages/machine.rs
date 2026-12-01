//! Machine: CPU and memory now and over the last minutes, pressure, swap, the reserve and the
//! floor, and fast-gate's share per project.

use crate::app::App;
use crate::fmt::{self, UNKNOWN};
use crate::widgets::{self, bar, card, pair, spark, tail};
use fast_gate_status::{Machine, Status};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::text::{Line, Span};

pub fn draw(f: &mut Frame, area: Rect, app: &App) {
    let Some(s) = &app.status else { return };
    let t = &app.theme;
    let [top, bottom] = Layout::vertical([Constraint::Length(11), Constraint::Min(4)]).areas(area);
    let [now, charts] =
        Layout::horizontal([Constraint::Percentage(50), Constraint::Percentage(50)]).areas(top);
    let inner = card(f, now, "Now", t);
    if let Some(m) = widgets::part(f, inner, &s.machine, t) {
        widgets::text(f, inner, machine_lines(m, s, app));
    }
    let inner = card(f, charts, "The last minutes", t);
    widgets::text(f, inner, chart_lines(s, inner.width as usize, app));
    let inner = card(f, bottom, "fast-gate's share, per project", t);
    if let Some(share) = widgets::part(f, inner, &s.share, t) {
        let mut lines: Vec<Line> = share
            .projects
            .iter()
            .filter(|p| app.shows(&p.project))
            .map(|p| {
                Line::from(vec![
                    Span::styled(format!("{:<24}", fmt::fit(&p.project, 23)), t.s_text()),
                    Span::styled(
                        format!(
                            "{} · granted {} threads and {} · using {} threads and {}",
                            fmt::count(p.runs, "run"),
                            p.threads_granted,
                            fmt::bytes(p.memory_granted),
                            fmt::known(p.cpu_threads, fmt::threads),
                            fmt::known(p.memory, fmt::bytes)
                        ),
                        t.s_dim(),
                    ),
                ])
            })
            .collect();
        if lines.is_empty() {
            lines.push(Line::styled("no fast-gate run holds a lease", t.s_dim()));
        }
        if share.unmeasured > 0 {
            lines.push(Line::styled(
                format!(
                    "{} could not be measured, so totals are unknown; the measured part is a floor",
                    fmt::count(share.unmeasured, "run")
                ),
                t.s(t.warn()),
            ));
        }
        widgets::text(f, inner, lines);
    }
}

fn machine_lines(m: &Machine, s: &Status, app: &App) -> Vec<Line<'static>> {
    let t = &app.theme;
    let cpu = m
        .busy_threads
        .and_then(|b| fmt::pct(b, f64::from(m.threads)));
    let used = m.memory_total.saturating_sub(m.memory_available);
    let mem = fmt::pct(used as f64, m.memory_total as f64);
    let busy = format!(
        " {} of {} threads",
        fmt::known(m.busy_threads, fmt::threads),
        m.threads
    );
    let free = format!(" {} free", fmt::bytes(m.memory_available));
    let mut lines = vec![
        meter("CPU", cpu, busy, app),
        meter("memory", mem, free, app),
    ];
    lines.extend(facts(m, app));
    if let Some(q) = s.queue.read() {
        let b = &q.budget;
        let kept = format!(
            "{} thr, {} · floor {}",
            b.reserve_threads,
            fmt::bytes(b.reserve_memory),
            fmt::bytes(b.floor)
        );
        lines.push(pair("kept free", kept, t));
    }
    lines.extend(m.notes.iter().map(|n| Line::styled(n.clone(), t.s_faint())));
    lines
}

/// A label, a bar and what it means.
fn meter(label: &str, pct: Option<f64>, says: String, app: &App) -> Line<'static> {
    let t = &app.theme;
    let mut spans = vec![Span::styled(format!("{label:<14}"), t.s_dim())];
    spans.extend(bar(t, pct, 12));
    spans.push(Span::styled(says, t.s_text()));
    Line::from(spans)
}

/// Load, swap and pressure; a number the kernel does not give reads unknown.
fn facts(m: &Machine, app: &App) -> Vec<Line<'static>> {
    let t = &app.theme;
    let p = &m.pressure;
    let psi = |v: Option<f64>| fmt::known(v, |v| format!("{v:.1}%"));
    let swap = match (m.swap_total, m.swap_free) {
        (Some(0), _) => "none".into(),
        (Some(total), Some(free)) => format!(
            "{} of {} used",
            fmt::bytes(total - free.min(total)),
            fmt::bytes(total)
        ),
        _ => UNKNOWN.into(),
    };
    let cpu_io = format!(
        "cpu {} · io {} (full {})",
        psi(p.cpu_some10),
        psi(p.io_some10),
        psi(p.io_full10)
    );
    let memory = format!(
        "{} some · {} full",
        psi(p.memory_some10),
        psi(p.memory_full10)
    );
    vec![
        pair("load", format!("{:.2}", m.load1), t),
        pair("swap", swap, t),
        pair("pressure", cpu_io, t),
        pair("mem pressure", memory, t),
    ]
}

/// Sparklines of the machine and fast-gate over the points the document carries.
fn chart_lines(s: &Status, width: usize, app: &App) -> Vec<Line<'static>> {
    let t = &app.theme;
    let cells = width.saturating_sub(16).max(1);
    let points = tail(&s.recent, cells);
    let (threads, total) = s.machine.read().map_or((0.0, 0.0), |m| {
        (f64::from(m.threads), m.memory_total as f64)
    });
    let used = |avail: Option<u64>| avail.map(|a| (total - a as f64).max(0.0));
    let series: [(&str, Vec<Option<f64>>, f64); 4] = [
        (
            "CPU busy",
            points.iter().map(|p| p.busy_threads).collect(),
            threads,
        ),
        (
            "memory used",
            points.iter().map(|p| used(p.memory_available)).collect(),
            total,
        ),
        (
            "fast-gate CPU",
            points.iter().map(|p| p.fast_gate_cpu).collect(),
            threads,
        ),
        (
            "fast-gate mem",
            points
                .iter()
                .map(|p| p.fast_gate_memory.map(|m| m as f64))
                .collect(),
            total,
        ),
    ];
    let mut lines = Vec::new();
    for (label, values, top) in series {
        lines.push(Line::from(vec![
            Span::styled(format!("{label:<15}"), t.s_dim()),
            Span::styled(spark(&values, top), t.s_accent()),
        ]));
        lines.push(Line::default());
    }
    let span = points.first().map(|p| fmt::ago(p.at_ms, s.at_ms));
    lines.push(Line::styled(
        format!(
            "{} points, the oldest {}; each one is a look",
            points.len(),
            span.unwrap_or_else(|| "now".into())
        ),
        t.s_faint(),
    ));
    lines
}
