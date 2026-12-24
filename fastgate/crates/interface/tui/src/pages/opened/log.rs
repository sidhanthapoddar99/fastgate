//! The log of the selected target: as many of its lines as there is room for, with a sign at
//! each line that names a failure and at the match in view.

mod marks;

use super::fault;
use crate::app::log::{Log, LogState, MOST};
use crate::app::opened::{BEFORE, Opened, What};
use crate::cx::Cx;
use crate::fmt;
use crate::pages::Room;
use crate::theme::Role;
use crate::widgets::{broken, wrapped};
use marks::Marks;
use ratatui::text::{Line, Span};
use std::borrow::Cow;

/// Two columns for the signs, and one before the text.
const SIGNS: u16 = 3;

/// What stands in the area of the log, and how many lines of the log that is.
pub(super) struct View {
    pub(super) lines: Vec<Line<'static>>,
    pub(super) shown: usize,
}

pub(super) fn view(cx: &Cx<'_>, opened: &Opened, room: Room) -> View {
    let rows = usize::from(room.rows);
    let said = |mut lines: Vec<Line<'static>>| {
        lines.truncate(rows);
        View { lines, shown: rows }
    };
    let t = cx.theme;
    match &opened.log {
        LogState::Reading { .. } => said(vec![Line::from(t.span(Role::Dim, "  reading…"))]),
        LogState::Missing(why) => said(missing(cx, why, room.width)),
        LogState::Read(log) if log.lines() == 0 => {
            said(vec![Line::from(t.span(Role::Dim, "  This log is empty."))])
        }
        LogState::Read(log) => read(cx, opened, log, room),
    }
}

/// Why there is no log. The system's words for a missing file are not a person's.
fn missing(cx: &Cx<'_>, why: &str, width: u16) -> Vec<Line<'static>> {
    let why = cx.facts.names.path(why);
    let gone = why.contains("os error 2)") || why.contains("entity not found");
    let text = match gone {
        true => format!("This log is no longer on disk. {why}"),
        false => why,
    };
    let lines = wrapped(cx.theme, Role::Text, &text, width.saturating_sub(2));
    lines
        .into_iter()
        .map(|mut line| {
            line.spans.insert(0, Span::raw("  "));
            line
        })
        .collect()
}

/// How wide the numbers of the lines are. None when only the end of the log was read, because
/// they would be wrong, and none in a narrow window.
fn numbers(log: &Log, width: u16) -> u16 {
    if width < 118 || log.end_of().is_some() {
        return 0;
    }
    let widest = fmt::cells(&fmt::number(log.lines() as u64));
    u16::try_from(widest).unwrap_or(0).max(5) + 1
}

fn read(cx: &Cx<'_>, opened: &Opened, log: &Log, room: Room) -> View {
    let rows = usize::from(room.rows);
    let numbers = numbers(log, room.width);
    let width = room.width.saturating_sub(numbers + SIGNS);
    let marks = Marks::of(cx, opened);
    let top = opened.top.min(log.lines());
    let aim = aim(opened, log, &marks, top);
    let mut view = View {
        lines: Vec::new(),
        shown: 0,
    };
    for at in top..log.lines() {
        let left = rows - view.lines.len();
        if left == 0 {
            break;
        }
        // Long lines above the failure are cut, so that they cannot push it out of sight.
        let most = match aim {
            Some(aim) if at < aim => (rows / 3 / (aim - top)).clamp(1, left),
            _ => left,
        };
        let whole = log.line(at);
        let failed = marks.failed(whole);
        let line = match opened.hit == Some(at) || aim == Some(at) {
            true => around(whole, marks.place(whole), width, most),
            false => Cow::Borrowed(whole),
        };
        let line = line.as_ref();
        let pieces = pieces(line, width, most);
        let mut from = 0;
        for (n, piece) in pieces.iter().enumerate() {
            let mut row = gutter(cx, opened, at, numbers, failed, n == 0);
            row.extend(marks.spans(line, from, piece, opened.hit == Some(at)));
            from += piece.chars().count();
            view.lines.push(row);
        }
        view.shown += 1;
    }
    view
}

/// The first line of the last screen. Lines can wrap, so it counts back from the end until the
/// room is full.
pub(super) fn last_top(log: &Log, room: Room) -> usize {
    let rows = usize::from(room.rows);
    let width = room.width.saturating_sub(numbers(log, room.width) + SIGNS);
    let mut left = rows;
    for at in (0..log.lines()).rev() {
        let taken = pieces(log.line(at), width, rows).len();
        if taken > left {
            // A last line that fills the screen alone still shows.
            return (at + 1).min(log.lines() - 1);
        }
        left -= taken;
    }
    0
}

/// The line that the view went to: the match, else the first failure just under the top.
fn aim(opened: &Opened, log: &Log, marks: &Marks, top: usize) -> Option<usize> {
    let near = top..(top + BEFORE + 1).min(log.lines());
    let hit = opened.hit.filter(|hit| near.contains(hit));
    hit.or_else(|| near.clone().find(|at| marks.failed(log.line(*at))))
}

/// The line, or its part around the place when that stands past what fits.
fn around(line: &str, place: Option<usize>, width: u16, most: usize) -> Cow<'_, str> {
    let fits = usize::from(width) * most;
    let before = usize::from(width) / 3;
    let Some(place) = place.filter(|place| place + before > fits) else {
        return Cow::Borrowed(line);
    };
    let from = line.char_indices().nth(place.saturating_sub(before));
    Cow::Owned(format!("…{}", &line[from.map_or(0, |(at, _)| at)..]))
}

/// The line in at most `most` pieces of `width`, the last one marked when there is more.
fn pieces(line: &str, width: u16, most: usize) -> Vec<String> {
    let width = width.max(1);
    // A line can be as long as the log. Only what can show is looked at.
    let reach = usize::from(width) * most + 1;
    let end = line
        .char_indices()
        .nth(reach)
        .map_or(line.len(), |(at, _)| at);
    let mut pieces = broken(&line[..end], width);
    if pieces.len() > most {
        pieces.truncate(most);
        if let Some(last) = pieces.last_mut() {
            *last = fmt::fit(&format!("{last}…"), usize::from(width));
        }
    }
    pieces
}

/// The number of the line and its signs. A line that goes on has neither.
fn gutter(
    cx: &Cx<'_>,
    opened: &Opened,
    at: usize,
    numbers: u16,
    failed: bool,
    first: bool,
) -> Line<'static> {
    let t = cx.theme;
    let mut line = Line::default();
    if numbers > 0 {
        let number = match first {
            true => fmt::number(at as u64 + 1),
            false => String::new(),
        };
        let width = usize::from(numbers) - 1;
        line.push_span(t.span(Role::Dim, format!("{number:>width$} ")));
    }
    let here = first && opened.hit == Some(at);
    line.push_span(t.span(Role::Accent, if here { "▸" } else { " " }));
    line.push_span(t.span(Role::Bad, if first && failed { "✗" } else { " " }));
    line.push_span(Span::raw(" "));
    line
}

/// Whose log it is, which failure is in view, and which of its lines are.
pub(super) fn head(cx: &Cx<'_>, opened: &Opened, shown: usize) -> (Line<'static>, Line<'static>) {
    let t = cx.theme;
    let targets = opened.targets();
    let target = targets.get(opened.target).map(|t| t.name);
    // A target that a script kept from running has the log of that script.
    let script = target.and_then(|target| {
        let What::Run(run) = &opened.what else {
            return None;
        };
        let own = run.failures.iter().find(|f| f.target == target)?;
        fault::script(run, own)
    });
    // Its lines are of the script, so none of them can name the target's own failure.
    let unnamed_here = script.is_none() && opened.unnamed();
    let name = match (target, script) {
        (None, _) => "No log".into(),
        (Some(target), None) => format!("Log of {target}"),
        (Some(target), Some(script)) => format!("Log of {}, which {target} needs", script.name),
    };
    let mut left = Line::from(Span::styled(name, t.bold()));
    let Some(log) = opened.log.read() else {
        return (left, Line::default());
    };
    let failures = opened.failures().len();
    if let Some(at) = opened.failure.filter(|_| failures > 0) {
        if failures > 1 {
            let text = format!(", failure {} of {failures}", at + 1);
            left.push_span(t.span(Role::Dim, text));
        }
        if unnamed_here {
            left.push_span(t.span(Role::Dim, format!("   {}", unnamed(cx, opened, log))));
        }
    }
    let (from, to) = (opened.top + 1, (opened.top + shown).min(log.lines()));
    let lines = fmt::number(log.lines() as u64);
    let place = match log.end_of() {
        Some(whole) => {
            let end = fmt::disk(MOST as u64);
            format!("the last {end} of {}", fmt::disk(whole))
        }
        None if log.lines() == 0 => String::new(),
        None if from == 1 && to == log.lines() => fmt::count(to as u64, "line", "lines"),
        None => format!(
            "lines {} to {} of {lines}",
            fmt::number(from as u64),
            fmt::number(to as u64)
        ),
    };
    (left, Line::from(t.span(Role::Dim, place)))
}

/// That the failure is not in what was read, and for a log that was not read in full where the
/// rest of it is.
fn unnamed(cx: &Cx<'_>, opened: &Opened, log: &Log) -> String {
    if log.end_of().is_none() {
        return "no line of it names this failure".into();
    }
    let path = opened.log_path().unwrap_or_default();
    let path = cx.facts.names.path(&path.to_string_lossy());
    format!("the failure is not in this part of {path}")
}
