//! The cells of a running row: how far it is against its usual time, and what it uses.

use super::{clock, names};
use crate::cx::{Cx, Width};
use crate::fmt;
use crate::pages::now::live::{self, Left};
use crate::pages::now::say;
use crate::run::SPINNER;
use crate::say::fitting;
use crate::theme::{Role, Theme};
use crate::widgets::bar::against;
use crate::widgets::dash;
use fastgate_status::{QueueView, Running};
use ratatui::text::{Line, Span};

pub(in crate::pages::now) fn cells(
    cx: &Cx<'_>,
    r: &Running,
    all: &[&Running],
    widths: &[u16],
) -> Vec<Line<'static>> {
    let t = cx.theme;
    let Ok(q) = cx.queue() else {
        return Vec::new();
    };
    let gone = live::gone(q, cx.now_ms);
    let cells = |at: usize| usize::from(widths.get(at).copied().unwrap_or(0));
    let mut row = vec![state(t, q, r)];
    row.extend(names(
        cx,
        (&r.project, &r.target),
        &r.worktree,
        &r.started_by,
        widths,
    ));
    row.push(progress(
        t,
        r,
        all,
        gone,
        widths.get(row.len()).copied().unwrap_or(0),
    ));
    row.push(Line::from(left(t, r, gone, cells(row.len()))));
    if cx.page == Width::Wide {
        row.push(threads(t, r));
        row.push(memory(t, r));
        row.push(clock(cx, q.clock.read_at_ms.saturating_sub(r.running_ms)));
    }
    row
}

/// How long it has left of its usual time, in words.
pub(in crate::pages) fn how_far(cx: &Cx<'_>, r: &Running, room: usize) -> String {
    let gone = cx.queue().map_or(0, |q| live::gone(q, cx.now_ms));
    let usual = say::rough(r.usual_ms.unwrap_or(0));
    match live::left(r, gone) {
        Left::For(ms) => {
            let left = format!("{} left", say::about(ms));
            fitting(&[format!("{left}, usually {usual}"), left], room)
        }
        Left::Over(ms) => {
            let over = format!("{} over", say::rough(ms));
            fitting(&[format!("{over} its usual {usual}"), over], room)
        }
        Left::Unknown => "no usual time yet".to_owned(),
    }
}

fn state(t: &Theme, q: &QueueView, r: &Running) -> Line<'static> {
    if !r.holder_alive {
        return Line::from(t.span(Role::Warn, "! stuck"));
    }
    // It turns once per reading of the queue, so a sign that stands still says that the reading is
    // old.
    let turn = q.clock.read_at_ms / q.clock.every_ms.max(1) % SPINNER.len() as u64;
    let sign = SPINNER[usize::try_from(turn).unwrap_or(0)];
    // The box says that these run, so the sign alone is enough.
    Line::from(t.span(Role::Info, sign))
}

/// The bar, and the time so far of the usual time. Every bar of the table has the same length.
fn progress(t: &Theme, r: &Running, all: &[&Running], gone: u64, width: u16) -> Line<'static> {
    let times = |r: &Running| {
        let usual = r.usual_ms.filter(|u| *u > 0)?;
        let ran = r.running_ms.saturating_add(gone);
        Some(format!("{} of ~{}", say::rough(ran), say::rough(usual)))
    };
    // The room of a usual text, so the bars keep their length while the times grow.
    let longest = all.iter().filter_map(|r| times(r)).map(|s| fmt::cells(&s));
    let text = longest.max().unwrap_or(0).max(17);
    let between = if width < 30 { 1 } else { 2 };
    let cells = usize::from(width).saturating_sub(text + between);
    let bar = u16::try_from(cells).unwrap_or(0);
    let ran = r.running_ms.saturating_add(gone);
    let Some(said) = times(r) else {
        return no_usual(t, ran, cells, between, usize::from(width));
    };
    let shown = match (live::left(r, gone), r.usual_ms) {
        // Not a second over: not past the end of the bar yet.
        (Left::For(_), Some(usual)) => ran.min(usual),
        _ => ran,
    };
    let mut line = Line::from(against(t, shown, r.usual_ms, bar));
    line.push_span(Span::raw(" ".repeat(between)));
    line.push_span(t.span(Role::Text, said));
    line
}

/// No bar: there is nothing to measure against.
fn no_usual(t: &Theme, ran: u64, bar: usize, between: usize, width: usize) -> Line<'static> {
    let said = "no usual time yet";
    if bar >= said.len() {
        return Line::from(vec![
            t.span(Role::Dim, format!("{said:<bar$}")),
            Span::raw(" ".repeat(between)),
            t.span(Role::Text, say::rough(ran)),
        ]);
    }
    let ran = say::rough(ran);
    let said = fitting(
        &[format!(", {said}"), ", no usual time".into()],
        width.saturating_sub(ran.len()),
    );
    Line::from(vec![t.span(Role::Text, ran), t.span(Role::Dim, said)])
}

/// The cells the time left of a run takes at most, so a small screen gives the rest to progress.
pub(in crate::pages::now) fn left_cells(cx: &Cx<'_>, r: &Running) -> usize {
    let gone = cx.queue().map_or(0, |q| live::gone(q, cx.now_ms));
    left(cx.theme, r, gone, usize::MAX).width()
}

fn left(t: &Theme, r: &Running, gone: u64, room: usize) -> Span<'static> {
    match live::left(r, gone) {
        Left::For(ms) => t.span(Role::Text, say::about(ms)),
        Left::Over(ms) => t.span(Role::Warn, say::over(ms, room)),
        Left::Unknown => dash(t),
    }
}

/// The threads that work now of those that it is allowed, which can be more than all of them: its
/// tests can start programs of their own.
fn threads(t: &Theme, r: &Running) -> Line<'static> {
    Line::from(match r.cpu_threads {
        None => t.span(Role::Dim, format!("{} allowed", r.threads)),
        Some(n) => t.span(Role::Text, format!("{} of {}", fmt::threads(n), r.threads)),
    })
}

fn memory(t: &Theme, r: &Running) -> Line<'static> {
    Line::from(match r.memory_now {
        None => t.span(Role::Dim, fmt::UNKNOWN),
        Some(n) => t.span(Role::Text, fmt::gib_of(n, r.memory)),
    })
}
