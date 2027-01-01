//! The threads of a running run over time: how many it was allowed at each moment, and how many of
//! them worked, in a chart as high as the most that it may ever get.

use super::wait::NAME;
use crate::pages::now::say;
use crate::theme::{Role, Theme};
use crate::widgets::chart::{ALLOWED, Axes, Held, held, scaled, time_axis};
use fastgate_status::{Moment, QueueView, Running};
use ratatui::text::{Line, Span};
use std::ops::Range;

/// A longer time would leave the last seconds no column of their own.
const LONGEST_MS: u64 = 10 * 60 * 1_000;
const ROWS: u16 = 5;
/// Fewer columns have no room for both times under them.
const TIMES: usize = 14;

/// The chart with its names at the left, in `width` cells. Nothing for a run whose changes nobody
/// knows, and in a box too narrow for it.
pub(super) fn lines(
    t: &Theme,
    q: &QueueView,
    r: &Running,
    (maximum, width): (u32, u16),
) -> Vec<Line<'static>> {
    let mut axes = Axes {
        names: names(t),
        names_width: NAME,
        ..Axes::scale(maximum.to_string(), (maximum / 2).to_string())
    };
    let cells = width.saturating_sub(NAME + axes.gutter());
    let Some(steps) = Steps::of(q, r, cells) else {
        return Vec::new();
    };
    let columns: Vec<Held> = steps.each().map(|step| column(&r.past, step)).collect();
    // The columns end at the right edge, which is now.
    let before = usize::from(cells).saturating_sub(columns.len());
    let mut lines = held(t, &columns, f64::from(maximum), ROWS);
    for line in &mut lines {
        line.spans.insert(0, Span::raw(" ".repeat(before)));
    }
    let mut lines = scaled(t, lines, &axes);
    if columns.len() >= TIMES {
        axes.from = format!("{} ago", say::rough(steps.long_ms()));
    }
    axes.to = "now".into();
    axes.names_width += u16::try_from(before).unwrap_or(0);
    let shown = u16::try_from(columns.len()).unwrap_or(cells);
    lines.push(time_axis(t, &axes, shown));
    lines
}

/// What the chart is, and what its signs are, a line each.
fn names(t: &Theme) -> Vec<Line<'static>> {
    let sign = |role, sign: &str, name: &str| {
        Line::from(vec![t.span(role, sign), t.span(Role::Dim, name)])
    };
    vec![
        Line::from(t.span(Role::Dim, "Over time")),
        sign(Role::Measure, "█", " busy"),
        sign(Role::Dim, ALLOWED, " allowed"),
        sign(Role::Dim, "·", " not read"),
    ]
}

/// The time of the chart in equal steps of whole seconds. A step begins at a fixed moment, so a new
/// look changes the last column only.
struct Steps {
    step_ms: u64,
    first: u64,
    last: u64,
    now_ms: u64,
    from_ms: u64,
}

impl Steps {
    fn of(q: &QueueView, r: &Running, cells: u16) -> Option<Self> {
        let now_ms = q.clock.read_at_ms;
        let oldest = now_ms.saturating_sub(LONGEST_MS);
        let from_ms = r.past.first()?.at_ms.clamp(oldest, now_ms);
        let room = u64::from(cells.checked_sub(1).filter(|room| *room > 0)?);
        // Twice the time between two looks, so that a step without one is a real gap.
        let least = 2 * q.clock.every_ms;
        let step_ms = (now_ms - from_ms).div_ceil(room).max(least);
        let step_ms = step_ms.div_ceil(1_000).max(1) * 1_000;
        let last = now_ms / step_ms;
        Some(Self {
            step_ms,
            first: (from_ms / step_ms).max(last.saturating_sub(room)),
            last,
            now_ms,
            from_ms,
        })
    }

    fn each(&self) -> impl Iterator<Item = Range<u64>> {
        let step = self.step_ms;
        (self.first..=self.last).map(move |at| at * step..(at + 1) * step)
    }

    /// How long ago the first column was.
    fn long_ms(&self) -> u64 {
        let first = (self.first * self.step_ms).max(self.from_ms);
        self.now_ms.saturating_sub(first)
    }
}

/// What the run was allowed at the end of the step, and how many threads worked at the looks in it
/// on average.
fn column(past: &[Moment], step: Range<u64>) -> Held {
    let until = past.partition_point(|moment| moment.at_ms < step.end);
    let known = &past[..until];
    let inside = known.iter().rev();
    let inside = inside.take_while(|moment| moment.at_ms >= step.start);
    let busy: Vec<f64> = inside.filter_map(|moment| moment.busy).collect();
    Held {
        allowed: known.last().map_or(0.0, |moment| moment.allowed.into()),
        used: (!busy.is_empty()).then(|| busy.iter().sum::<f64>() / busy.len() as f64),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::story;
    use crate::theme::Scheme;
    use crate::widgets::plain;
    use fastgate_status::Part;

    /// The chart of a run that was allowed 4 threads 60 s ago and 16 from 30 s ago on, of at most
    /// 20. The view opened 40 s ago, and since then half of them worked.
    fn drawn(change: impl Fn(&mut Running), width: u16) -> Vec<String> {
        let Part::Read(mut q) = story().queue else {
            panic!("the story has its queue");
        };
        q.clock.read_at_ms = 1_000_000;
        q.clock.every_ms = 1_000;
        let noted = Moment {
            at_ms: 940_000,
            allowed: 4,
            ..Moment::default()
        };
        let looks = (960..=1_000).map(|at_s| {
            let allowed = if at_s < 970 { 4 } else { 16 };
            Moment {
                at_ms: at_s * 1_000,
                allowed,
                busy: Some(f64::from(allowed) / 2.0),
                ..Moment::default()
            }
        });
        let mut r = q.running[0].clone();
        r.past = std::iter::once(noted).chain(looks).collect();
        change(&mut r);
        let t = Theme::exact(Scheme::Violet);
        let lines = lines(&t, &q, &r, (20, width));
        lines.iter().map(|line| plain(&line.spans)).collect()
    }

    #[test]
    fn a_run_that_grew_shows_its_steps_and_what_worked_in_them() {
        let said = [
            "Over time    ┈┈┈┈┈┈┈┈┈┈┈┈┈┈┈┈┈┈┈┈┈┈┈┈┈┈┈┈┈┈┈ 20",
            "█ busy                      ░░░░░░░░░░░░░░░░   ",
            "░ allowed    ┈┈┈┈┈┈┈┈┈┈┈┈┈┈┈░░░░░░░░░░░░░░░░ 10",
            "· not read                  ████████████████   ",
            "             ··········▄▄▄▄▄████████████████  0",
            "             1m 00s ago                  now   ",
        ];
        assert_eq!(drawn(|_| (), 47), said);
    }

    #[test]
    fn a_run_without_a_past_or_a_box_without_room_has_no_chart() {
        assert!(drawn(|r| r.past.clear(), 47).is_empty());
        assert!(drawn(|_| (), NAME + 4).is_empty());
    }

    /// Hours ago it was allowed 4 threads, and it still is.
    #[test]
    fn a_long_run_shows_its_last_ten_minutes() {
        let long = drawn(
            |r| {
                r.past.truncate(1);
                r.past[0].at_ms = 0;
            },
            47,
        );
        assert!(long[5].trim_start().starts_with("10m"), "{long:#?}");
        assert!(long[4].contains("·······"), "{long:#?}");
    }
}
