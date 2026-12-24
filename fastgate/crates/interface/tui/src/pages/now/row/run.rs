//! The detail of a running run: what it uses of what it was given, what its last runs took, and
//! who waits for it.

use super::share;
use super::wait::{NAME, block};
use crate::cx::Cx;
use crate::fmt;
use crate::model::runs::run_worked;
use crate::pages::now::{live, say};
use crate::pages::ran;
use crate::pages::said::Said;
use crate::pages::which::{self, Which};
use crate::pages::{Detail, Room};
use crate::say::{fitting, list};
use crate::theme::Role;
use crate::widgets::bar::bar;
use crate::widgets::{label, told, told_in, wrapped};
use fastgate_base::progress::{State, Target, runs_long};
use fastgate_diag::room::ROOM;
use fastgate_status::outcome;
use fastgate_status::{CommandRun, Commands, QueueView, Running, TargetCost};
use ratatui::text::{Line, Span};

/// The longest bar. The text beside it says the numbers, so it takes its cells first.
const BAR: u16 = 40;
/// So many of its last runs say what is normal.
const LAST: usize = 5;

pub(in crate::pages::now) fn detail(cx: &Cx<'_>, r: &Running, room: Room) -> Detail {
    let which = Which {
        run_id: None,
        project: &r.project,
        worktree: &r.worktree.to_string_lossy(),
        started_ms: started_ms(cx, r),
        by: &r.started_by,
        fastgate: r.fastgate.as_deref(),
    };
    let facts = which::lines(cx, &which, (room.width, NAME));
    let mut said = Said::default();
    let now = doing(cx, r, room);
    match several(r) {
        // What each target does is what a person opens it for, so it gives way last.
        Some(targets) if !room.scrolls() => {
            said.add(targets_first(cx, targets, (facts, now), room));
        }
        _ => {
            said.add(facts.others(now).rows(room.rows.into()));
            if let Some(targets) = lined(r, room) {
                said.join(ran::doing(cx, targets, cx.now_ms, (room.width, NAME)));
            }
        }
    }
    let left = usize::from(room.rows).saturating_sub(said.lines.len());
    let names = several(r).map(names_of);
    let last = match &names {
        Some(names) => {
            let of = super::history::same((&r.project, r.filter.as_deref()), names);
            super::history::lines(cx, "the same targets", &of, room.width, left)
        }
        None => {
            let of = super::history::target((&r.project, r.filter.as_deref()), &r.target);
            let name = match &r.filter {
                Some(_) => format!("{} with its filter", r.target),
                None => r.target.clone(),
            };
            super::history::lines(cx, &name, &of, room.width, left)
        }
    };
    said.join(last);
    said.lines.truncate(usize::from(room.rows));
    Detail::said(progress(cx, r), said)
}

/// The targets of a run of more than one that says what each of them does.
fn several(r: &Running) -> Option<&[Target]> {
    r.targets.as_deref().filter(|targets| targets.len() > 1)
}

/// The targets that have a line each below what the run does as a whole. A box with few rows keeps
/// them for the rest when there is only one.
fn lined(r: &Running, room: Room) -> Option<&[Target]> {
    let targets = r.targets.as_deref().filter(|targets| !targets.is_empty());
    targets.filter(|targets| targets.len() > 1 || room.scrolls())
}

fn names_of(targets: &[Target]) -> Vec<&str> {
    let mut names: Vec<&str> = targets.iter().map(|t| t.name.as_str()).collect();
    names.sort_unstable();
    names
}

/// A box with few rows: what the run uses and as many targets as fit, what needs a look first,
/// and before them as many of the other facts as are left.
fn targets_first(
    cx: &Cx<'_>,
    targets: &[Target],
    (facts, now): (which::Facts, Vec<Line<'static>>),
    room: Room,
) -> Vec<Line<'static>> {
    let listed = ran::doing(cx, targets, cx.now_ms, (room.width, NAME)).lines;
    // Without the empty line and the heading that set them apart in a box that scrolls.
    let mut lines: Vec<_> = listed.into_iter().skip(2).collect();
    let rows = usize::from(room.rows);
    let used = now.len().min(rows / 3);
    lines.truncate(rows.saturating_sub(used));
    let now = now.into_iter().take(used).collect();
    let facts = facts.others(now).rows(rows - lines.len());
    facts.into_iter().chain(lines).collect()
}

/// What it does now: what holds the queue, what is wrong, what it uses, and whom it holds up.
fn doing(cx: &Cx<'_>, r: &Running, room: Room) -> Vec<Line<'static>> {
    let Ok(q) = cx.queue() else {
        return Vec::new();
    };
    let mut lines = block(cx, q, room);
    lines.extend(trouble(cx, r, room));
    lines.extend(uses(cx, q, r, room));
    let said = [
        asked(r),
        does(r, room),
        late(cx, r, room),
        waits(r),
        waited_for(cx, q, r),
        inside(cx, r),
        last_runs(cx, r),
        kind(r),
    ];
    for (name, text) in said.into_iter().flatten() {
        lines.extend(told(cx.theme, name, &text, room.width, NAME));
    }
    lines
}

/// The filter of a narrowed run, which is held against runs with the same one alone.
fn asked(r: &Running) -> Fact {
    let filter = r.filter.as_ref()?;
    let text = match (r.usual_ms, live::is_several(r)) {
        (None, false) => format!("{filter}, whose usual time is not known yet"),
        _ => filter.clone(),
    };
    Some(("Asked for", text))
}

/// What the only target of the run does now, where it has no line of its own that says it, or that
/// nothing says it of several.
fn does(r: &Running, room: Room) -> Fact {
    if live::is_untold(r) {
        let text = "not told by the fastgate of this run, or on this system";
        return Some(("Targets", text.to_owned()));
    }
    let [target] = r.targets.as_deref().filter(|_| !room.scrolls())? else {
        return None;
    };
    let text = match target.state {
        State::Building => "building, or its first test has not ended yet",
        State::Running => "running its tests",
        _ => return None,
    };
    Some(("Does", text.to_owned()))
}

/// What of its targets has gone on longest far over its usual time, where no line of a target says
/// it.
fn late(cx: &Cx<'_>, r: &Running, room: Room) -> Fact {
    let targets = r.targets.as_deref().filter(|_| lined(r, room).is_none())?;
    Some(("Runs long", runs_long(targets, cx.now_ms, fmt::took)?))
}

/// The targets that wait for room to start a command, and what the machine lacks.
fn waits(r: &Running) -> Fact {
    let targets = r.targets.iter().flatten();
    let said = targets.filter_map(|t| Some((t.name.as_str(), t.waits.as_ref()?)));
    let (names, whys): (Vec<_>, Vec<_>) = said.unzip();
    let text = format!("{} for {ROOM}: {}", list(&names), whys.last()?);
    Some(("Waits", text))
}

/// A line's name and its words, which wrap under it in a narrow detail.
type Fact = Option<(&'static str, String)>;

/// What sets it apart from a full run, which needs no word.
fn kind(r: &Running) -> Fact {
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
        // The usual time is kept for one target at a time.
        None if live::is_several(r) => (Role::Dim, format!("running {ran}")),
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

/// The cores that it uses now against its share, what that share is, and the memory it uses of
/// what it holds. The two bars have one length. In a narrow detail the words wrap and each bar
/// stands under them.
fn uses(cx: &Cx<'_>, q: &QueueView, r: &Running, room: Room) -> Vec<Line<'static>> {
    let (t, width) = (cx.theme, room.width);
    let given = f64::from(r.threads);
    let cores = r.cpu_threads.map(|n| {
        let text = format!("{} busy now", fmt::threads(n));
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
    let longest = [&cores, &memory].map(|used| fmt::cells(&text(used)));
    let taken = usize::from(NAME) + 2 + longest[0].max(longest[1]);
    let free = usize::from(width).saturating_sub(taken);
    let cells = u16::try_from(free).unwrap_or(BAR).min(BAR);
    let under = cells < SHORTEST;
    let mut lines = Vec::new();
    for (name, used) in [("Cores", cores), ("Memory", memory)] {
        if name == "Memory" {
            let most = share_rows(room);
            let says = share::says(q, r);
            lines.extend(told_in(t, ("Share", &says), (width, NAME), most));
        }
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

/// The lines that the words of the share may take: a box with few rows keeps them for the rest.
fn share_rows(room: Room) -> usize {
    match room.rows {
        _ if room.scrolls() => usize::MAX,
        0..12 => 1,
        _ => 4,
    }
}

/// A bar shorter than this says too little beside its words, so it goes under them.
const SHORTEST: u16 = 8;

/// The waiting runs that could start if this one gave back what it holds.
fn waited_for(cx: &Cx<'_>, q: &QueueView, r: &Running) -> Fact {
    let waits = q.waiting.iter().filter(|w| w.holding.contains(&r.run));
    let names: Vec<String> = waits.map(|w| say::waiting(cx, w)).collect();
    (!names.is_empty()).then(|| ("Holds up", list(&names)))
}

/// The same target's last runs that passed, under the same filter if it has one: when each began and what it took after its wait in
/// line, the newest first.
fn before(c: &Commands, r: &Running) -> Vec<(i64, u64)> {
    let same = |run: &&CommandRun| run.project == r.project && run.filter == r.filter;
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
fn last_runs(cx: &Cx<'_>, r: &Running) -> Fact {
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
fn inside(cx: &Cx<'_>, r: &Running) -> Fact {
    let parent = r.parent_project.as_ref().filter(|_| !r.charged)?;
    let name = cx.facts.names.project(parent);
    let text = format!("a run of {name}, so it takes no room of its own");
    Some(("Part of", text))
}
