//! Live queue: each lease with its grant and use, each ticket with its ask, place and reason.

use crate::app::App;
use crate::fmt::{self, UNKNOWN};
use crate::theme::Theme;
use crate::widgets::{self, card, cell};
use fastgate_base::format;
use fastgate_status::{QueueView, Running, Waiting};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Cell, Row};

/// The runs and the waiting runs the filter keeps, in the order both pages list them.
pub(super) fn lists(app: &App) -> (Vec<&Running>, Vec<&Waiting>) {
    let Some(q) = app.status.as_ref().and_then(|s| s.queue.read()) else {
        return (Vec::new(), Vec::new());
    };
    (
        q.running.iter().filter(|r| app.shows(&r.project)).collect(),
        q.waiting.iter().filter(|w| app.shows(&w.project)).collect(),
    )
}

pub(super) fn rows(app: &App) -> usize {
    let (running, waiting) = lists(app);
    running.len() + waiting.len()
}

/// Details about the selected row, which the table has no room for: a waiting run's whole
/// reason, or a run's ID, process and folder.
pub(super) fn detail(app: &App) -> Vec<Line<'static>> {
    let t = &app.theme;
    let (running, waiting) = lists(app);
    let at = app.selected();
    if let Some(r) = running.get(at) {
        let priority = if r.class == "speculative" {
            "lowest"
        } else {
            r.priority.as_str()
        };
        let mut first = format!(
            "run {} · pid {} · {} at {priority} priority",
            r.run, r.pid, r.class
        );
        if !r.holder_alive {
            first.push_str(" · the process that asked for it has ended");
        }
        if r.claim {
            first.push_str(" · a claim: the run it is part of counts its use");
        }
        if let Some(parent) = &r.parent_project {
            first.push_str(&format!(" · inside {parent}'s run"));
        }
        let second = match &r.note {
            Some(note) => format!("{} · {note}", r.worktree.display()),
            None => r.worktree.display().to_string(),
        };
        return vec![
            Line::styled(first, t.s_dim()),
            Line::styled(second, t.s_faint()),
        ];
    }
    let Some(w) = waiting.get(at.saturating_sub(running.len())) else {
        return Vec::new();
    };
    waiting_detail(w, t)
}

fn waiting_detail(w: &Waiting, t: &Theme) -> Vec<Line<'static>> {
    let eta = w
        .estimate_ms
        .map(|e| format!("; about {} more", format::duration(e)))
        .unwrap_or_default();
    let class = if w.class == "speculative" {
        " · speculative"
    } else {
        ""
    };
    let expected = w.expected_ms.map_or_else(String::new, |ms| {
        format!(" · expected {}", format::duration(ms))
    });
    let mut lines = vec![
        Line::styled(format!("waits: {}{eta}{expected}", w.why), t.s(t.warn())),
        Line::styled(
            format!("run {}{class} · {}", w.run, w.worktree.display()),
            t.s_faint(),
        ),
    ];
    let context = w.queue_context();
    if !context.is_empty() {
        lines.push(Line::styled(context, t.s_faint()));
    }
    lines
}

/// The table area and, below it, room for [`detail`].
pub(super) fn split(area: Rect, details: &[Line<'_>]) -> (Rect, Rect) {
    let [table, _, detail] = Layout::vertical([
        Constraint::Min(3),
        Constraint::Length(1),
        Constraint::Length(if details.len() > 2 { 3 } else { 2 }),
    ])
    .areas(area);
    (table, detail)
}

pub(super) fn draw(f: &mut Frame, area: Rect, app: &App) {
    let Some(s) = &app.status else { return };
    let t = &app.theme;
    let clock = fmt::clock_note(s.queue.read().map(|q| &q.clock), app.now_ms);
    let inner = card(f, area, &format!("Queue{clock}"), t);
    let Some(q) = widgets::part(f, inner, &s.queue, t) else {
        return;
    };
    let [head, body] = Layout::vertical([Constraint::Length(4), Constraint::Min(0)]).areas(inner);
    widgets::text(f, head, budget(q, app));
    let (running, waiting) = lists(app);
    if running.is_empty() && waiting.is_empty() {
        widgets::text(
            f,
            body,
            vec![Line::styled("nothing runs or waits", t.s_dim())],
        );
        return;
    }
    let mut rows: Vec<Row> = running.iter().map(|r| running_row(r, app)).collect();
    rows.extend(waiting.iter().map(|w| waiting_row(w, app)));
    let details = detail(app);
    let (table, below) = split(body, &details);
    widgets::table(
        f,
        table,
        &[
            "",
            "project",
            "target",
            "grant / ask",
            "use now",
            "time",
            "waits for",
        ],
        &[
            Constraint::Length(7),
            Constraint::Max(24),
            Constraint::Max(11),
            Constraint::Length(19),
            Constraint::Length(17),
            Constraint::Length(6),
            Constraint::Length(9),
        ],
        rows,
        Some(app.selected()),
        t,
    );
    widgets::text(f, below, details);
}

fn running_row(r: &Running, app: &App) -> Row<'static> {
    let t = &app.theme;
    let using = match (r.cpu_threads, r.memory_now) {
        (None, None) => UNKNOWN.to_owned(),
        (cpu, memory) => format!(
            "{} thr · {}",
            fmt::known(cpu, fmt::threads),
            fmt::known(memory, format::bytes)
        ),
    };
    Row::new(vec![
        run_mark(r, t),
        Cell::from(r.project.clone()),
        Cell::from(r.target.clone()),
        Cell::from(format!("{} thr · {}", r.threads, format::bytes(r.memory))),
        cell(using, t),
        Cell::from(format::duration(r.running_ms)),
        Cell::from(""),
    ])
}

/// A running row's mark: green while the process that holds its lease lives. Once that process
/// has ended the lease is stale but still holds its grant, so it is marked as a warning. A claim,
/// such as on a run's outputs, is part of a run and holds nothing of its own, so it is dim.
/// Speculative runs are also dim so they can be recognized as background work at a glance.
pub(super) fn run_mark(r: &Running, t: &Theme) -> Cell<'static> {
    if !r.holder_alive {
        Cell::from(Span::styled("◌ stale", t.s(t.warn())))
    } else if r.claim {
        Cell::from(Span::styled("◇ claim", t.s_dim()))
    } else if r.class == "speculative" {
        Cell::from(Span::styled("◇ spec", t.s_dim()))
    } else {
        Cell::from(Span::styled("● run", t.s(t.ok())))
    }
}

fn waiting_row(w: &Waiting, app: &App) -> Row<'static> {
    let t = &app.theme;
    let threads = if w.threads_min == w.threads_max {
        w.threads_min.to_string()
    } else {
        format!("{}-{}", w.threads_min, w.threads_max)
    };
    Row::new(vec![
        wait_mark(w, t),
        Cell::from(w.project.clone()),
        Cell::from(w.target.clone()),
        Cell::from(format!("{threads} thr · {}", format::bytes(w.memory))),
        Cell::from(""),
        Cell::from(format::duration(w.waited_ms)),
        Cell::from(Span::styled(
            w.kind.clone().unwrap_or_else(|| "its turn".into()),
            t.s(t.warn()),
        )),
    ])
}

fn wait_mark(w: &Waiting, t: &Theme) -> Cell<'static> {
    if w.class == "speculative" {
        return Cell::from(Span::styled("○ spec", t.s_dim()));
    }
    let place = if w.place > 0 {
        format!("○ {}.", w.place)
    } else {
        "○ –".into()
    };
    Cell::from(Span::styled(place, t.s(t.warn())))
}

/// The budget, the reserve, the floor and what is held.
fn budget(q: &QueueView, app: &App) -> Vec<Line<'static>> {
    let t = &app.theme;
    let b = &q.budget;
    // As admission counts them: a run inside a live parent's grant is held by that grant.
    let charged = || q.running.iter().filter(|r| r.charged);
    let granted: u32 = charged().map(|r| r.threads).sum();
    let memory: u64 = charged().map(|r| r.memory).sum();
    let claims = q.running.len() - q.runs();
    let claimed = match claims {
        0 => String::new(),
        n => format!(
            " and {}",
            fmt::count(u32::try_from(n).unwrap_or(u32::MAX), "claim")
        ),
    };
    let mut lines = vec![
        Line::from(vec![
            Span::styled("budget  ", t.s_dim()),
            Span::styled(
                format!(
                    "{granted} of {} threads and {} of {} granted · {} running{claimed} · {} waiting",
                    b.threads,
                    format::bytes(memory),
                    format::bytes(b.memory),
                    q.runs(),
                    q.waiting.len()
                ),
                t.s_text(),
            ),
        ]),
        Line::from(vec![
            Span::styled("reserve ", t.s_dim()),
            Span::styled(
                format!(
                    "{} threads and {} kept free · floor {} · edit lane {} threads and {} · {}",
                    b.reserve_threads,
                    format::bytes(b.reserve_memory),
                    format::bytes(b.floor),
                    b.lane_threads,
                    format::bytes(b.lane_memory),
                    q.containment
                ),
                t.s_dim(),
            ),
        ]),
    ];
    let mut notes: Vec<String> = q
        .held_projects
        .iter()
        .map(|p| format!("project {p} is held"))
        .collect();
    notes.extend(q.held_runs.iter().map(|r| format!("run {r} is held")));
    notes.extend(
        q.damaged
            .iter()
            .map(|d| format!("run {} cannot be read: {}", d.run, d.why)),
    );
    notes.extend(q.memory_start_block.clone());
    if !notes.is_empty() {
        lines.push(Line::styled(notes.join(" · "), t.s(t.warn())));
    }
    lines
}

#[cfg(test)]
mod tests {
    use crate::pages::Page;
    use crate::tests::{app, fixture, screen};
    use fastgate_status::Part;

    #[test]
    fn speculative_jobs_have_their_own_mark_in_the_live_queue() {
        let mut status = fixture();
        let Part::Read(queue) = &mut status.queue else {
            panic!("the fixture's queue is read");
        };
        queue.running[0].class = "speculative".into();
        queue.waiting[0].class = "speculative".into();
        let mut view = app(status);
        view.page = Page::Queue;
        let drawn = screen(&view, 132, 40);
        for label in ["◇ spec", "○ spec", "speculative"] {
            assert!(drawn.contains(label), "{drawn}");
        }
    }

    #[test]
    fn a_waiting_row_shows_plan_order_holds_and_the_expected_work() {
        let mut status = fixture();
        let Part::Read(queue) = &mut status.queue else {
            panic!("the fixture's queue is read");
        };
        queue.running.clear();
        queue.waiting[0].ahead = vec!["first".into()];
        queue.waiting[0].holding = vec!["active".into()];
        queue.waiting[0].expected_ms = Some(1_400);
        let mut view = app(status);
        view.page = Page::Queue;
        let drawn = screen(&view, 132, 40);
        for expected in [
            "ahead in plan first",
            "related grants active",
            "expected 1.4s",
        ] {
            assert!(drawn.contains(expected), "{drawn}");
        }
    }
}
