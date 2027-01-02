//! The small drawings under a choice's options: a meter, sample lines, and the theme's colours.

use super::super::form::{Choice, Kind, Lane, Meter, Sketch};
use super::{MARGIN, marked};
use crate::theme::{Role, Theme};
use ratatui::style::Modifier;
use ratatui::text::{Line, Span};

/// The most cells a bar has, so its words stay near it on a very wide screen. A bar takes what
/// its page leaves, so it grows with the window, and every page's bars are as wide.
const CELLS: usize = 120;

pub(super) fn lines(
    sketch: &Sketch,
    theme: &Theme,
    width: usize,
    airy: bool,
) -> Vec<Line<'static>> {
    match sketch {
        Sketch::Meter(meter) => self::meter(meter, theme, width, airy),
        Sketch::Lines(lines) => sample(lines, theme, width),
        Sketch::Chart(lanes) => chart(lanes, theme, width, airy),
    }
}

/// Each lane's bar on one time scale, its label on the left and its note on the right, and a key
/// under them. Each kind has its own sign, so the chart reads without colour.
fn chart(lanes: &[Lane], theme: &Theme, width: usize, airy: bool) -> Vec<Line<'static>> {
    let widest = |text: fn(&Lane) -> &str| {
        lanes
            .iter()
            .map(|l| text(l).chars().count())
            .max()
            .unwrap_or(0)
    };
    let (label_width, note_width) = (widest(|l| &l.label), widest(|l| &l.note));
    let scale = Scale {
        longest: lanes
            .iter()
            .map(|l| l.parts.iter().map(|p| u64::from(p.tenths)).sum::<u64>())
            .max()
            .unwrap_or(0)
            .max(1),
        cells: width
            .saturating_sub(MARGIN.len() + label_width + note_width + 6)
            .clamp(10, CELLS) as u64,
    };
    let mut out = Vec::new();
    for lane in lanes {
        out.push(self::lane(lane, label_width, scale, theme));
        out.extend(airy.then(Line::default));
    }
    out.push(key(label_width, theme));
    out
}

/// The tenths of the longest lane, drawn across `cells` cells.
#[derive(Clone, Copy)]
struct Scale {
    longest: u64,
    cells: u64,
}

impl Scale {
    /// The cell a time ends in. Ends are rounded, never each part, so every bar ends where its
    /// total does and the notes line up.
    fn at(self, tenths: u64) -> u64 {
        (tenths * self.cells + self.longest / 2) / self.longest
    }
}

fn lane(lane: &Lane, label_width: usize, scale: Scale, theme: &Theme) -> Line<'static> {
    let mut spans = vec![
        Span::raw(MARGIN.repeat(2)),
        Span::styled(
            format!("{:label_width$}  ", lane.label),
            theme.style(Role::Text),
        ),
    ];
    let (mut start, mut drawn) = (0, 0);
    for part in &lane.parts {
        let end = start + u64::from(part.tenths);
        // A part that took any time gets a cell.
        let to = scale.at(end).max(drawn + u64::from(part.tenths > 0));
        let (sign, style) = look(part.kind, theme);
        spans.push(Span::styled(sign.repeat((to - drawn) as usize), style));
        (start, drawn) = (end, to);
    }
    spans.push(Span::raw(
        " ".repeat(scale.cells.saturating_sub(drawn) as usize + 2),
    ));
    spans.push(Span::styled(lane.note.clone(), theme.style(Role::Dim)));
    Line::from(spans)
}

/// What each sign means, under the bars.
fn key(label_width: usize, theme: &Theme) -> Line<'static> {
    let mut key = vec![
        Span::raw(MARGIN.repeat(2)),
        Span::raw(" ".repeat(label_width + 2)),
    ];
    for (kind, word) in [(Kind::Build, "build"), (Kind::Test, "tests")] {
        let (sign, style) = look(kind, theme);
        key.push(Span::styled(sign, style));
        key.push(Span::styled(format!(" {word}   "), theme.style(Role::Dim)));
    }
    Line::from(key)
}

fn look(kind: Kind, theme: &Theme) -> (&'static str, ratatui::style::Style) {
    match kind {
        Kind::Build => (bar(theme, "▓"), theme.style(Role::Info)),
        Kind::Test => (bar(theme, "█"), theme.style(Role::Measure)),
    }
}

/// The sign a part of a bar is drawn with. With colour, one block for every part, lower than the
/// line, so bars on neighbouring lines and the words under them stay apart, and the colour tells
/// the parts apart; without colour, each part's own sign, `plain`.
fn bar(theme: &Theme, plain: &'static str) -> &'static str {
    if theme.is_plain() { plain } else { "▆" }
}

/// The sign of a part on one line of a tall bar: `colour` where colour tells the parts apart, else
/// the part's own.
fn sign_of<'a>(theme: &Theme, colour: &'a str, plain: &'a str) -> &'a str {
    if theme.is_plain() { plain } else { colour }
}

/// One cell for each unit, such as a core, where they fit, and a word for each part under it.
fn meter(meter: &Meter, theme: &Theme, width: usize, airy: bool) -> Vec<Line<'static>> {
    if meter.whole == 0 {
        return Vec::new();
    }
    // A part that is there gets a cell.
    let cells = width.saturating_sub(MARGIN.len()).clamp(10, CELLS) as u64;
    let cell = |n: u64| (n.min(meter.whole) * cells + meter.whole / 2) / meter.whole;
    let filled = cell(meter.filled).max(u64::from(meter.filled > 0));
    let taken = cell(meter.filled + meter.taken)
        .max(filled + u64::from(meter.taken > 0))
        .min(cells)
        - filled;
    let full = theme.style(Role::Measure);
    let busy = theme.style(Role::Dim);
    let rest = theme.rail();
    let to = |n: u64| usize::try_from(n).unwrap_or(0);
    let mut key = vec![
        Span::raw(MARGIN.repeat(2)),
        Span::styled(format!("{} ", bar(theme, "█")), full),
        Span::styled(meter.filled_is.clone(), theme.style(Role::Text)),
    ];
    if meter.taken > 0 {
        key.push(Span::raw("    "));
        key.push(Span::styled(format!("{} ", bar(theme, "▓")), busy));
        key.push(Span::styled(meter.taken_is.clone(), theme.style(Role::Dim)));
    }
    if !meter.rest_is.is_empty() {
        key.push(Span::raw("    "));
        key.push(Span::styled(format!("{} ", bar(theme, "░")), rest));
        key.push(Span::styled(meter.rest_is.clone(), theme.style(Role::Dim)));
    }
    if let Some((limit, unit)) = &meter.marks {
        let bars = marked_bar(theme, cells, filled, cell(*limit));
        let amount = |n| {
            if unit == "%" {
                format!("{n}%")
            } else {
                format!("{n} {unit}")
            }
        };
        let words = format!(
            "{}Recommended up to {}    Maximum {}",
            MARGIN.repeat(2),
            amount(*limit),
            amount(meter.whole)
        );
        return vec![
            bars,
            Line::styled(words, theme.style(Role::Text)),
            Line::from(key),
        ];
    }
    let drawn = |sign: &str| {
        Line::from(vec![
            Span::raw(MARGIN.repeat(2)),
            Span::styled(sign_of(theme, sign, "█").repeat(to(filled)), full),
            Span::styled(sign_of(theme, sign, "▓").repeat(to(taken)), busy),
            Span::styled(
                sign_of(theme, sign, "░").repeat(to(cells.saturating_sub(filled + taken))),
                rest,
            ),
        ])
    };
    // With air around it the bar is two lines tall and stands apart from its words.
    match airy {
        true => vec![drawn("█"), drawn("▆"), Line::default(), Line::from(key)],
        false => vec![drawn("▆"), Line::from(key)],
    }
}

fn marked_bar(theme: &Theme, cells: u64, filled: u64, stop: u64) -> Line<'static> {
    let full = theme.style(Role::Measure);
    let rest = theme.rail();
    let mut bar = vec![Span::raw(MARGIN.repeat(2))];
    for i in 1..=cells {
        if i == stop.max(1) || i == cells {
            bar.push(Span::styled("│", theme.style(Role::Text)));
        } else if i <= filled {
            bar.push(Span::styled(sign_of(theme, "▆", "█"), full));
        } else {
            bar.push(Span::styled(sign_of(theme, "▆", "░"), rest));
        }
    }
    Line::from(bar)
}

/// Where the picked option stands in its row: the first option, a knob on a track, the last.
/// `None` where `room` cells are too few for a track that says something.
pub(super) fn slider(
    choice: &Choice,
    indent: usize,
    room: usize,
    theme: &Theme,
) -> Option<Line<'static>> {
    let (first, last) = choice.row_of(choice.picked);
    let (least, most) = (&choice.options[first].label, &choice.options[last].label);
    let words = least.chars().count() + most.chars().count() + 4;
    let track = room.checked_sub(words).filter(|n| *n >= 8)?.min(CELLS);
    let steps = (last - first).max(1);
    let at = ((choice.picked - first) * (track - 1) + steps / 2) / steps;
    let dim = theme.style(Role::Dim);
    Some(Line::from(vec![
        Span::raw(" ".repeat(indent)),
        Span::styled(format!("{least}  "), dim),
        Span::styled("━".repeat(at), theme.style(Role::Accent)),
        Span::styled("●", theme.style(Role::Accent)),
        Span::styled("─".repeat(track - 1 - at), theme.rail()),
        Span::styled(format!("  {most}"), dim),
    ]))
}

/// Lines as a terminal would show them, behind a bar on the left.
fn sample(lines: &[String], theme: &Theme, width: usize) -> Vec<Line<'static>> {
    let bar = theme.rail();
    lines
        .iter()
        .map(|line| {
            let line: String = line.chars().take(width.saturating_sub(4)).collect();
            let mut spans = vec![Span::raw(MARGIN.repeat(2)), Span::styled("│ ", bar)];
            spans.extend(marked(&line, theme.style(Role::Text), theme));
            Line::from(spans)
        })
        .collect()
}

/// The colours a run takes in this theme, so the person sees each theme as they move.
pub(super) fn theme(theme: &Theme) -> Vec<Line<'static>> {
    let bar = theme.rail();
    let lead = || vec![Span::raw(MARGIN.repeat(2)), Span::styled("│ ", bar)];
    let mut first = lead();
    first.extend([
        Span::styled("✓ 412 passed", theme.style(Role::Ok)),
        Span::raw("   "),
        Span::styled("✗ 2 failed", theme.style(Role::Bad)),
        Span::raw("   "),
        Span::styled("! 1 slower", theme.style(Role::Warn)),
        Span::raw("   "),
        Span::styled("● 3 running", theme.style(Role::Info)),
    ]);
    let mut second = lead();
    second.extend([
        Span::styled("Now", theme.selected().add_modifier(Modifier::BOLD)),
        Span::styled("  Runs  Errors  Speed", theme.style(Role::Dim)),
        Span::raw("   "),
        Span::styled("████████████████", theme.style(Role::Measure)),
        Span::styled("░░░░  80%", theme.rail()),
    ]);
    vec![Line::from(first), Line::from(second)]
}
