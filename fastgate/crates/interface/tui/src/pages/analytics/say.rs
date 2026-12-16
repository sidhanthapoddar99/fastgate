//! The page's words: who started runs, with their colour, and an amount in the unit of what a
//! graph counts.

use super::sums::{Span as Slot, Sums};
use crate::cx::Cx;
use crate::fmt;
use crate::model::look::Measure;
use crate::theme::{Role, Theme};
use crate::widgets::dotted;
use ratatui::style::Style;
use ratatui::text::{Line, Span};

/// `you` for a person, `CI`, `a script`, or the agent's name.
pub(super) fn name(starter: &str) -> String {
    match starter {
        "person" => "you".into(),
        "ci" => "CI".into(),
        "script" => "scripts".into(),
        "unknown" => "not known".into(),
        agent => agent.into(),
    }
}

/// The colour of a starter's part of a bar: an agent's own, else one that says what kind it is.
pub(super) fn colour(t: &Theme, starter: &str) -> Style {
    match starter {
        "person" => t.style(Role::Text),
        "ci" => t.style(Role::Measure),
        "script" | "unknown" => t.style(Role::Dim),
        agent => t.agent(agent).unwrap_or_else(|| t.project(agent)),
    }
}

/// The name with its dot.
pub(super) fn who(t: &Theme, starter: &str) -> Line<'static> {
    dotted(Some(colour(t, starter)), name(starter))
}

/// An amount in the unit of the measure: `1,204`, `3h 12m`, `5.2 h`.
pub(super) fn amount(measure: Measure, value: u64) -> String {
    match measure {
        Measure::Runs | Measure::Tests => fmt::number(value),
        Measure::Time => fmt::took(value),
        Measure::Cpu => hours(value),
    }
}

/// `1h 30m` or `54m`: a sum of times, which needs no seconds.
pub(super) fn minutes(ms: u64) -> String {
    let all = ms / 60_000;
    match all {
        0 => fmt::took(ms),
        1..60 => format!("{all}m"),
        _ => format!("{}h {:02}m", all / 60, all % 60),
    }
}

/// Processor time in hours, `5.2 h`, or minutes below one hour.
pub(super) fn hours(ms: u64) -> String {
    match ms {
        ..3_600_000 => fmt::took(ms),
        _ => format!("{:.1} h", ms as f64 / 3_600_000.0),
    }
}

/// The measure of some sums, or `unknown` in the dim colour, and how many runs it leaves out.
pub(super) fn measured(t: &Theme, sums: &Sums, measure: Measure) -> Line<'static> {
    let Some(value) = sums.value(measure) else {
        return Line::from(t.span(Role::Dim, fmt::UNKNOWN));
    };
    let mut line = Line::raw(amount(measure, value));
    let unknown = sums.unknown(measure);
    if unknown > 0 {
        line.push_span(t.span(Role::Dim, format!(" + {unknown} uncounted")));
    }
    line
}

/// `14:00`, `Fri 11 Dec`, or `from 30 Nov` for a slot of a graph.
pub(super) fn slot(cx: &Cx<'_>, span: Slot) -> String {
    let time = &cx.facts.time;
    let day = |age: u32| {
        time.day_name(age)
            .unwrap_or_else(|| format!("{age} days ago"))
    };
    match span {
        Slot::Hours { from, to } if from == to => format!("{from:02}:00"),
        Slot::Hours { from, to } => format!("{from:02}:00 to {:02}:59", to),
        Slot::Day(age) => day(age),
        Slot::Week { from, to } => format!("{} to {}", day(from), day(to)),
    }
}

/// A share in whole percent, `42%`, or `<1%` for a share above 0.
pub(super) fn share(part: u64, whole: u64) -> String {
    match (part, whole) {
        (_, 0) => "—".into(),
        (0, _) => "0%".into(),
        _ if part * 100 < whole => "<1%".into(),
        _ => format!("{}%", part * 100 / whole),
    }
}

/// A thin bar of `cells` with the part of `whole` that `part` is, in `style`.
pub(super) fn share_bar(
    t: &Theme,
    (part, whole): (u64, u64),
    cells: usize,
    style: Style,
) -> Vec<Span<'static>> {
    let filled = match whole {
        0 => 0,
        _ => ((part as f64 / whole as f64) * cells as f64).round() as usize,
    };
    let filled = filled.max(usize::from(part > 0)).min(cells);
    vec![
        Span::styled("━".repeat(filled), style),
        Span::styled("─".repeat(cells - filled), t.track()),
    ]
}

/// A cell of a slot without numbers: the sign the graphs use for one.
pub(super) fn missing(t: &Theme) -> Line<'static> {
    Line::from(t.span(Role::Dim, "·"))
}

/// `Tests run`: the measure's name as the start of a line.
pub(super) fn name_of(measure: Measure) -> String {
    let words = measure.name();
    let mut chars = words.chars();
    chars
        .next()
        .map_or_else(String::new, |c| c.to_uppercase().chain(chars).collect())
}
