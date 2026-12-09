//! Now: what runs against its usual time, what waits and why, and the newest results.

use crate::app::App;
use crate::fmt::{self, UNKNOWN};
use crate::widgets::{self, bar, card, cell};
use fastgate_base::format;
use fastgate_status::{Running, Waiting};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Cell, Row};

pub(super) fn rows(app: &App) -> usize {
    super::queue::rows(app)
}

pub(super) fn draw(f: &mut Frame, area: Rect, app: &App) {
    let Some(s) = &app.status else { return };
    let t = &app.theme;
    let [top, runs, results] = Layout::vertical([
        Constraint::Length(4),
        Constraint::Min(6),
        Constraint::Length(8),
    ])
    .areas(area);
    let inner = card(f, top, "Machine", t);
    widgets::text(f, inner, summary(app));
    let clock = fmt::clock_note(s.queue.read().map(|q| &q.clock), app.now_ms);
    let inner = card(f, runs, &format!("Running and waiting{clock}"), t);
    if widgets::part(f, inner, &s.queue, t).is_some() {
        table(f, inner, app);
    }
    let inner = card(f, results, "Newest results", t);
    if let Some(h) = widgets::part(f, inner, &s.history, t) {
        let lines = h
            .runs
            .iter()
            .filter(|r| app.shows(&r.project))
            .take(inner.height as usize)
            .map(|r| super::history::result_line(r, app))
            .collect();
        widgets::text(f, inner, lines);
    }
}

/// The machine and fastgate's share in two lines.
fn summary(app: &App) -> Vec<Line<'static>> {
    let Some(s) = &app.status else {
        return Vec::new();
    };
    let t = &app.theme;
    let machine = match s.machine.read() {
        Some(m) => {
            let cpu = m
                .busy_threads
                .and_then(|b| fmt::pct(b, f64::from(m.threads)));
            let used = m.memory_total.saturating_sub(m.memory_available);
            let mem = fmt::pct(used as f64, m.memory_total as f64);
            let mut spans = vec![Span::styled("CPU ", t.s_dim())];
            spans.extend(bar(t, cpu, 14));
            spans.push(Span::styled(
                format!(" {:>4}   memory ", fmt::known(cpu, |p| format!("{p:.0}%"))),
                t.s_dim(),
            ));
            spans.extend(bar(t, mem, 14));
            spans.push(Span::styled(
                format!(
                    " {} of {}",
                    format::bytes(used),
                    format::bytes(m.memory_total)
                ),
                t.s_dim(),
            ));
            Line::from(spans)
        }
        None => Line::styled(
            format!("machine {UNKNOWN}: {}", s.machine.why().unwrap_or("")),
            t.s_faint(),
        ),
    };
    let share = match s.share.read() {
        Some(sh) => {
            let mut spans = vec![
                Span::styled("fastgate ", t.s_dim()),
                Span::styled(
                    format!(
                        "{} · CPU {} · memory {}",
                        fmt::count(sh.runs, "run"),
                        share_value(sh.cpu_threads, sh.cpu_threads_measured, |v| {
                            format!("{} threads", fmt::threads(v))
                        }),
                        share_value(sh.memory, sh.memory_measured, format::bytes),
                    ),
                    t.s_text(),
                ),
            ];
            spans.extend(warnings(s, sh.unreadable_leases, t));
            Line::from(spans)
        }
        None => Line::styled(
            format!(
                "fastgate's share {UNKNOWN}: {}",
                s.share.why().unwrap_or("")
            ),
            t.s_faint(),
        ),
    };
    vec![machine, share]
}

/// What makes the share doubtful: stale leases, whose process has ended but which still hold their
/// grant, and leases the queue could not read.
fn warnings(
    s: &fastgate_status::Status,
    unreadable: u32,
    t: &crate::theme::Theme,
) -> Vec<Span<'static>> {
    let stale = s
        .queue
        .read()
        .map_or(0, |q| q.running.iter().filter(|r| !r.holder_alive).count());
    let mut spans = Vec::new();
    if stale > 0 {
        let n = u32::try_from(stale).unwrap_or(u32::MAX);
        spans.push(Span::styled(
            format!(" · {}", fmt::count(n, "stale lease")),
            t.s(t.warn()),
        ));
    }
    if unreadable > 0 {
        spans.push(Span::styled(
            format!(" · {}", fmt::count(unreadable, "unreadable lease")),
            t.s(t.warn()),
        ));
    }
    spans
}

/// A share's total, or the measured floor marked as such while a run is unmeasured.
/// A floor of nothing says nothing, so it is left out.
pub(super) fn share_value<T: Copy + PartialEq + Default>(
    whole: Option<T>,
    measured: T,
    show: fn(T) -> String,
) -> String {
    match whole {
        Some(value) => show(value),
        None if measured == T::default() => UNKNOWN.to_owned(),
        None => format!("{UNKNOWN} (≥ {})", show(measured)),
    }
}

fn table(f: &mut Frame, area: Rect, app: &App) {
    let t = &app.theme;
    let (running, waiting) = super::queue::lists(app);
    if running.is_empty() && waiting.is_empty() {
        widgets::text(
            f,
            area,
            vec![Line::styled("nothing runs or waits", t.s_dim())],
        );
        return;
    }
    let mut rows: Vec<Row> = running.iter().map(|r| running_row(r, app)).collect();
    rows.extend(waiting.iter().map(|w| waiting_row(w, app)));
    let details = super::queue::detail(app);
    let (table, below) = super::queue::split(area, &details);
    widgets::table(
        f,
        table,
        &[
            "",
            "project",
            "worktree",
            "target",
            "vs usual",
            "time / usual",
        ],
        &[
            Constraint::Length(7),
            Constraint::Max(28),
            Constraint::Max(16),
            Constraint::Max(16),
            Constraint::Length(12),
            Constraint::Length(17),
        ],
        rows,
        Some(app.selected()),
        t,
    );
    widgets::text(f, below, details);
}

/// A run against its usual time.
fn running_row(r: &Running, app: &App) -> Row<'static> {
    let t = &app.theme;
    let pct = r
        .usual_ms
        .and_then(|u| fmt::pct(r.running_ms as f64, u as f64));
    let usual = fmt::known(r.usual_ms, format::duration);
    // With no usual time there is nothing to compare against, so the bar is left out.
    let against = match pct {
        Some(_) => Line::from(bar(t, pct, 10)),
        None => Line::default(),
    };
    Row::new(vec![
        super::queue::run_mark(r, t),
        Cell::from(r.project.clone()),
        Cell::from(fmt::folder(&r.worktree)),
        Cell::from(r.target.clone()),
        Cell::from(against),
        cell(format!("{} / {usual}", format::duration(r.running_ms)), t),
    ])
}

/// A waiting run and what it waits for.
fn waiting_row(w: &Waiting, app: &App) -> Row<'static> {
    let t = &app.theme;
    let kind = format!("for {}", w.kind.as_deref().unwrap_or("its turn"));
    Row::new(vec![
        Cell::from(Span::styled("○ wait", t.s(t.warn()))),
        Cell::from(w.project.clone()),
        Cell::from(fmt::folder(&w.worktree)),
        Cell::from(w.target.clone()),
        Cell::from(Span::styled(kind, t.s(t.warn()))),
        Cell::from(Span::styled(format::duration(w.waited_ms), t.s_dim())),
    ])
}

#[cfg(test)]
mod tests {
    use super::share_value;

    #[test]
    fn a_share_shows_its_measured_floor_only_when_the_floor_holds_something() {
        let show = |v: f64| format!("{v:.1}");
        assert_eq!(share_value(Some(2.0), 1.0, show), "2.0");
        assert_eq!(share_value(None, 7.6, show), "unknown (≥ 7.6)");
        assert_eq!(share_value(None, 0.0, show), "unknown");
    }
}
