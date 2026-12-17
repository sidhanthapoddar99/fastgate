//! How busy the machine was over the last minutes, and how much of it was fastgate: one box with
//! the processor and the memory, each an area whose floor is fastgate's part.

use crate::cx::Cx;
use crate::fmt;
use crate::pages::said::{Hint, Tip};
use crate::pages::{Detail, Room};
use crate::theme::Role;
use crate::widgets::chart::{Axes, Layers, Stack, framed, time_axis};
use fastgate_status::{Machine, Point};
use ratatui::text::{Line, Span};
use std::ops::Range;

/// Fewer columns than this show no course, so then there is no box.
const ENOUGH: usize = 10;
/// A row of each area and the time under them.
const LEAST: u16 = 3;
/// The column of the names at the left: `Processor`, and under it `72% now`.
const NAMES: u16 = 10;

/// The rows of the box, its edges included, or 0 with nothing to draw yet.
pub(super) fn rows(cx: &Cx<'_>) -> u16 {
    let points = &cx.doc.recent;
    if cx.machine().is_err() || points.len() < ENOUGH {
        return 0;
    }
    // Two areas, the time under them and the edges.
    match cx.page {
        crate::cx::Width::Wide => 2 * 5 + 1 + 2,
        _ => 2 * 2 + 1 + 2,
    }
}

/// The box: the time it covers in its title, what the colours are at the right, and the two
/// areas one under the other. `None` when there is no room or nothing to draw yet.
pub(super) fn boxed(cx: &Cx<'_>, room: Room) -> Option<Detail> {
    let points = &cx.doc.recent;
    let machine = cx.machine().ok()?;
    if room.rows < LEAST || points.len() < ENOUGH {
        return None;
    }
    let t = cx.theme;
    let mut charts = charts(machine);
    let gutter = charts.iter().map(|c| c.axes.gutter()).max().unwrap_or(1);
    let cells = room.width.saturating_sub(gutter + NAMES);
    let span = Stretch::of(points, cells);
    let each = (room.rows - 1) / 2;
    // The columns stand at the right, so the oldest time stands under the first one that has one.
    let before = usize::from(span.cells).saturating_sub(span.columns());
    let before = u16::try_from(before).unwrap_or(0);
    let mut lines = Vec::new();
    let mut hints = Vec::new();
    for chart in &mut charts {
        chart.axes.names = vec![
            Line::from(Span::styled(chart.name, t.bold())),
            Line::from(t.span(Role::Dim, chart.now(points.last()))),
        ];
        chart.axes.names_width = NAMES;
        let columns = span.stacks(points, chart);
        let place = (lines.len()..lines.len() + usize::from(each), NAMES + before);
        hints.extend(tips(&span, chart, &columns, place));
        let layers = Layers {
            part: t.own(),
            rest: t.style(Role::Measure),
        };
        let empty = usize::from(before);
        lines.extend(framed(
            t,
            (&columns, empty),
            (chart.top, each),
            &layers,
            &chart.axes,
        ));
    }
    let axes = Axes {
        from: format!("{} ago", length(span.whole_ms)),
        to: "now".into(),
        names_width: NAMES + before,
        ..Axes::default()
    };
    lines.push(time_axis(t, &axes, cells - before));
    let legend = Line::from(vec![
        t.span(Role::Accent, "█ fastgate"),
        t.span(Role::Dim, "  "),
        t.span(Role::Measure, "█ others"),
    ]);
    // The key to the colours stays on the edge; the title gives way first.
    let last = format!("last {}", length(span.whole_ms));
    let titles = [
        format!("Machine, {last}"),
        format!("Machine, {}", length(span.whole_ms)),
        format!("Last {}", length(span.whole_ms)),
    ];
    // The top edge holds the title, the key and a space around each.
    let room_left = usize::from(room.width).saturating_sub(legend.width() + 5);
    let title = crate::say::fitting(&titles, room_left);
    Some(Detail {
        title: Line::raw(title),
        right: legend,
        lines,
        hints,
    })
}

/// What each column of a chart says: when it was, all of the machine's use and fastgate's part.
/// `first`: the cell of the first column.
fn tips(
    span: &Stretch,
    chart: &Chart,
    columns: &[Option<Stack>],
    (lines, first): (Range<usize>, u16),
) -> Vec<Hint> {
    let tip = |(at, column): (usize, &Option<Stack>)| {
        let cell = first + u16::try_from(at).ok()?;
        let ago = span.step_ms * (columns.len() - 1 - at) as u64;
        let when = match ago {
            0 => "now".to_owned(),
            ms => format!("{} ago", fmt::took(ms)),
        };
        let tip = Tip::new(format!("{}, {when}", chart.name));
        let tip = match column {
            Some(column) => {
                let says = |v: f64| format!("{}, {}", (chart.amount)(v), (chart.say)(v, chart.top));
                tip.fact("In use", says(column.all))
                    .fact("fastgate", says(column.part))
                    .fact("Others", says(column.all - column.part))
            }
            None => tip.fact("In use", "not read at that moment"),
        };
        Some(Hint {
            lines: lines.clone(),
            cells: cell..cell + 1,
            tip,
        })
    };
    columns.iter().enumerate().filter_map(tip).collect()
}

/// The time that the strips cover, cut into equal steps of whole seconds. A step begins at a
/// fixed moment, so a new reading changes the last column only.
struct Stretch {
    step_ms: u64,
    /// The first and the last step that a reading lies in.
    first: u64,
    last: u64,
    cells: u16,
    whole_ms: u64,
}

impl Stretch {
    fn of(points: &[Point], cells: u16) -> Self {
        let at = |p: Option<&Point>| p.map_or(0, |p| p.at_ms);
        let (from, to) = (at(points.first()), at(points.last()));
        let whole_ms = to.saturating_sub(from);
        let room = u64::from(cells.saturating_sub(1).max(1));
        // Twice the usual time between two readings, so a step without one is a real gap.
        let least = 2 * usual_gap(points);
        let step_ms = whole_ms.div_ceil(room).max(least).div_ceil(1000).max(1) * 1000;
        Self {
            step_ms,
            first: from / step_ms,
            last: to / step_ms,
            cells,
            whole_ms,
        }
    }

    /// How many columns have or had a reading.
    fn columns(&self) -> usize {
        let count = usize::try_from(self.last.saturating_sub(self.first) + 1).unwrap_or(1);
        count.min(usize::from(self.cells))
    }

    /// The average of each step, oldest first. `None` is a step with no reading.
    fn averages(
        &self,
        points: &[Point],
        value: &dyn Fn(&Point) -> Option<f64>,
    ) -> Vec<Option<f64>> {
        let mut sums = vec![(0.0, 0u32); self.columns()];
        let begin = (self.last + 1).saturating_sub(sums.len() as u64);
        for point in points {
            let place = (point.at_ms / self.step_ms).checked_sub(begin);
            let place = place.and_then(|at| usize::try_from(at).ok());
            if let (Some(sum), Some(v)) = (place.and_then(|at| sums.get_mut(at)), value(point)) {
                sum.0 += v;
                sum.1 += 1;
            }
        }
        let average = |(sum, n): (f64, u32)| (n > 0).then(|| sum / f64::from(n));
        sums.into_iter().map(average).collect()
    }
}

fn usual_gap(points: &[Point]) -> u64 {
    let pairs = points.windows(2);
    let mut gaps: Vec<u64> = pairs
        .map(|p| p[1].at_ms.saturating_sub(p[0].at_ms))
        .collect();
    gaps.sort_unstable();
    gaps.get(gaps.len() / 2).copied().unwrap_or(1000)
}

type Value = Box<dyn Fn(&Point) -> Option<f64>>;

struct Chart {
    name: &'static str,
    /// What a full column is, in the unit of the values.
    top: f64,
    axes: Axes,
    all: Value,
    own: Value,
    /// The value now, in words.
    say: fn(f64, f64) -> String,
    /// A value with its unit.
    amount: fn(f64) -> String,
}

impl Chart {
    /// `72% now`, from the newest reading, or nothing when it has none.
    fn now(&self, point: Option<&Point>) -> String {
        let Some(all) = point.and_then(|p| (self.all)(p)) else {
            return String::new();
        };
        format!("{} now", (self.say)(all, self.top))
    }
}

fn charts(m: &Machine) -> [Chart; 2] {
    let total = m.memory_total;
    let threads = f64::from(m.threads);
    let percent = |all: f64, top: f64| format!("{:.0}%", 100.0 * all / top.max(1.0));
    [
        Chart {
            name: "Processor",
            top: threads,
            axes: Axes::scale(
                fmt::count(u64::from(m.threads), "thread", "threads"),
                fmt::count(u64::from(m.threads / 2), "thread", "threads"),
            ),
            all: Box::new(|p| p.busy_threads),
            own: Box::new(|p| p.fastgate_cpu),
            say: percent,
            amount: |n| format!("{} threads", fmt::threads(n)),
        },
        Chart {
            name: "Memory",
            top: total as f64,
            axes: Axes::scale(fmt::gib(total), fmt::gib(total / 2)),
            all: Box::new(move |p| Some(total.saturating_sub(p.memory_available?) as f64)),
            own: Box::new(|p| p.fastgate_memory.map(|n| n as f64)),
            say: percent,
            amount: |n| fmt::gib(n as u64),
        },
    ]
}

impl Stretch {
    /// Each step's average of everything with fastgate's part under it. A step without a
    /// reading of everything is missing; without one of fastgate, its part is 0.
    fn stacks(&self, points: &[Point], chart: &Chart) -> Vec<Option<Stack>> {
        let all = self.averages(points, &chart.all);
        let own = self.averages(points, &chart.own);
        all.into_iter()
            .zip(own)
            .map(|(all, own)| {
                let all = all?;
                Some(Stack {
                    all,
                    part: own.unwrap_or(0.0).min(all),
                })
            })
            .collect()
    }
}

/// `10 minutes`, `40 seconds`.
fn length(ms: u64) -> String {
    let seconds = (ms + 500) / 1000;
    match seconds {
        0..120 => fmt::count(seconds, "second", "seconds"),
        _ => fmt::count((seconds + 30) / 60, "minute", "minutes"),
    }
}

#[cfg(test)]
mod tests;
