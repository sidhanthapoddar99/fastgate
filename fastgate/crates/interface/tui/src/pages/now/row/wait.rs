//! The detail of a waiting run: why it waits, who holds what it needs, when it may start, and the
//! command that says everything.

use super::ended;
use crate::cx::Cx;
use crate::fmt;
use crate::pages::now::live::{self, Left, Starts};
use crate::pages::now::say;
use crate::pages::{Detail, Room};
use crate::say::{fitting, starter};
use crate::theme::Role;
use crate::widgets::{label, told_in, wrapped};
use fastgate_base::version::older_run;
use fastgate_status::wait::for_what;
use fastgate_status::{QueueView, Running, Waiting};
use ratatui::text::Line;
use std::cmp::Reverse;

/// The names of the lines stand in this many columns.
pub(super) const NAME: u16 = 13;

pub(in crate::pages::now) fn command(w: &Waiting) -> String {
    format!("fastgate queue why {}", w.run)
}

pub(in crate::pages::now) fn detail(cx: &Cx<'_>, w: &Waiting, room: Room) -> Detail {
    let t = cx.theme;
    let Ok(q) = cx.queue() else {
        return Detail::default();
    };
    let rows = usize::from(room.rows);
    let mut lines = block(cx, q, room);
    let budget_free = w
        .memory_detail
        .as_ref()
        .filter(|_| w.kind.as_deref() == Some("memory"))
        .map(|d| q.budget.memory.saturating_sub(d.total()));
    if let Some(detail) = &w.memory_detail {
        let why = detail.sentence(budget_free);
        lines.extend(told_in(t, ("Why", &why), (room.width, NAME), 1));
    } else if w.kind.is_some() {
        let why = say::reason(cx, q, &w.why);
        let most = if rows > 3 { 3 } else { 1 };
        lines.extend(told_in(t, ("Why", &why), (room.width, NAME), most));
    }
    // The start and the command stand under it.
    let starts = starts(q, w, live::gone(q, cx.now_ms));
    let most = match rows {
        0..=8 => 1,
        9..=10 => 2,
        _ => 3,
    };
    let starts = told_in(t, ("Starts", &starts), (room.width, NAME), most);
    let copied = ended::copied(cx, "Full reason", command(w), room);
    let free = rows
        .saturating_sub(lines.len() + starts.len() + copied.len())
        .max(1);
    if let Some(detail) = &w.memory_detail {
        let limit = lines.len() + free;
        for line in detail.panel(budget_free) {
            if lines.len() >= limit {
                break;
            }
            lines.extend(told_in(
                t,
                ("", &line),
                (room.width, 0),
                limit - lines.len(),
            ));
        }
    } else {
        lines.extend(holders(cx, q, w, free, room.width));
    }
    lines.extend(starts);
    lines.extend(copied);
    let left = rows.saturating_sub(lines.len());
    // A narrowed run does not say its filter while it waits, and runs of the whole target would
    // promise the wrong time.
    if w.class != "edit" {
        let of = super::history::target((&w.project, None), &w.target);
        lines.extend(super::history::lines(cx, &w.target, &of, room.width, left).lines);
    }
    lines.truncate(rows);
    let by = starter::by(&w.started_by).map(|by| format!("started {by}"));
    let older = older_run(w.fastgate.as_deref(), &cx.doc.fastgate);
    let by = by.into_iter().chain(older).collect::<Vec<_>>().join(", ");
    if !by.is_empty() {
        let by = wrapped(t, Role::Dim, &by, room.width).into_iter();
        let free = rows.saturating_sub(lines.len());
        lines.splice(0..0, by.take(free));
    }
    let what = format!("{} {}", say::waiting(cx, w), standing(w));
    lines.splice(0..0, crate::widgets::details::lead(t, &what, room.width));
    lines.truncate(rows);
    let right = Line::from(t.span(Role::Dim, format!("○ {}", place_word(w))));
    Detail::details(right, lines)
}

/// Its place in a word or two, for the box's edge.
fn place_word(w: &Waiting) -> String {
    match (w.place, w.kind.as_deref()) {
        (_, None) => "next".into(),
        (0, Some("stalled")) => "stalled".into(),
        (0, _) => "held back".into(),
        (1, _) => "first in line".into(),
        (n, _) => format!("number {n} in line"),
    }
}

fn standing(w: &Waiting) -> String {
    match (w.place, w.kind.as_deref()) {
        (_, None) => "starts next".into(),
        (0, Some("stalled")) => "has stopped asking".into(),
        (0, _) => "is held back".into(),
        (1, _) => "is first in line".into(),
        (n, _) => format!("is number {n} in line"),
    }
}

/// What stops every start, over everything else that is said of the row.
pub(super) fn block(cx: &Cx<'_>, q: &QueueView, room: Room) -> Vec<Line<'static>> {
    let Some(why) = &q.memory_start_block else {
        return Vec::new();
    };
    let why = say::reason(cx, q, why);
    let texts = [
        format!("! No run can start now: {why}"),
        format!("! No start now: {why}"),
    ];
    // The short form where it fits a line, else the long one in whole lines, because the reason
    // is what a person needs to act on.
    let room_cells = usize::from(room.width);
    let text = match fmt::cells(&texts[1]) <= room_cells {
        true => fitting(&texts, room_cells),
        false => texts[0].clone(),
    };
    crate::widgets::wrapped(cx.theme, Role::Warn, &text, room.width)
}

fn held_by<'a>(q: &'a QueueView, w: &'a Waiting) -> impl Iterator<Item = &'a Running> {
    q.running.iter().filter(|r| w.holding.contains(&r.run))
}

/// The runs that hold what it needs, the largest first, in at most `most` rows. With one row,
/// only the amount that it waits for has room.
/// The runs that hold what this one waits for, each on one line, or on two in a narrow detail:
/// the name, then what it holds and when it ends.
fn holders(cx: &Cx<'_>, q: &QueueView, w: &Waiting, free: usize, width: u16) -> Vec<Line<'static>> {
    let fits = |lines: &[Line<'_>]| lines.iter().all(|line| line.width() <= usize::from(width));
    let one = holders_in(cx, q, w, free, Form::One);
    if fits(&one) {
        return one;
    }
    // Without the project the title already names, before a holder takes two rows.
    let short = holders_in(cx, q, w, free, Form::Short);
    match fits(&short) || free < 2 {
        true => short,
        false => holders_in(cx, q, w, (free / 2).max(1), Form::Two),
    }
}

/// How a holder is told.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Form {
    /// Its whole name and what it holds on one line.
    One,
    /// The same, its project left out where it is the waiting run's own.
    Short,
    /// Its name on one line and what it holds on the next.
    Two,
}

fn holders_in(
    cx: &Cx<'_>,
    q: &QueueView,
    w: &Waiting,
    most: usize,
    form: Form,
) -> Vec<Line<'static>> {
    let two = form == Form::Two;
    let t = cx.theme;
    let memory = w.kind.as_deref().and_then(for_what) == Some("for memory");
    let mut runs: Vec<&Running> = held_by(q, w).collect();
    runs.sort_by_key(|r| Reverse(if memory { r.memory } else { r.threads.into() }));
    let more = runs.len().saturating_sub(most);
    runs.truncate(most);
    let name = |r: &Running| match form == Form::Short && r.project == w.project {
        true => format!(
            "{}{}",
            r.target,
            cx.facts.names.within(&r.worktree.to_string_lossy())
        ),
        false => say::running(cx, r),
    };
    let names: Vec<String> = runs.iter().map(|r| name(r)).collect();
    let longest = names.iter().map(|n| fmt::cells(n)).max().unwrap_or(0);
    let rows = runs.iter().zip(names).enumerate();
    rows.flat_map(|(at, (r, name))| {
        let pad = " ".repeat(longest - fmt::cells(&name));
        let threads = fmt::count(r.threads.into(), "thread", "threads");
        // One holder, or a narrow detail: only what this run waits for.
        let holds = match (most == 1 || two, memory) {
            (true, true) => fmt::gib(r.memory),
            (true, false) => threads,
            _ => format!("{:<20}", format!("{threads}, {}", fmt::gib(r.memory))),
        };
        let (role, ends) = ends(r, live::gone(q, cx.now_ms));
        let more = match more > 0 && at + 1 == most {
            true => Some(t.span(Role::Dim, format!(", and {more} more"))),
            false => None,
        };
        let head = if at == 0 { "Held by" } else { "" };
        if two {
            let name = label(t, head, NAME, vec![t.span(Role::Text, name)]);
            let mut value = vec![
                t.span(Role::Text, format!("{}  ", holds.trim_end())),
                t.span(role, ends),
            ];
            value.extend(more);
            return vec![name, label(t, "", NAME, value)];
        }
        let mut value = vec![
            t.span(Role::Text, format!("{name}{pad}  {holds}  ")),
            t.span(role, ends),
        ];
        value.extend(more);
        vec![label(t, head, NAME, value)]
    })
    .collect()
}

fn ends(r: &Running, gone: u64) -> (Role, String) {
    match live::left(r, gone) {
        Left::For(ms) => (Role::Text, format!("{} left", say::about(ms))),
        Left::Over(_) => (Role::Warn, "over its usual time".into()),
        Left::Unknown if !r.holder_alive => (Role::Warn, "stuck".into()),
        Left::Unknown => (Role::Dim, "no usual time".into()),
    }
}

/// When it may start, or why nobody knows.
pub(in crate::pages::now) fn starts(q: &QueueView, w: &Waiting, gone: u64) -> String {
    let mut holders = held_by(q, w).peekable();
    let why = match live::starts(w, gone) {
        Starts::Now => return "at its next look at the queue".into(),
        Starts::Soon => {
            return "at any moment: what runs before it is past its usual time".into();
        }
        Starts::In(ms) => {
            let ms = say::about(ms);
            return format!("in {ms} at the earliest, by the usual times of what runs now");
        }
        Starts::Unknown if !matches!(w.kind.as_deref(), Some("threads" | "memory" | "floor")) => {
            "the queue cannot time this kind of wait"
        }
        Starts::Unknown if holders.peek().is_none() => {
            return match w.kind.as_deref() {
                Some("threads") => "when enough threads are available".into(),
                _ => "when enough memory is available".into(),
            };
        }
        Starts::Unknown if holders.any(|r| r.usual_ms.is_none()) => {
            "a run that holds it has no usual time yet"
        }
        Starts::Unknown => "the end of these runs may not free enough",
    };
    format!("nobody knows: {why}")
}

#[test]
fn a_memory_wait_without_a_holder_does_not_predict_the_end_of_other_runs() {
    let fastgate_status::Part::Read(mut q) = crate::testing::story().queue else {
        panic!("the story has its queue");
    };
    q.running.clear();
    let first = &mut q.waiting[0];
    first.kind = Some("floor".into());
    first.estimate_ms = None;
    first.holding.clear();
    let text = starts(&q, &q.waiting[0], 0);
    assert!(text.contains("when enough memory is available"), "{text}");
    assert!(!text.contains("these runs"), "{text}");
}
