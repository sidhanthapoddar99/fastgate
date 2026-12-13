//! The signs, bars and charts of the pages, each with what it says.

use super::title;
use crate::theme::{Phase, Role, Theme};
use crate::widgets::{bar, filled, strip, wrapped};
use ratatui::text::{Line, Span};

const SIGNS: [(&str, Role, &str); 10] = [
    ("✓", Role::Ok, "passed, or on"),
    ("✗", Role::Bad, "failed"),
    (
        "!",
        Role::Warn,
        "needs you: not run, off, unused, files changed",
    ),
    ("⠹ ○", Role::Accent, "running, waiting in line"),
    (
        "~",
        Role::Text,
        "an estimate, or a test that only sometimes fails",
    ),
    ("▲ ▼", Role::Text, "slower or faster than the days before"),
    (
        "902+",
        Role::Text,
        "at least: some runs could not be measured",
    ),
    ("—", Role::Dim, "does not apply here"),
    (
        "unknown",
        Role::Dim,
        "nobody measured it. Its reason is in this help",
    ),
    ("▌", Role::Accent, "the selected row, and what explains it"),
];

pub(super) fn signs(t: &Theme, room: u16) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    title(t, "Signs", &mut lines);
    for (sign, role, means) in SIGNS {
        lines.extend(sample(t, vec![t.span(role, sign)], means, 9, room));
    }
    lines
}

/// Samples as the pages draw them, each with what it says.
pub(super) fn bars(t: &Theme, room: u16) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    title(t, "Bars and charts", &mut lines);
    let phases = Phase::ALL.map(|p| Span::styled(p.glyph(), t.phase(p)));
    let words = Phase::ALL.map(Phase::words).join(", ");
    let dot = |text: String| vec![t.span(Role::Measure, text)];
    let week = [100, 100, 110, 120, 130].map(Some);
    let small = [10, 30, 80].map(Some);
    let samples = [
        (phases.to_vec(), words.as_str()),
        (
            bar::bar(t, Some(0.45), 8),
            "how much of the whole, or of the usual time",
        ),
        (
            bar::against(t, 160, Some(100), 8),
            "past the usual time, or more than is free",
        ),
        (
            dot(strip::around(&week, Some(100))),
            "days: ▄ is the time before them, a step is 10%",
        ),
        (
            dot(strip::from_zero(&small)),
            "other small charts start at zero",
        ),
        (
            dot(strip::from_zero(&[None])),
            "in a small chart: no run that day",
        ),
        (dot("▾".into()), "where the usual time would have ended"),
    ];
    for (drawn, means) in samples {
        lines.extend(sample(t, drawn, means, 10, room));
    }
    lines
}

/// A sign or a key, and what it means beside it, over as many lines as it needs.
pub(super) fn sample(
    t: &Theme,
    drawn: Vec<Span<'static>>,
    means: &str,
    width: u16,
    room: u16,
) -> Vec<Line<'static>> {
    let texts = wrapped(t, Role::Text, means, room.saturating_sub(width));
    let mut drawn = Some(drawn);
    let line = |text: Line<'static>| {
        let first = Line::from(drawn.take().unwrap_or_default());
        let mut line = filled(first, width, crate::pages::Side::Left);
        line.spans.extend(text.spans);
        line
    };
    texts.into_iter().map(line).collect()
}
