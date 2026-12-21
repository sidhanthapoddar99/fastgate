//! The pieces of the box every page gives for its selected row. It is always titled `Details`,
//! with the row's state at the right of its top edge, so a person finds it in the same place on
//! every page. Inside it: headings with a rule, text and commands in a block of code with a
//! gutter, a command's copy button, and a time held against the usual one in colour and sign.

use super::{APART, plain};
use crate::fmt;
use crate::theme::{Role, Theme};
use ratatui::text::{Line, Span};

/// The title of the box of the selected row, on every page.
pub(crate) const TITLE: &str = "Details";
/// The button at the end of a command's heading. A click on it copies the command, as `c` does.
pub(crate) const COPY: &str = "[copy]";
/// The key that copies the command, beside the button.
pub(crate) const KEY: &str = "c copies";
/// What stands before each line of a block of code.
pub(crate) const GUTTER: &str = "│ ";
/// The button that follows a link, and the key that does the same.
pub(crate) const OPEN: &str = "[open]";
const OPENS: &str = "o opens";

/// A button in the detail's lines. Its text is its place, so drawing and the mouse agree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Button {
    Copy,
    Open,
}

impl Button {
    const ALL: [Self; 2] = [Self::Copy, Self::Open];

    fn label(self) -> &'static str {
        match self {
            Self::Copy => COPY,
            Self::Open => OPEN,
        }
    }
}

/// `── Run it again ──────`: a rule across the box with a section's name in it.
pub(crate) fn heading(t: &Theme, name: &str, width: u16) -> Line<'static> {
    ruled(t, name, Vec::new(), width)
}

/// A heading with `right` at the end of its rule, such as a button or a short note.
pub(crate) fn ruled(t: &Theme, name: &str, right: Vec<Span<'static>>, width: u16) -> Line<'static> {
    let right_cells: usize = right.iter().map(Span::width).sum();
    let end = match right_cells {
        0 => 0,
        cells => cells + 1,
    };
    let name = fmt::fit(name, usize::from(width).saturating_sub(4 + end));
    let rest = usize::from(width).saturating_sub(fmt::cells(&name) + 4 + end);
    let mut spans = vec![
        t.span(Role::Dim, "── "),
        Span::styled(name, t.bold()),
        t.span(Role::Dim, format!(" {}", "─".repeat(rest))),
    ];
    if end > 0 {
        spans.push(Span::raw(" "));
        spans.extend(right);
    }
    Line::from(spans)
}

/// What the row is, in bold over the box's first lines, where a page would otherwise name it in a
/// title: a sentence such as what a project wrote, or a name such as an agent's.
pub(crate) fn lead(t: &Theme, text: &str, width: u16) -> Vec<Line<'static>> {
    let mut lines = super::wrapped(t, Role::Text, text, width);
    for span in lines.iter_mut().flat_map(|l| l.spans.iter_mut()) {
        span.style = span.style.patch(t.bold());
    }
    lines
}

/// The lines in a block of code, each broken at words where it is wider than the block, never
/// cut. A broken line keeps the indent of its first piece, so a laid-out value keeps its shape.
pub(crate) fn code(t: &Theme, lines: &[String], width: u16) -> Vec<Line<'static>> {
    let room = width.saturating_sub(2);
    let gutter = |piece: String| Line::from(vec![t.span(Role::Dim, GUTTER), Span::raw(piece)]);
    lines
        .iter()
        .flat_map(|line| indented(t, line, room))
        .map(gutter)
        .collect()
}

/// One line in pieces of `width` cells, each after the line's own indent.
fn indented(t: &Theme, line: &str, width: u16) -> Vec<String> {
    let text = line.trim_start();
    let indent = &line[..line.len() - text.len()];
    let room = width.saturating_sub(u16::try_from(fmt::cells(indent)).unwrap_or(width));
    let pieces = super::wrapped(t, Role::Text, text, room.max(8));
    let pieces = pieces
        .into_iter()
        .map(|piece| format!("{indent}{}", plain(&piece.spans)));
    let pieces: Vec<String> = pieces.collect();
    match pieces.is_empty() {
        true => vec![String::new()],
        false => pieces,
    }
}

/// Lines that stay together. Those with the highest number go first when room is short.
pub(crate) type Part = (u8, Vec<Line<'static>>);

/// Drops whole parts until the rest fits in `rows`, and sets them apart with an empty line when
/// there is room for that. Parts keep their order.
pub(crate) fn fitted(mut parts: Vec<Part>, rows: usize) -> Vec<Line<'static>> {
    parts.retain(|(_, lines)| !lines.is_empty());
    let count = |parts: &[Part]| parts.iter().map(|(_, lines)| lines.len()).sum::<usize>();
    while count(&parts) > rows && parts.len() > 1 {
        let last = (0..parts.len()).max_by_key(|at| parts[*at].0);
        parts.remove(last.unwrap_or(0));
    }
    let apart = count(&parts) + parts.len() <= rows + 1;
    let mut lines = Vec::new();
    for (_, part) in parts {
        if apart && !lines.is_empty() {
            lines.push(Line::default());
        }
        lines.extend(part);
    }
    lines.truncate(rows);
    lines
}

/// What a command block shows: the command, or why there is none.
pub(crate) enum Shown<'a> {
    Command {
        text: &'a str,
        /// What a person should know before running it, such as that its worktree is gone.
        note: Option<&'a str>,
    },
    Nothing(&'a str),
}

/// A command under a heading with its copy button and the key that copies it, in a block of code
/// of its own lines, wrapped at its words so no part of it is cut. Where the box is too narrow
/// for both, the button stays and the key gives way.
pub(crate) fn command(t: &Theme, name: &str, shown: Shown<'_>, width: u16) -> Vec<Line<'static>> {
    let (text, note) = match shown {
        Shown::Nothing(why) => {
            let mut lines = vec![heading(t, name, width)];
            lines.extend(super::wrapped(t, Role::Dim, why, width));
            return lines;
        }
        Shown::Command { text, note } => (text, note),
    };
    let mut lines = vec![pressed(t, name, (Button::Copy, KEY), width)];
    let block = code(t, &[text.to_owned()], width);
    lines.extend(block.into_iter().map(|mut line| {
        // The gutter keeps its own look; the command is bold.
        for span in line.spans.iter_mut().skip(1) {
            span.style = t.bold().patch(span.style);
        }
        line
    }));
    if let Some(note) = note {
        lines.extend(super::wrapped(t, Role::Dim, note, width));
    }
    lines
}

/// The heading `name` with its button at the end of the rule, and the key that does the same
/// where both fit.
fn pressed(t: &Theme, name: &str, (which, key): (Button, &str), width: u16) -> Line<'static> {
    let label = which.label();
    let least = fmt::cells(name) + 4 + 1;
    let both = least + fmt::cells(label) + 1 + fmt::cells(key) <= usize::from(width);
    let mut button = vec![Span::styled(label, t.style(Role::Accent).patch(t.bold()))];
    if both {
        button.push(Span::raw(" "));
        button.push(t.span(Role::Dim, key.to_owned()));
    }
    ruled(t, name, button, width)
}

/// `── Open the run ──── [open] o opens`, then what the link leads to; or the heading and why
/// there is nothing to open.
pub(crate) fn link(
    t: &Theme,
    name: &str,
    to: Result<&str, &str>,
    width: u16,
) -> Vec<Line<'static>> {
    match to {
        Ok(said) => {
            let mut lines = vec![pressed(t, name, (Button::Open, OPENS), width)];
            lines.extend(super::wrapped(t, Role::Text, said, width));
            lines
        }
        Err(why) => {
            let mut lines = vec![heading(t, name, width)];
            lines.extend(super::wrapped(t, Role::Dim, why, width));
            lines
        }
    }
}

/// A box with fewer rows than this has a command on one line where it fits, so the lines above
/// it keep their rows.
pub(crate) const SHORT: u16 = 6;

/// As [`command`] in a box of `rows`: in a short one, on one line where the whole command, its
/// button and its key fit, as `Run it again  fastgate run web  [copy] c copies`.
pub(crate) fn command_in(
    t: &Theme,
    name: &str,
    shown: Shown<'_>,
    (width, rows): (u16, u16),
) -> Vec<Line<'static>> {
    let Shown::Command { text, note: None } = shown else {
        return command(t, name, shown, width);
    };
    let button = Span::styled(COPY, t.style(Role::Accent).patch(t.bold()));
    let one = Line::from(vec![
        t.span(Role::Dim, format!("{name}  ")),
        Span::styled(text.to_owned(), t.bold()),
        Span::raw("  "),
        button,
        Span::raw(" "),
        t.span(Role::Dim, KEY),
    ]);
    match rows < SHORT && one.width() <= usize::from(width) {
        true => vec![one],
        false => command(t, name, shown, width),
    }
}

/// The cells of the `which` button on this line, when it has one.
pub(crate) fn button(line: &Line<'_>, which: Button) -> Option<std::ops::Range<u16>> {
    let mut x = 0usize;
    for span in &line.spans {
        let cells = span.width();
        if span.content == which.label() {
            let at = u16::try_from(x).ok()?;
            return Some(at..at + u16::try_from(cells).ok()?);
        }
        x += cells;
    }
    None
}

/// The button of `lines` under `at`, drawn in `inner` from line `top` on.
pub(crate) fn on_button(
    inner: ratatui::layout::Rect,
    lines: &[Line<'_>],
    top: usize,
    at: ratatui::layout::Position,
) -> Option<Button> {
    if !inner.contains(at) {
        return None;
    }
    let line = lines.get(usize::from(at.y - inner.y) + top)?;
    let x = at.x - inner.x;
    let hit = |which: &Button| button(line, *which).is_some_and(|cells| cells.contains(&x));
    Button::ALL.into_iter().find(hit)
}

/// How a time stands against the usual one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Pace {
    Slower,
    Faster,
    /// About the usual time, or nothing to hold it against.
    Even,
}

impl Pace {
    /// The sign that says it without colour, and the colour.
    pub(crate) fn marked(self) -> (&'static str, Role) {
        match self {
            Self::Slower => ("▲ ", Role::Warn),
            Self::Faster => ("▼ ", Role::Ok),
            Self::Even => ("", Role::Dim),
        }
    }
}

/// `26s` bold, then `▲ 6s more than the usual 19s` in the colour of its pace, broken at words.
pub(crate) fn timed(
    t: &Theme,
    took: &str,
    against: Option<(Pace, String)>,
    width: u16,
) -> Vec<Line<'static>> {
    let mut spans = vec![Span::styled(took.to_owned(), t.bold())];
    if let Some((pace, text)) = against.filter(|(_, text)| !text.is_empty()) {
        let (sign, role) = pace.marked();
        spans.push(Span::raw(" ".repeat(APART)));
        spans.push(t.span(role, format!("{sign}{text}")));
    }
    flowed(spans, width)
}

/// Spans over several lines, broken at their words, each word keeping its span's look. A word
/// longer than a line is broken inside.
pub(crate) fn flowed(spans: Vec<Span<'static>>, width: u16) -> Vec<Line<'static>> {
    let width = usize::from(width.max(1));
    let mut lines: Vec<Line<'static>> = Vec::new();
    let mut line = Line::default();
    for span in spans {
        let style = span.style;
        // Spaces between spans stay as they are where they fall inside a line.
        if span.content.trim().is_empty() {
            if line.width() > 0 && line.width() + span.width() < width {
                line.push_span(span);
            }
            continue;
        }
        for (n, word) in span.content.split(' ').enumerate() {
            if word.is_empty() {
                continue;
            }
            let space = usize::from(n > 0 && line.width() > 0 && !ends_in_space(&line));
            if line.width() > 0 && line.width() + space + fmt::cells(word) > width {
                lines.push(trimmed(std::mem::take(&mut line)));
            } else if space == 1 {
                line.push_span(Span::styled(" ", style));
            }
            for (k, piece) in super::broken(word, u16::try_from(width).unwrap_or(u16::MAX))
                .into_iter()
                .enumerate()
            {
                if k > 0 {
                    lines.push(std::mem::take(&mut line));
                }
                line.push_span(Span::styled(piece, style));
            }
        }
    }
    if line.width() > 0 {
        lines.push(trimmed(line));
    }
    lines
}

fn ends_in_space(line: &Line<'_>) -> bool {
    line.spans.last().is_some_and(|s| s.content.ends_with(' '))
}

/// The line without the spaces at its end.
fn trimmed(mut line: Line<'static>) -> Line<'static> {
    while let Some(last) = line.spans.last_mut() {
        let kept = last.content.trim_end().to_owned();
        if kept.is_empty() {
            line.spans.pop();
            continue;
        }
        last.content = kept.into();
        break;
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::Scheme;

    fn t() -> Theme {
        Theme::exact(Scheme::Violet)
    }

    fn texts(lines: &[Line<'_>]) -> Vec<String> {
        lines.iter().map(|l| plain(&l.spans)).collect()
    }

    #[test]
    fn a_command_has_a_heading_with_its_button_and_key_then_its_block() {
        let t = t();
        let shown = Shown::Command {
            text: "fastgate run tui --filter theme::",
            note: None,
        };
        let lines = command(&t, "Run it again", shown, 50);
        assert_eq!(
            texts(&lines),
            [
                "── Run it again ────────────────── [copy] c copies",
                "│ fastgate run tui --filter theme::",
            ]
        );
        assert_eq!(button(&lines[0], Button::Copy), Some(35..41));
        assert!(
            lines[1].spans[1]
                .style
                .add_modifier
                .contains(ratatui::style::Modifier::BOLD)
        );
    }

    #[test]
    fn a_long_command_wraps_at_words_and_a_narrow_box_keeps_the_button() {
        let t = t();
        let shown = Shown::Command {
            text: "fastgate run cli --filter frame::events --no-cache",
            note: Some("Its worktree is gone."),
        };
        let lines = command(&t, "Run it again", shown, 28);
        assert_eq!(
            texts(&lines),
            [
                "── Run it again ───── [copy]",
                "│ fastgate run cli --filter",
                "│ frame::events --no-cache",
                "Its worktree is gone.",
            ]
        );
        for line in &lines {
            assert!(line.width() <= 28, "{line}");
        }
    }

    #[test]
    fn nothing_to_run_says_why_and_has_no_button() {
        let lines = command(
            &t(),
            "Run it",
            Shown::Nothing("This cause kept no command."),
            40,
        );
        assert_eq!(texts(&lines)[1], "This cause kept no command.");
        assert!(lines.iter().all(|l| button(l, Button::Copy).is_none()));
    }

    #[test]
    fn a_time_is_bold_and_its_pace_has_a_sign_and_a_colour() {
        let t = t();
        let slower = timed(
            &t,
            "26s",
            Some((Pace::Slower, "6s more than the usual 19s".into())),
            60,
        );
        assert_eq!(texts(&slower), ["26s  ▲ 6s more than the usual 19s"]);
        assert_eq!(slower[0].spans[2].style, t.style(Role::Warn));
        let faster = timed(
            &t,
            "12s",
            Some((Pace::Faster, "7s less than the usual 19s".into())),
            60,
        );
        assert_eq!(texts(&faster), ["12s  ▼ 7s less than the usual 19s"]);
        assert_eq!(faster[0].spans[2].style, t.style(Role::Ok));
        let even = timed(
            &t,
            "19s",
            Some((Pace::Even, "about the usual 19s".into())),
            60,
        );
        assert_eq!(texts(&even), ["19s  about the usual 19s"]);
        assert_eq!(even[0].spans[2].style, t.style(Role::Dim));
        let plain_theme = Theme::plain(Scheme::Violet);
        let kept = timed(
            &plain_theme,
            "26s",
            Some((Pace::Slower, "6s more".into())),
            60,
        );
        assert_eq!(
            texts(&kept),
            ["26s  ▲ 6s more"],
            "the sign says it without colour"
        );
    }

    #[test]
    fn spans_break_at_words_and_keep_their_looks() {
        let t = t();
        let lines = flowed(
            vec![
                Span::styled("26s", t.bold()),
                Span::raw("  "),
                t.span(Role::Warn, "▲ 6s more than the usual 19s"),
            ],
            14,
        );
        assert_eq!(texts(&lines), ["26s  ▲ 6s more", "than the usual", "19s"]);
        assert_eq!(lines[1].spans[0].style, t.style(Role::Warn));
    }
}
