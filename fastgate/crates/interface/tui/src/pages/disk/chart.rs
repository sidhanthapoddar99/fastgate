//! What was written on each of the last days: by the project, by fastgate and to the whole disk.

use super::life::{self, Took};
use super::rows::{Row, What};
use crate::cx::Cx;
use crate::fmt;
use crate::model::sum::Sum;
use crate::model::totals::{Range, Window, covered, days, grouped};
use crate::pages::Side;
use crate::theme::Role;
use crate::widgets::filled;
use ratatui::text::{Line, Span};

/// So many days have a line.
const DAYS: usize = 7;
const THICK: &str = "█";
const THIN: &str = "━";
/// The cells of a number, and those of `Whole disk`.
const NUMBER: u16 = 9;
const WHOLE: u16 = 10;

/// One line per day. The disk is left out when a part of fastgate's writes went to another one.
pub(super) fn each_day(cx: &Cx<'_>, row: &Row, width: u16) -> Vec<Line<'static>> {
    let project = match &row.what {
        What::Project(id) => Some(id.as_str()),
        _ => None,
    };
    let disk = cx.disks().ok().and_then(|d| life::shared(d).ok());
    let took: [Option<Took>; DAYS] =
        std::array::from_fn(|at| disk.and_then(|v| life::took(v, &cx.facts.time, one(back(at)))));
    let (own, all) = (each(cx, project), each(cx, None));
    let most = (0..DAYS).map(|at| took[at].map_or(0, |t| t.bytes).max(all[at].known));
    let top = most.max().unwrap_or(0);
    let names: Vec<Line<'static>> = (0..DAYS).map(|at| day(cx, back(at), took[at])).collect();
    let cells = Cells::of(&names, project.is_some(), disk.is_some(), width);
    let mut lines = vec![cells.line([
        dim(cx, "Day"),
        dim(cx, &row.name),
        dim(cx, "fastgate"),
        legend(cx, disk.is_some()),
        dim(cx, "Whole disk"),
    ])];
    lines.extend(names.into_iter().enumerate().map(|(at, name)| {
        let bar = stacked(cx, all[at].known, took[at], top, cells.chart);
        let [own, all] = [own[at], all[at]].map(|sum| ours(cx, &sum, back(at)));
        cells.line([name, own, all, bar, whole(cx, took[at])])
    }));
    lines
}

/// The cells of each part of a line. A part that says nothing here has none.
struct Cells {
    day: u16,
    own: u16,
    chart: u16,
    whole: u16,
}

impl Cells {
    fn of(names: &[Line<'static>], project: bool, disk: bool, width: u16) -> Self {
        let day = names.iter().map(Line::width).max().unwrap_or(0) as u16;
        let own = if project { NUMBER } else { 0 };
        let whole = if disk { WHOLE } else { 0 };
        let apart = 2 * (2 + u16::from(project) + u16::from(disk));
        let chart = width.saturating_sub(day + own + NUMBER + whole + apart);
        Self {
            day,
            own,
            chart,
            whole,
        }
    }

    fn line(&self, [day, own, fastgate, bar, whole]: [Line<'static>; 5]) -> Line<'static> {
        let mut out = filled(day, self.day, Side::Left);
        for (cell, width, side) in [
            (own, self.own, Side::Right),
            (fastgate, NUMBER, Side::Right),
            (bar, self.chart, Side::Left),
            (whole, self.whole, Side::Right),
        ] {
            if width > 0 {
                out.push_span(Span::raw("  "));
                out.spans.extend(filled(cell, width, side).spans);
            }
        }
        out
    }
}

/// The days before today of a line, the oldest line first.
fn back(at: usize) -> u32 {
    (DAYS - 1 - at) as u32
}

fn one(age: u32) -> Window {
    Window { from: age, to: age }
}

/// What one project or every one wrote on each day.
fn each(cx: &Cx<'_>, project: Option<&str>) -> [Sum; DAYS] {
    let week = Range::Week.window();
    let by = cx.commands().ok();
    let by = by.map(|c| grouped(days(c, project, week), |d| d.age));
    let on = |at| by.as_ref()?.get(&back(at)).map(|t| t.written);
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
        cx.theme.span(Role::Measure, THICK.repeat(thick)),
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
fn ours(cx: &Cx<'_>, sum: &Sum, age: u32) -> Line<'static> {
    let week = Range::Week.window();
    let held = cx
        .commands()
        .map_or(0, |c| covered(c, &cx.facts.time, week));
    match age < held {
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
        cx.theme.span(Role::Measure, THICK),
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
