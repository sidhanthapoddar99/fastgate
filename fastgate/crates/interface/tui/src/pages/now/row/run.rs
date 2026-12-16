//! The detail of a running run: what it uses of what it was given, what its last runs took, and
//! who waits for it.

use super::wait::{NAME, block};
use crate::cx::Cx;
use crate::fmt;
use crate::model::runs::run_worked;
use crate::pages::now::say;
use crate::pages::which::{self, Which};
use crate::pages::{Detail, Room};
use crate::say::{fitting, list};
use crate::theme::Role;
use crate::widgets::bar::bar;
use crate::widgets::{label, told, wrapped};
use fastgate_status::outcome;
use fastgate_status::{CommandRun, Commands, QueueView, Running, TargetCost};
use ratatui::text::{Line, Span};

/// The longest bar. The text beside it says the numbers, so it takes its cells first.
const BAR: u16 = 40;
/// So many of its last runs say what is normal.
const LAST: usize = 5;

pub(in crate::pages::now) fn detail(cx: &Cx<'_>, r: &Running, room: Room) -> Detail {
    let which = Which {
        project: &r.project,
        worktree: &r.worktree.to_string_lossy(),
        started_ms: started_ms(cx, r),
        by: &r.started_by,
    };
    let facts = which::lines(cx, &which, (room.width, NAME));
    let mut lines = which::first(facts, live(cx, r, room), room.rows);
    let left = usize::from(room.rows).saturating_sub(lines.len());
    let of = super::history::target(&r.project, &r.target);
    lines.extend(super::history::lines(cx, &r.target, &of, room.width, left));
    lines.truncate(usize::from(room.rows));
    Detail {
        title: Line::raw("Details"),
        right: progress(cx, r),
        lines,
    }
}

/// What it does now: what holds the queue, what is wrong, what it uses, and whom it holds up.
fn live(cx: &Cx<'_>, r: &Running, room: Room) -> Vec<Line<'static>> {
    let Ok(q) = cx.queue() else {
        return Vec::new();
    };
    let mut lines = block(cx, q, room);
    lines.extend(trouble(cx, r, room));
    lines.extend(uses(cx, r, room.width));
    let said = [
        waited_for(cx, q, r),
        inside(cx, r),
        last_runs(cx, r),
        kind(cx, r),
    ];
    for (name, text) in said.into_iter().flatten() {
        lines.extend(told(cx.theme, name, &text, room.width, NAME));
    }
    lines
}

/// A line's name and its words, which wrap under it in a narrow detail.
type Said = Option<(&'static str, String)>;

/// What sets it apart from a full run, which needs no word.
fn kind(_: &Cx<'_>, r: &Running) -> Said {
    let mut said = Vec::new();
    if r.class == "edit" {
        said.push("a quick run of a few tests, which goes ahead of full runs".to_owned());
    }
    if r.priority != "normal" {
        said.push(format!("{} priority", r.priority));
    }
    (!said.is_empty()).then(|| ("Kind", said.join(", ")))
}

/// When it started, by the queue's clock. `None` while the queue cannot be read.
fn started_ms(cx: &Cx<'_>, r: &Running) -> Option<i64> {
    let q = cx.queue().ok()?;
    let at = q.clock.read_at_ms.saturating_sub(r.running_ms);
    Some(i64::try_from(at).unwrap_or(i64::MAX))
}

/// How far it is, `25s of ~58s`, or how far past its usual time, as the list's row says.
fn progress(cx: &Cx<'_>, r: &Running) -> Line<'static> {
    let t = cx.theme;
    let ran = say::rough(r.running_ms);
    let (role, text) = match r.usual_ms {
        Some(usual) if r.running_ms > usual => {
            let over = say::rough(r.running_ms - usual);
            let text = format!("! {ran}, {over} over the usual {}", say::rough(usual));
            (Role::Warn, text)
        }
        Some(usual) => (Role::Dim, format!("{ran} of {}", say::about(usual))),
        None => (Role::Dim, format!("running {ran}, no usual time yet")),
    };
    Line::from(t.span(role, text))
}

/// What needs a person: the process that started it is gone, or the queue's own note.
fn trouble(cx: &Cx<'_>, r: &Running, room: Room) -> Vec<Line<'static>> {
    let t = cx.theme;
    let mut lines = Vec::new();
    if !r.holder_alive {
        let long = "! The command that started it is gone, but it still holds its room. \
                    fastgate queue says what is left of it.";
        let short = "! The command that started it is gone. It still holds its room.";
        // A detail with rows to spare has the whole of it; a short one keeps a line for the rest.
        match room.rows >= 8 {
            true => lines.extend(wrapped(t, Role::Warn, long, room.width)),
            false => {
                let text = fitting(
                    &[long.to_owned(), short.to_owned()],
                    usize::from(room.width),
                );
                lines.push(Line::from(t.span(Role::Warn, text)));
            }
        }
    }
    if let Some(note) = &r.note {
        let text = format!("! {note}");
        lines.extend(
            wrapped(t, Role::Warn, &text, room.width)
                .into_iter()
                .take(2),
        );
    }
    lines
}

/// What it uses of the threads and the memory that it was given, as two bars of one length. In a
/// narrow detail the words wrap and each bar stands under them.
fn uses(cx: &Cx<'_>, r: &Running, width: u16) -> Vec<Line<'static>> {
    let t = cx.theme;
    let given = f64::from(r.threads);
    let threads = r.cpu_threads.map(|n| {
        let of = fmt::count(u64::from(r.threads), "thread", "threads");
        let text = format!("{} busy of the {of} it holds", fmt::threads(n));
        (n / given.max(1.0), text)
    });
    let memory = r.memory_now.map(|n| {
        let of = fmt::gib_of(n, r.memory).replace("of ", "of the ");
        (n as f64 / r.memory.max(1) as f64, format!("{of} it holds"))
    });
    let text = |used: &Option<(f64, String)>| {
        let unknown = "its use could not be measured";
        used.as_ref()
            .map_or(unknown.to_owned(), |(_, text)| text.clone())
    };
    let longest = [&threads, &memory].map(|used| fmt::cells(&text(used)));
    let taken = usize::from(NAME) + 2 + longest[0].max(longest[1]);
    let free = usize::from(width).saturating_sub(taken);
    let cells = u16::try_from(free).unwrap_or(BAR).min(BAR);
    let under = cells < SHORTEST;
    let mut lines = Vec::new();
    for (name, used) in [("Threads", threads), ("Memory", memory)] {
        let role = if used.is_some() {
            Role::Text
        } else {
            Role::Dim
        };
        let share = used.as_ref().map(|(share, _)| *share);
        if under {
            let cells = width.saturating_sub(NAME).min(BAR);
            lines.extend(told(t, name, &text(&used), width, NAME));
            lines.push(label(t, "", NAME, bar(t, share, cells)));
            continue;
        }
        let mut value = bar(t, share, cells);
        value.push(Span::raw("  "));
        value.push(t.span(role, text(&used)));
        lines.push(label(t, name, NAME, value));
    }
    lines
}

/// A bar shorter than this says too little beside its words, so it goes under them.
const SHORTEST: u16 = 8;

/// The waiting runs that could start if this one gave back what it holds.
fn waited_for(cx: &Cx<'_>, q: &QueueView, r: &Running) -> Said {
    let waits = q.waiting.iter().filter(|w| w.holding.contains(&r.run));
    let names: Vec<String> = waits.map(|w| say::waiting(cx, w)).collect();
    (!names.is_empty()).then(|| ("Holds up", list(&names)))
}

/// The same target's last runs that passed: when each began and what it took after its wait in
/// line, the newest first.
fn before(c: &Commands, r: &Running) -> Vec<(i64, u64)> {
    let same = |run: &&CommandRun| run.project == r.project && run.filter.is_none();
    let time = |run: &CommandRun| {
        if run.command == r.target {
            let took = run_worked(run).filter(|_| run.result == outcome::PASSED)?;
            return Some((run.started_ms, took));
        }
        let passed = |t: &&TargetCost| t.target == r.target && t.status == outcome::PASSED;
        Some((run.started_ms, run.targets.iter().find(passed)?.wall_ms))
    };
    c.runs
        .iter()
        .filter(same)
        .filter_map(time)
        .take(LAST)
        .collect()
}

/// What is normal for it, in one line.
fn last_runs(cx: &Cx<'_>, r: &Running) -> Said {
    let runs = before(cx.commands().ok()?, r);
    let (newest, _) = runs.first()?;
    let when = cx.facts.time.when(*newest);
    let times = runs.iter().map(|(_, ms)| *ms);
    let (low, high) = (times.clone().min()?, times.max()?);
    let (low, high) = (say::rough(low), say::rough(high));
    let text = match runs.len() {
        1 => format!("one passed, in {low}, at {when}"),
        n if low == high => format!("{n} passed, each in {low}, the newest at {when}"),
        n => format!("{n} passed, in {low} to {high}, the newest at {when}"),
    };
    Some(("Last runs", text))
}

/// A run inside another run's room takes none of its own.
fn inside(cx: &Cx<'_>, r: &Running) -> Said {
    let parent = r.parent_project.as_ref().filter(|_| !r.charged)?;
    let name = cx.facts.names.project(parent);
    let text = format!("a run of {name}, so it takes no room of its own");
    Some(("Part of", text))
}
