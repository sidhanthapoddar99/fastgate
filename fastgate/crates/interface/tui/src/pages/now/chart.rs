//! How busy the machine was over the last minutes, and how much of it was fastgate.

use crate::cx::Cx;
use crate::fmt;
use crate::pages::Room;
use crate::say::fitting;
use crate::theme::Role;
use crate::widgets::strip::columns;
use crate::widgets::{ends, halves, label};
use fastgate_status::{Machine, Point};
use ratatui::text::{Line, Span};

/// The title, two strips of two rows and the time under them.
const LEAST: u16 = 6;
/// With three rows for a strip.
const TALL: u16 = 8;
/// Fewer columns than this show no course, so then the table keeps its rows.
const ENOUGH: usize = 10;
/// The cells of a strip on a screen of 120, where the rows are scarce.
const USUAL: u16 = 37;
const NAME: u16 = 12;
/// The newest value at the right end of a strip.
const VALUE: u16 = 7;
const APART: u16 = 3;

/// The rows that the charts ask of the table, with the blank one above them.
pub(super) fn wanted(cx: &Cx<'_>) -> u16 {
    let points = &cx.doc.recent;
    if cx.machine().is_err() || points.len() < ENOUGH {
        return 0;
    }
    let drawn = Stretch::of(points, USUAL).columns();
    if drawn < ENOUGH { 0 } else { LEAST + 1 }
}

/// A title, two strips on one scale, and the time under them, twice side by side. Nothing when
/// there is no room, or nothing to draw yet.
pub(super) fn lines(cx: &Cx<'_>, room: Room) -> Vec<Line<'static>> {
    let points = &cx.doc.recent;
    let (Ok(machine), true) = (cx.machine(), room.rows >= LEAST && points.len() > 1) else {
        return Vec::new();
    };
    let half = (room.width.saturating_sub(APART)) / 2;
    let rows = if room.rows >= TALL { 3 } else { 2 };
    let span = Stretch::of(points, half.saturating_sub(NAME + VALUE));
    let side = |chart: &Chart| chart.lines(cx, points, &span, half, rows);
    let [left, right] = charts(machine);
    halves(side(&left), side(&right), half + APART)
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
    /// What a full column is, in the unit of the values and in words.
    top: f64,
    full: String,
    all: Value,
    own: Value,
    say: fn(f64) -> String,
}

fn charts(m: &Machine) -> [Chart; 2] {
    let total = m.memory_total;
    let gib = |n: f64| fmt::threads(n / f64::from(1u32 << 30));
    [
        Chart {
            name: "Processor",
            top: f64::from(m.threads),
            full: fmt::count(u64::from(m.threads), "thread", "threads"),
            all: Box::new(|p| p.busy_threads),
            own: Box::new(|p| p.fastgate_cpu),
            say: fmt::threads,
        },
        Chart {
            name: "Memory",
            top: total as f64,
            full: fmt::gib(total),
            all: Box::new(move |p| Some(total.saturating_sub(p.memory_available?) as f64)),
            own: Box::new(|p| p.fastgate_memory.map(|n| n as f64)),
            say: gib,
        },
    ]
}

impl Chart {
    fn lines(
        &self,
        cx: &Cx<'_>,
        points: &[Point],
        span: &Stretch,
        width: u16,
        rows: u16,
    ) -> Vec<Line<'static>> {
        let t = cx.theme;
        let title = format!("{}, last {}", self.name, length(span.whole_ms));
        let full = format!("a full column is {}", self.full);
        let mut head = Line::from(Span::styled(title.clone(), t.bold()));
        if fmt::cells(&title) + fmt::cells(&full) + 2 <= usize::from(width) {
            head = ends(head, Line::from(t.span(Role::Dim, full)), width);
        }
        let mut lines = vec![head];
        lines.extend(self.strip(cx, "everything", &self.all, points, span, rows));
        lines.extend(self.strip(cx, "fastgate", &self.own, points, span, rows));
        // The title says how long, so a short strip needs no number under it.
        let texts = [format!("{} ago", length(span.whole_ms)), "earlier".into()];
        let ago = fitting(
            &texts,
            usize::from(span.cells).saturating_sub(2 + "now".len()),
        );
        // Under the first column, as far as `now` leaves room.
        let most = usize::from(span.cells).saturating_sub(fmt::cells(&ago) + 2 + "now".len());
        let before = (usize::from(span.cells) - span.columns()).min(most);
        let ago = format!("{}{ago}", " ".repeat(before));
        let left = label(t, "", NAME, vec![t.span(Role::Dim, ago)]);
        let now = Line::from(t.span(Role::Dim, "now"));
        lines.push(ends(left, now, NAME + span.cells));
        lines
    }

    fn strip(
        &self,
        cx: &Cx<'_>,
        name: &str,
        value: &Value,
        points: &[Point],
        span: &Stretch,
        rows: u16,
    ) -> Vec<Line<'static>> {
        let t = cx.theme;
        let averages = span.averages(points, value);
        // What was before the first reading is blank, not a gap.
        let before = usize::from(span.cells).saturating_sub(averages.len());
        let newest = points.last().and_then(value);
        let drawn = columns(t, &averages, self.top, rows)
            .into_iter()
            .enumerate();
        drawn
            .map(|(row, strip)| {
                let foot = row + 1 == usize::from(rows);
                let mut value = vec![Span::raw(" ".repeat(before))];
                value.extend(strip.spans);
                if foot {
                    value.push(match newest {
                        Some(n) => Span::styled(format!(" {}", (self.say)(n)), t.bold()),
                        None => t.span(Role::Dim, " ?"),
                    });
                }
                label(t, if foot { name } else { "" }, NAME, value)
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
