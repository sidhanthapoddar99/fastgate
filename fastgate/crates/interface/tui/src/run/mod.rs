//! A run's lines in the terminal's own screen, drawn the way a package installer draws: each
//! finished phase as one line with a bold coloured verb, then while the run goes on a spinner
//! line with its numbers and one thin bar per running target that redraw in place, and at the end
//! a coloured line per target with the verdict last. It draws what the run's model gives it and
//! holds no numbers of its own: every text comes in made, and the only number it reads is each
//! bar's share done.

mod paint;
#[cfg(test)]
mod tests;

pub use paint::{Painter, ansi, plain};
pub use ratatui::text::Line;

use crate::model::runs::outcome;
use crate::theme::Theme;
use fastgate_status::outcome;
use ratatui::style::{Modifier, Style};
use ratatui::text::Span;

/// The terminal's columns and rows, read again at each draw so a resize takes effect at the
/// next frame; `None` when it cannot say, or says zero, as a new pseudo-terminal does before
/// anything sets its size.
pub fn size() -> Option<(u16, u16)> {
    ratatui::crossterm::terminal::size()
        .ok()
        .filter(|&(columns, rows)| columns > 0 && rows > 0)
}

/// What a piece of text means, which picks its colour from the theme.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    /// The terminal's own text colour.
    Plain,
    /// Times, counts and other details.
    Dim,
    /// A run that goes on, and the part of a bar that is done.
    Accent,
    /// Passed.
    Ok,
    /// Failed, or could not run.
    Bad,
    /// Waiting, and not run.
    Warn,
    /// Reused from the cache.
    Info,
}

impl Tone {
    fn style(self, theme: &Theme) -> Style {
        let fg = match self {
            Self::Plain => return Style::new(),
            Self::Dim => theme.dim(),
            Self::Accent => theme.accent(),
            Self::Ok => theme.ok(),
            Self::Bad => theme.bad(),
            Self::Warn => theme.warn(),
            Self::Info => theme.info(),
        };
        Style::new().fg(fg)
    }
}

/// A piece of text and what it means.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fact {
    pub text: String,
    pub tone: Tone,
}

impl Fact {
    pub fn new(text: impl Into<String>, tone: Tone) -> Self {
        Self {
            text: text.into(),
            tone,
        }
    }

    pub fn plain(text: impl Into<String>) -> Self {
        Self::new(text, Tone::Plain)
    }

    pub fn dim(text: impl Into<String>) -> Self {
        Self::new(text, Tone::Dim)
    }
}

/// A line that says what happened or happens: a verb in bold colour, the words that complete it,
/// then details after ` · ` that fold away from the last when the terminal is narrow, as in
/// `Selected 14 targets in 0.1s · for the changes since HEAD~1`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Said {
    pub verb: String,
    pub tone: Tone,
    pub words: Vec<Fact>,
    pub details: Vec<Fact>,
}

/// The lines that redraw while a run goes on.
#[derive(Clone, Debug, PartialEq)]
pub struct Board {
    /// The spinner's line: what the run does now, with its numbers.
    pub now: Said,
    /// One per running target.
    pub bars: Vec<Bar>,
    /// Dim lines under the bars, such as what holds the machine while the run waits.
    pub notes: Vec<String>,
    /// The first failure, from the moment it happened.
    pub failure: Option<String>,
}

/// One running target's line.
#[derive(Clone, Debug, PartialEq)]
pub struct Bar {
    pub name: String,
    /// The share done, from 0 to 1; `None` when nothing says how much is left.
    pub done: Option<f64>,
    pub details: Vec<Fact>,
}

/// What stays on the screen when the run ends.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Summary {
    pub targets: Vec<Ended>,
    /// The lines of the open warnings, whole. One that begins a warning says so first.
    pub warnings: Vec<String>,
    pub verdict: Said,
    /// Lines after the verdict shown whole, never cut, because a person copies them: a label
    /// such as `next` or `log`, and its text.
    pub tail: Vec<(String, String)>,
}

/// One target's line in the summary.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ended {
    pub mark: Mark,
    pub name: String,
    pub details: Vec<Fact>,
    /// Its first failure, shown under it line by line.
    pub failure: Option<String>,
}

/// How a target ended, as its mark shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    Passed,
    Cached,
    Failed,
    NotRun,
}

impl Mark {
    fn glyph(self) -> (&'static str, Tone) {
        match self {
            Self::Passed => (outcome(outcome::PASSED).0, Tone::Ok),
            Self::Cached => ("↺", Tone::Info),
            Self::Failed => (outcome(outcome::FAILED).0, Tone::Bad),
            Self::NotRun => (outcome(outcome::NOT_RUN).0, Tone::Warn),
        }
    }
}

/// The frames of the sign of what runs.
pub(crate) const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
const SEP: &str = " · ";
/// The widest a target's name column grows before longer names are cut.
const NAME_MAX: usize = 24;

/// A finished phase's line, printed once above the board.
pub fn phase(said: &Said, width: u16, theme: &Theme) -> Line<'static> {
    said_line(None, said, width, theme)
}

/// The board at spinner frame `spin`, folded to `width` columns and kept under `height` rows, so
/// it never scrolls its own first row away: bars beyond the room fold into `+N more`.
pub fn board(b: &Board, spin: usize, width: u16, height: u16, theme: &Theme) -> Vec<Line<'static>> {
    let dim = Tone::Dim.style(theme);
    let mark = Span::styled(
        format!("{} ", SPINNER[spin % SPINNER.len()]),
        b.now.tone.style(theme),
    );
    let mut lines = vec![said_line(Some(mark), &b.now, width, theme)];
    let rows = usize::from(height).saturating_sub(1).max(1);
    let fixed = 1 + b.notes.len() + usize::from(b.failure.is_some());
    let room = rows.saturating_sub(fixed);
    let shown = if b.bars.len() <= room {
        b.bars.len()
    } else {
        room.saturating_sub(1)
    };
    let name_w = column(b.bars.iter().map(|bar| bar.name.as_str()));
    lines.extend(
        b.bars[..shown]
            .iter()
            .map(|bar| bar_line(bar, name_w, width, theme)),
    );
    if shown < b.bars.len() && room > 0 {
        let more = format!("  +{} more", b.bars.len() - shown);
        lines.push(fit(Line::from(Span::styled(more, dim)), width));
    }
    for note in &b.notes {
        lines.push(fit(
            Line::from(Span::styled(format!("  {note}"), dim)),
            width,
        ));
    }
    if let Some(failure) = &b.failure {
        let line = Line::from(Span::styled(failure.clone(), Tone::Bad.style(theme)));
        lines.push(fit(line, width));
    }
    lines.truncate(rows);
    lines
}

/// The summary: a line per target with its mark, its first failure under a failed one, the
/// verdict, and the tail lines whole.
pub fn summary(s: &Summary, width: u16, theme: &Theme) -> Vec<Line<'static>> {
    let dim = Tone::Dim.style(theme);
    let name_w = column(s.targets.iter().map(|t| t.name.as_str()));
    let mut lines = Vec::new();
    for t in &s.targets {
        let (glyph, tone) = t.mark.glyph();
        let head = vec![
            Span::raw(" "),
            Span::styled(glyph, tone.style(theme)),
            Span::raw(format!(" {}", pad(&t.name, name_w))),
        ];
        lines.push(fold(head, glued(&t.details, " ", theme), width));
        for line in t.failure.iter().flat_map(|failure| failure.lines()) {
            lines.push(fit(Line::from(format!("     {line}")), width));
        }
    }
    lines.extend(s.warnings.iter().map(|line| warned(line, theme)));
    lines.push(said_line(None, &s.verdict, width, theme));
    for (label, text) in &s.tail {
        lines.push(Line::from(vec![
            Span::styled(format!("{label}: "), dim),
            Span::raw(text.clone()),
        ]));
    }
    lines
}

/// A line of a warning, its first word in colour. It is never cut, because a person copies the ID.
fn warned(line: &str, theme: &Theme) -> Line<'static> {
    const WORD: &str = "warning";
    match line.strip_prefix(WORD) {
        Some(rest) => Line::from(vec![
            Span::styled(WORD, Tone::Warn.style(theme).add_modifier(Modifier::BOLD)),
            Span::raw(rest.to_owned()),
        ]),
        None => Line::from(line.to_owned()),
    }
}

fn said_line(mark: Option<Span<'static>>, said: &Said, width: u16, theme: &Theme) -> Line<'static> {
    let mut head: Vec<Span<'static>> = mark.into_iter().collect();
    head.push(Span::styled(
        said.verb.clone(),
        said.tone.style(theme).add_modifier(Modifier::BOLD),
    ));
    for word in &said.words {
        head.push(Span::raw(" "));
        head.push(Span::styled(word.text.clone(), word.tone.style(theme)));
    }
    fold(head, glued(&said.details, SEP, theme), width)
}

fn bar_line(bar: &Bar, name_w: usize, width: u16, theme: &Theme) -> Line<'static> {
    let cells: usize = match width {
        110.. => 30,
        70.. => 16,
        _ => 8,
    };
    let filled = bar.done.map_or(0, |done| {
        // The share is in [0, 1] once clamped, so the cell count fits.
        (done.clamp(0.0, 1.0) * cells as f64).round() as usize
    });
    let head = vec![
        Span::raw(format!("  {} ", pad(&bar.name, name_w))),
        Span::styled("━".repeat(filled), Tone::Accent.style(theme)),
        Span::styled("─".repeat(cells - filled), Style::new().fg(theme.faint())),
    ];
    fold(head, glued(&bar.details, " ", theme), width)
}

/// Each detail as its own group: the first after `first`, the rest after ` · `.
fn glued(details: &[Fact], first: &'static str, theme: &Theme) -> Vec<Vec<Span<'static>>> {
    let dim = Tone::Dim.style(theme);
    details
        .iter()
        .enumerate()
        .map(|(i, d)| {
            vec![
                Span::styled(if i == 0 { first } else { SEP }, dim),
                Span::styled(d.text.clone(), d.tone.style(theme)),
            ]
        })
        .collect()
}

/// `head`, then as many of `groups` as fit in `width`, the last dropped first; a head that alone
/// is too wide is cut.
fn fold(head: Vec<Span<'static>>, groups: Vec<Vec<Span<'static>>>, width: u16) -> Line<'static> {
    let room = usize::from(width).saturating_sub(1);
    let mut used: usize = head.iter().map(Span::width).sum();
    let mut spans = head;
    for group in groups {
        let wide: usize = group.iter().map(Span::width).sum();
        if used + wide > room {
            break;
        }
        used += wide;
        spans.extend(group);
    }
    fit(Line::from(spans), width)
}

/// The line cut to one column less than `width`, so it never wraps and the next redraw finds
/// its rows, with `…` where it was cut.
fn fit(line: Line<'static>, width: u16) -> Line<'static> {
    let room = usize::from(width).saturating_sub(1);
    if line.width() <= room {
        return line;
    }
    let mut left = room.saturating_sub(1);
    let mut spans = Vec::new();
    for span in line.spans {
        let mut text = String::new();
        for c in span.content.chars() {
            let wide = Span::raw(c.to_string()).width();
            if wide > left {
                left = 0;
                break;
            }
            left -= wide;
            text.push(c);
        }
        spans.push(Span::styled(text, span.style));
        if left == 0 {
            break;
        }
    }
    spans.push(Span::raw("…"));
    Line::from(spans)
}

/// The width of a name column: the widest name, up to [`NAME_MAX`].
fn column<'a>(names: impl Iterator<Item = &'a str>) -> usize {
    names
        .map(|n| Span::raw(n).width())
        .max()
        .unwrap_or(0)
        .min(NAME_MAX)
}

/// `name` cut or padded to `w` columns.
fn pad(name: &str, w: usize) -> String {
    let line = fit(
        Line::from(name.to_owned()),
        u16::try_from(w + 1).unwrap_or(u16::MAX),
    );
    let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
    let short = w.saturating_sub(Span::raw(text.as_str()).width());
    format!("{text}{}", " ".repeat(short))
}
