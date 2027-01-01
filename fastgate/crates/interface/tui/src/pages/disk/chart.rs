//! What was written on each of the last days: by the selected row, by fastgate and to the whole disk.

use super::life::{self, Took};
use super::rows::{Row, What};
use crate::cx::Cx;
use crate::fmt;
use crate::model::sum::Sum;
use crate::model::totals::{Range, Totals, Window, covered, days, grouped};
use crate::pages::Side;
use crate::theme::Role;
use crate::widgets::filled;
use fastgate_base::written::Shown;
use fastgate_status::TargetDay;
use ratatui::text::{Line, Span};

/// So many days have a line.
const DAYS: usize = 7;
const THIN: &str = "━";
/// Under so many cells the bars say too little to be drawn.
const FEWEST: u16 = 6;

/// One line per day. The disk is left out when a part of fastgate's writes went to another one.
pub(super) fn each_day(cx: &Cx<'_>, row: &Row, width: u16) -> Vec<Line<'static>> {
    let disk = cx.disks().ok().and_then(|d| life::shared(d).ok());
    let took: [Option<Took>; DAYS] =
        std::array::from_fn(|at| disk.and_then(|v| life::took(v, &cx.facts.time, one(back(at)))));
    let all = each(cx, None);
    let most = (0..DAYS).map(|at| {
        let took = took[at].map_or(0, |t| t.bytes);
        took.max(all[at].written.known)
    });
    let top = most.max().unwrap_or(0);

    let day = Part::of(dim(cx, "Day"), |at| day(cx, back(at), took[at]));
    let own = match row.bytes {
        Some(_) => of_row(cx, &row.what),
        None => Vec::new(),
    };
    let ours = Part::of(dim(cx, "fastgate"), |at| {
        ours(cx, &all[at].written, back(at))
    });
    let wholes = ["Whole disk", "Disk"].map(|head| {
        let part = || Part::of(dim(cx, head), |at| whole(cx, took[at]));
        disk.map(|_| part())
    });
    let room = width.saturating_sub(day.width);
    let set = Set::fitting(room, &own, &ours, &wholes);
    let chart = set.chart(room);
    let head = legend(cx, disk.is_some());
    let mut lines = vec![set.line(&day, None, (head, chart))];
    lines.extend((0..DAYS).map(|at| {
        let bar = stacked(cx, all[at].written.known, took[at], top, chart);
        set.line(&day, Some(at), (bar, chart))
    }));
    lines
}

/// What the row wrote to the SSD and to RAM on each day, and what reuse saved it.
fn of_row(cx: &Cx<'_>, what: &What) -> Vec<Part> {
    let own = each(cx, Some(what));
    let shown = own.map(|sums| sums.bytes.shown(fmt::disk));
    let part = |head, text: fn(&Shown) -> &String| {
        Part::of(dim(cx, head), |at| match counted(cx, back(at)) {
            true => super::cell(cx, text(&shown[at]).clone()),
            false => dim(cx, "—"),
        })
    };
    vec![
        part("SSD", |shown| &shown.ssd),
        part("RAM", |shown| &shown.ram),
        part("Reused", |shown| &shown.reused),
        part("Cached", |shown| &shown.cached),
    ]
}

/// A column of numbers: its head and a cell for each day, as wide as the widest of them.
struct Part {
    head: Line<'static>,
    cells: Vec<Line<'static>>,
    width: u16,
}

impl Part {
    fn of(head: Line<'static>, cell: impl Fn(usize) -> Line<'static>) -> Self {
        let cells: Vec<Line<'static>> = (0..DAYS).map(cell).collect();
        let widest = cells.iter().chain([&head]).map(Line::width).max();
        Self {
            width: u16::try_from(widest.unwrap_or(0)).unwrap_or(u16::MAX),
            head,
            cells,
        }
    }

    /// The cell of a day, or the head.
    fn text(&self, at: Option<usize>) -> Line<'static> {
        at.map_or(&self.head, |at| &self.cells[at]).clone()
    }
}

/// The columns beside the day.
struct Set<'a> {
    numbers: Vec<&'a Part>,
    /// The bars stand before it, and are there when fastgate's numbers are.
    whole: Option<&'a Part>,
    bars: bool,
}

impl<'a> Set<'a> {
    /// The most columns whose numbers fit whole in `room`. The bars give way first, then the long
    /// head of the disk's numbers. Of a row's own numbers and those it is held against, its own
    /// stay longer.
    fn fitting(room: u16, own: &'a [Part], ours: &'a Part, wholes: &'a [Option<Part>; 2]) -> Self {
        let set = |own: Vec<&'a Part>, beside: bool, whole: Option<&'a Part>| Set {
            numbers: own.into_iter().chain(beside.then_some(ours)).collect(),
            whole,
            bars: beside,
        };
        let without = |gone: &[usize]| {
            let kept = own.iter().enumerate();
            let kept = kept.filter(|(at, _)| !gone.contains(at));
            kept.map(|(_, part)| part).collect::<Vec<_>>()
        };
        let whole = wholes.iter().map(Option::as_ref);
        let mut sets: Vec<Set<'a>> = whole.map(|whole| set(without(&[]), true, whole)).collect();
        match own.is_empty() {
            true => sets.push(set(Vec::new(), true, None)),
            // Without the reused bytes, then without the share too.
            false => {
                sets.extend([&[][..], &[2], &[2, 3]].map(|gone| set(without(gone), false, None)))
            }
        }
        let fits = sets.iter().position(|set| set.width() <= room);
        sets.swap_remove(fits.unwrap_or(sets.len() - 1))
    }

    fn width(&self) -> u16 {
        let parts = self.numbers.iter().copied().chain(self.whole);
        parts.map(|part| 2 + part.width).sum()
    }

    /// The line of a day, or the heads, with the bar in its cells.
    fn line(
        &self,
        day: &Part,
        at: Option<usize>,
        (bar, chart): (Line<'static>, u16),
    ) -> Line<'static> {
        let mut line = filled(day.text(at), day.width, Side::Left);
        for part in &self.numbers {
            push(&mut line, part.text(at), part.width, Side::Right);
        }
        push(&mut line, bar, chart, Side::Left);
        if let Some(whole) = self.whole {
            push(&mut line, whole.text(at), whole.width, Side::Right);
        }
        line
    }

    /// The cells of the bars in what the numbers leave of `room`.
    fn chart(&self, room: u16) -> u16 {
        let left = room.saturating_sub(self.width() + 2);
        if self.bars && left >= FEWEST { left } else { 0 }
    }
}

/// A cell after two spaces. One of no width is none.
fn push(line: &mut Line<'static>, cell: Line<'static>, width: u16, side: Side) {
    if width > 0 {
        line.push_span(Span::raw("  "));
        line.spans.extend(filled(cell, width, side).spans);
    }
}

/// The days before today of a line, the oldest line first.
fn back(at: usize) -> u32 {
    (DAYS - 1 - at) as u32
}

fn one(age: u32) -> Window {
    Window { from: age, to: age }
}

/// The sums of the runs on each day: all of them, or those that `row` counts.
fn each(cx: &Cx<'_>, row: Option<&What>) -> [Totals; DAYS] {
    let week = Range::Week.window();
    let open = cx.scope.project();
    let counts = |d: &&TargetDay| row.is_none_or(|row| row.counts(open, d) == Some(true));
    let by = cx.commands().ok();
    let by = by.map(|c| grouped(days(c, None, week).filter(counts), |d| d.age));
    let on = |at| by.as_ref()?.get(&back(at)).copied();
    std::array::from_fn(|at| on(at).unwrap_or_default())
}

/// fastgate's part thick, the rest of the disk thin, both from zero on the scale of `top`.
fn stacked(cx: &Cx<'_>, ours: u64, took: Option<Took>, top: u64, cells: u16) -> Line<'static> {
    let at = |bytes: u64| {
        let share = bytes as f64 / top.max(1) as f64;
        ((share * f64::from(cells)).round() as usize).min(cells.into())
    };
    let all = at(took.map_or(0, |t| t.bytes).max(ours));
    // A little is not nothing.
    let thick = at(ours).max(usize::from(ours > 0));
    Line::from(vec![
        cx.theme.span(Role::Measure, cx.theme.bar().repeat(thick)),
        cx.theme
            .span(Role::Dim, THIN.repeat(all.saturating_sub(thick))),
    ])
}

/// `Today`, `Mon`, or the days that the disk's bytes are from when whole days without a run are
/// among them: `since Fri`, `Fri–Mon`.
fn day(cx: &Cx<'_>, age: u32, took: Option<Took>) -> Line<'static> {
    let time = &cx.facts.time;
    let first = took.filter(|t| t.older(one(age)));
    let first = first.map(|t| time.short(t.since_ms));
    match (age, time.weekday(age), first) {
        (0, _, Some(first)) => Line::raw(format!("since {first}")),
        (_, Some(name), Some(first)) => dim(cx, &format!("{first}–{name}")),
        (0, _, None) => Line::raw("Today"),
        (_, Some(name), None) => dim(cx, name),
        (_, None, _) => dim(cx, &format!("-{age}d")),
    }
}

/// Before fastgate began to count there is no number, which is not nothing written.
fn counted(cx: &Cx<'_>, age: u32) -> bool {
    let week = Range::Week.window();
    let held = cx
        .commands()
        .map_or(0, |c| covered(c, &cx.facts.time, week));
    age < held
}

fn ours(cx: &Cx<'_>, sum: &Sum, age: u32) -> Line<'static> {
    match counted(cx, age) {
        false => dim(cx, "—"),
        true if sum.unknown() => dim(cx, fmt::UNKNOWN),
        true => Line::raw(sum.show(fmt::disk)),
    }
}

fn whole(cx: &Cx<'_>, took: Option<Took>) -> Line<'static> {
    let Some(took) = took else {
        return dim(cx, "—");
    };
    let more = if took.floor { "+" } else { "" };
    Line::raw(format!("{}{more}", fmt::disk(took.bytes)))
}

fn legend(cx: &Cx<'_>, disk: bool) -> Line<'static> {
    let mut line = Line::from(vec![
        cx.theme.span(Role::Measure, cx.theme.bar()),
        cx.theme.span(Role::Dim, " fastgate"),
    ]);
    if disk {
        let rest = format!("  {THIN} everything else");
        line.push_span(cx.theme.span(Role::Dim, rest));
    }
    line
}

fn dim(cx: &Cx<'_>, text: &str) -> Line<'static> {
    Line::from(cx.theme.span(Role::Dim, text))
}
