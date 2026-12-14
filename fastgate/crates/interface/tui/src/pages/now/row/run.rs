//! The detail of a running run: what it uses of what it was given, what its last runs took, and
//! who waits for it.

use super::wait::{NAME, block};
use crate::cx::Cx;
use crate::fmt;
use crate::model::runs::run_worked;
use crate::pages::now::say;
use crate::pages::{Detail, Room};
use crate::say::{fitting, list, starter};
use crate::theme::Role;
use crate::widgets::bar::bar;
use crate::widgets::{label, wrapped};
use fastgate_status::{CommandRun, Commands, QueueView, Running, TargetCost};
use ratatui::text::{Line, Span};

/// The longest bar. The text beside it says the numbers, so it takes its cells first.
const BAR: u16 = 40;
/// So many of its last runs say what is normal.
const LAST: usize = 5;

pub(in crate::pages::now) fn detail(cx: &Cx<'_>, r: &Running, room: Room) -> Detail {
    let title = say::running(cx, r);
    let mut lines = Vec::new();
    if let Ok(q) = cx.queue() {
        lines = block(cx, q, room);
        lines.extend(trouble(cx, r, room));
        lines.extend(uses(cx, r, room.width));
        lines.extend(waited_for(cx, q, r));
        lines.extend(inside(cx, r));
        lines.extend(last_runs(cx, r));
        lines.extend(kind(cx, r));
    }
    lines.truncate(usize::from(room.rows));
    Detail::new(cx, title, started(cx, r), lines)
}

/// What sets it apart from a full run, which needs no word.
fn kind(cx: &Cx<'_>, r: &Running) -> Option<Line<'static>> {
    let t = cx.theme;
    let mut said = Vec::new();
    if r.class == "edit" {
        said.push("a quick run of a few tests, which goes ahead of full runs".to_owned());
    }
    if r.priority != "normal" {
        said.push(format!("{} priority", r.priority));
    }
    let text = t.span(Role::Text, said.join(", "));
    (!said.is_empty()).then(|| label(t, "Kind", NAME, vec![text]))
}

fn started(cx: &Cx<'_>, r: &Running) -> String {
    let Ok(q) = cx.queue() else {
        return String::new();
    };
    let at = q.clock.read_at_ms.saturating_sub(r.running_ms);
    let at = i64::try_from(at).unwrap_or(i64::MAX);
    let at = cx.facts.time.when(at);
    match starter::by(&r.started_by) {
        Some(by) => format!("started {at} {by}"),
        None => format!("started {at}"),
    }
}

/// What needs a person: the process that started it is gone, or the queue's own note.
fn trouble(cx: &Cx<'_>, r: &Running, room: Room) -> Vec<Line<'static>> {
    let t = cx.theme;
    let mut lines = Vec::new();
    if !r.holder_alive {
        let long = "! The command that started it is gone, but it still holds its room. \
                    fastgate queue says what is left of it.";
        let short = "! The command that started it is gone. It still holds its room.";
        let room = usize::from(room.width);
        let text = fitting(&[long.to_owned(), short.to_owned()], room);
        lines.push(Line::from(t.span(Role::Warn, text)));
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

/// What it uses of the threads and the memory that it was given, as two bars of one length.
fn uses(cx: &Cx<'_>, r: &Running, width: u16) -> [Line<'static>; 2] {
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
    [("Threads", threads), ("Memory", memory)].map(|(name, used)| {
        let role = if used.is_some() {
            Role::Text
        } else {
            Role::Dim
        };
        let mut value = bar(t, used.as_ref().map(|(share, _)| *share), cells);
        value.push(Span::raw("  "));
        value.push(t.span(role, text(&used)));
        label(t, name, NAME, value)
    })
}

/// The waiting runs that could start if this one gave back what it holds.
fn waited_for(cx: &Cx<'_>, q: &QueueView, r: &Running) -> Option<Line<'static>> {
    let t = cx.theme;
    let waits = q.waiting.iter().filter(|w| w.holding.contains(&r.run));
    let names: Vec<String> = waits.map(|w| say::waiting(cx, w)).collect();
    let text = t.span(Role::Text, list(&names));
    (!names.is_empty()).then(|| label(t, "Holds up", NAME, vec![text]))
}

/// The same target's last runs that passed: when each began and what it took after its wait in
/// line, the newest first.
fn before(c: &Commands, r: &Running) -> Vec<(i64, u64)> {
    let same = |run: &&CommandRun| run.project == r.project && run.filter.is_none();
    let time = |run: &CommandRun| {
        if run.command == r.target {
            let took = run_worked(run).filter(|_| run.result == "passed")?;
            return Some((run.started_ms, took));
        }
        let passed = |t: &&TargetCost| t.target == r.target && t.status == "passed";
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
fn last_runs(cx: &Cx<'_>, r: &Running) -> Option<Line<'static>> {
    let t = cx.theme;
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
    Some(label(t, "Last runs", NAME, vec![t.span(Role::Text, text)]))
}

/// A run inside another run's room takes none of its own.
fn inside(cx: &Cx<'_>, r: &Running) -> Option<Line<'static>> {
    let t = cx.theme;
    let parent = r.parent_project.as_ref().filter(|_| !r.charged)?;
    let name = cx.facts.names.project(parent);
    let text = format!("a run of {name}, so it takes no room of its own");
    Some(label(t, "Part of", NAME, vec![t.span(Role::Text, text)]))
}
