//! The pieces of the box every page gives for its selected row. It is always titled `Details`,
//! with the row's state at the right of its top edge, so a person finds it in the same place on
//! every page. A run that ended has its state in the part that says why it did not pass. Inside
//! it: headings with a rule, text in a block of code with a gutter, a command in its colours with
//! its copy button, and a time held against the usual one in colour and sign.

use super::command::coloured;
use super::{APART, plain};
use crate::fmt;
use crate::theme::{Role, Theme};
use fastgate_status::ShownBy;
use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use std::ops::Range;

/// The title of the box of the selected row, on every page.
pub(crate) const TITLE: &str = "Details";
/// The button of a command. A click on it or on the command's text copies the command, as `c` does.
pub(crate) const COPY: &str = "⧉";
/// The same on a terminal whose font has few signs.
const COPY_PLAIN: &str = "[copy]";
/// The key that copies the command, beside the button.
const COPIES: &str = "c";
/// The button of a run's ID, with its key: a command's button has the same sign, and one line can
/// hold both.
const COPY_ID: &str = "⧉ i";
const COPY_ID_PLAIN: &str = "[copy] i";
/// What stands before each line of a block of code.
pub(crate) const GUTTER: &str = "│ ";
/// The button that follows a link, and the key that does the same.
pub(crate) const OPEN: &str = "[open]";
const OPENS: &str = "o opens";
/// The button that runs the command beside it, here and now.
pub(crate) const TURN_ON: &str = "[turn it on now]";
/// Its key on the row, where Enter opens the row's box.
const ROW_TURNS_ON: &str = "f";

/// A button in the detail's lines. Its text is its place, so drawing and the mouse agree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Button {
    Copy,
    /// Of the ID of the run in view.
    CopyId,
    Open,
    /// Of what is off, by its command.
    TurnOn,
}

impl Button {
    const ALL: [Self; 4] = [Self::Copy, Self::CopyId, Self::Open, Self::TurnOn];

    fn label(self, t: &Theme) -> &'static str {
        match self {
            Self::Copy if t.has_signs() => COPY,
            Self::Copy => COPY_PLAIN,
            Self::CopyId if t.has_signs() => COPY_ID,
            Self::CopyId => COPY_ID_PLAIN,
            Self::Open => OPEN,
            Self::TurnOn => TURN_ON,
        }
    }

    fn is(self, text: &str) -> bool {
        match self {
            Self::Copy => text == COPY || text == COPY_PLAIN,
            Self::CopyId => text == COPY_ID || text == COPY_ID_PLAIN,
            Self::Open => text == OPEN,
            Self::TurnOn => text == TURN_ON,
        }
    }

    /// The key that does the same, said dim beside the button, when the button does not say it.
    fn key(self) -> &'static str {
        match self {
            Self::Copy => COPIES,
            Self::CopyId => "",
            Self::Open => OPENS,
            Self::TurnOn => "Enter",
        }
    }

    /// The button in a row of a list, with the key that does the same there.
    pub(crate) fn in_row(self, t: &Theme) -> Vec<Span<'static>> {
        let mut spans = self.spans(t, false);
        let key = match self {
            Self::TurnOn => ROW_TURNS_ON,
            _ => self.key(),
        };
        spans.extend([Span::raw(" "), t.span(Role::Dim, key)]);
        spans
    }

    /// The button with its key where `both` have room.
    pub(crate) fn spans(self, t: &Theme, both: bool) -> Vec<Span<'static>> {
        let label = Span::styled(self.label(t), t.style(Role::Accent).patch(t.bold()));
        let mut spans = vec![label];
        if both && !self.key().is_empty() {
            spans.extend([Span::raw(" "), t.span(Role::Dim, self.key())]);
        }
        spans
    }
}

/// A run's ID, which a click copies, and its copy button.
pub(crate) fn run_id(t: &Theme, id: &str) -> Vec<Span<'static>> {
    let mut spans = clickable(Button::CopyId, Line::raw(id.to_owned()));
    spans.push(Span::raw(" ".repeat(APART)));
    spans.extend(Button::CopyId.spans(t, true));
    spans
}

/// The line of a run's ID with its name in `names` cells.
pub(crate) fn run_id_line(t: &Theme, id: &str, room: (u16, u16)) -> Line<'static> {
    named_id_line(t, ("Run ID", id), room)
}

/// The same under another name. In a narrow box the name gives way first, and then the end of the
/// ID, so the button is always there to click.
pub(crate) fn named_id_line(
    t: &Theme,
    (name, id): (&str, &str),
    (width, names): (u16, u16),
) -> Line<'static> {
    let beside = |names| super::label(t, name, names, run_id(t, id));
    let close = u16::try_from(name.len() + 1).unwrap_or(names);
    [beside(names), beside(close), Line::from(run_id(t, id))]
        .into_iter()
        .find(|line| line.width() <= usize::from(width))
        .unwrap_or_else(|| {
            let mut spans = Button::CopyId.spans(t, true);
            spans.push(Span::raw(" "));
            spans.extend(clickable(Button::CopyId, Line::raw(id.to_owned())));
            Line::from(spans)
        })
}

/// Which run showed something and with which version of fastgate, the ID first, so it is never cut.
/// `copies`: the ID has its copy button, because `i` copies this one.
pub(crate) fn shown_by(t: &Theme, by: Option<&ShownBy>, copies: bool) -> Vec<Span<'static>> {
    let Some(by) = by else {
        return vec![t.span(Role::Dim, fmt::UNKNOWN)];
    };
    let version = format!("by {}", by.fastgate);
    match &by.short_id {
        Some(id) => {
            let mut spans = match copies {
                true => run_id(t, id),
                false => vec![Span::raw(id.clone())],
            };
            spans.push(Span::raw(format!("  {version}")));
            spans
        }
        None => vec![
            Span::raw(version),
            t.span(Role::Dim, ", its run is no longer kept"),
        ],
    }
}

/// Stands, without a cell of its own, before and after the text that belongs to this button on its
/// line, so the mouse finds the text where it is drawn. No other empty span has either look.
fn mark(which: Button) -> Span<'static> {
    let look = match which {
        Button::CopyId => Modifier::HIDDEN | Modifier::DIM,
        Button::Copy | Button::Open | Button::TurnOn => Modifier::HIDDEN,
    };
    Span::styled("", Style::new().add_modifier(look))
}

/// A text as a part of its line that a click copies, as a click on the button does.
fn clickable(which: Button, text: Line<'static>) -> Vec<Span<'static>> {
    let mut spans = vec![mark(which)];
    spans.extend(text.spans);
    spans.push(mark(which));
    spans
}

/// The command in its colours, in lines that a click copies.
pub(crate) fn text(t: &Theme, command: &str, width: u16) -> Vec<Line<'static>> {
    let lines = coloured(t, command, width).into_iter();
    let marked = |line| Line::from(clickable(Button::Copy, line));
    lines.map(marked).collect()
}

/// Stands, without a cell of its own, at the start of a line that names a part.
fn names_a_part() -> Span<'static> {
    let look = Modifier::HIDDEN | Modifier::BOLD;
    Span::styled("", Style::new().add_modifier(look))
}

/// The name of a part, bold on a line of its own. What it has to say stands in the lines under
/// it. [`ruled`] draws the rule over it, where it has an empty line before it.
pub(crate) fn heading(t: &Theme, name: &str, width: u16) -> Line<'static> {
    let name = fmt::fit(name, usize::from(width));
    titled(vec![Span::styled(name, t.bold())])
}

/// A line that names a part with words of its own look.
pub(crate) fn titled(words: Vec<Span<'static>>) -> Line<'static> {
    Line::from_iter([names_a_part()].into_iter().chain(words))
}

/// Whether the line names a part.
pub(crate) fn is_name(line: &Line<'_>) -> bool {
    line.spans.first() == Some(&names_a_part())
}

/// Makes each empty line before the name of a part a rule across the box. No rule has a word in
/// it.
pub(crate) fn ruled(t: &Theme, lines: &mut [Line<'static>], width: u16) {
    for at in 1..lines.len() {
        if is_name(&lines[at]) && lines[at - 1].width() == 0 {
            let rule = "─".repeat(usize::from(width));
            lines[at - 1] = Line::from(t.span(Role::Dim, rule));
        }
    }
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
#[derive(Clone, Copy)]
pub(crate) enum Shown<'a> {
    Command {
        text: &'a str,
        /// What a person should know before running it, such as that its worktree is gone.
        note: Option<&'a str>,
    },
    Nothing(&'a str),
}

impl Shown<'_> {
    /// The command's own lines, wrapped at its words so no part of it is cut, and its note under
    /// them; or why there is none.
    pub(crate) fn lines(&self, t: &Theme, width: u16) -> Vec<Line<'static>> {
        self.with(t, width, None)
    }

    /// The same, with a button behind the command and before its note.
    fn with(&self, t: &Theme, width: u16, button: Option<Button>) -> Vec<Line<'static>> {
        let (mut lines, under) = match *self {
            Self::Nothing(why) => (Vec::new(), Some(why)),
            Self::Command {
                text: command,
                note,
            } => (text(t, command, width), note),
        };
        if let Some(which) = button {
            lines = pressed(t, lines, which, (width, 0));
        }
        let under = under.map(|under| super::wrapped(t, Role::Dim, under, width));
        lines.extend(under.into_iter().flatten());
        lines
    }
}

/// A command under a heading, its copy button and the key that copies it behind its end.
pub(crate) fn command(t: &Theme, name: &str, shown: Shown<'_>, width: u16) -> Vec<Line<'static>> {
    let mut lines = vec![heading(t, name, width)];
    let button = match shown {
        Shown::Nothing(_) => None,
        Shown::Command { .. } => Some(Button::Copy),
    };
    lines.extend(shown.with(t, width, button));
    lines
}

/// The lines with this button and its key behind the last one, or on a line of their own where
/// they do not fit there. Where even that is too narrow for both, the key gives way. A line of
/// its own starts after `names` cells.
pub(crate) fn pressed(
    t: &Theme,
    mut lines: Vec<Line<'static>>,
    which: Button,
    (width, names): (u16, u16),
) -> Vec<Line<'static>> {
    let wide = |spans: &[Span<'_>]| spans.iter().map(Span::width).sum::<usize>();
    let width = usize::from(width);
    let both = which.spans(t, true);
    match lines.last_mut() {
        Some(last) if last.width() + APART + wide(&both) <= width => {
            last.push_span(Span::raw(" ".repeat(APART)));
            last.spans.extend(both);
        }
        _ => {
            let room = width.saturating_sub(names.into());
            let button = which.spans(t, wide(&both) <= room);
            lines.push(super::label(t, "", names, button));
        }
    }
    lines
}

/// The heading, then what the link leads to with its button and its key behind; or the heading
/// and why there is nothing to open.
pub(crate) fn link(
    t: &Theme,
    name: &str,
    to: Result<&str, &str>,
    width: u16,
) -> Vec<Line<'static>> {
    let mut lines = vec![heading(t, name, width)];
    lines.extend(match to {
        Ok(said) => {
            let said = super::wrapped(t, Role::Text, said, width);
            pressed(t, said, Button::Open, (width, 0))
        }
        Err(why) => super::wrapped(t, Role::Dim, why, width),
    });
    lines
}

/// A box with fewer rows than this has a command on one line where it fits, so the lines above
/// it keep their rows.
pub(crate) const SHORT: u16 = 6;

/// As [`command`] in a box of `rows`: in a short one, on one line where the whole command, its
/// button and its key fit, as `Run it again  fastgate run web  ⧉ c`.
pub(crate) fn command_in(
    t: &Theme,
    name: &str,
    shown: Shown<'_>,
    (width, rows): (u16, u16),
) -> Vec<Line<'static>> {
    let Shown::Command {
        text: said,
        note: None,
    } = shown
    else {
        return command(t, name, shown, width);
    };
    let name_in = t.span(Role::Dim, format!("{name}  "));
    if let Some(one) = on_one(t, name_in, said, width).filter(|_| rows < SHORT) {
        return vec![one];
    }
    command(t, name, shown, width)
}

/// The command after `name` with its button and its key, where all of it fits one line.
pub(crate) fn on_one(
    t: &Theme,
    name: Span<'static>,
    command: &str,
    width: u16,
) -> Option<Line<'static>> {
    let mut lines = text(t, command, width).into_iter();
    let (whole, more) = (lines.next()?, lines.next());
    let mut line = Line::from(name);
    line.spans.extend(whole.spans);
    line.push_span(Span::raw(" ".repeat(APART)));
    line.spans.extend(Button::Copy.spans(t, true));
    (more.is_none() && line.width() <= usize::from(width)).then_some(line)
}

/// The cells of the `which` button on this line, and of its key beside it, when it has one.
pub(crate) fn button(line: &Line<'_>, which: Button) -> Option<Range<u16>> {
    let at = line.spans.iter().position(|span| which.is(&span.content))?;
    let keyed = line.spans.get(at + 2);
    let ends = match keyed.is_some_and(|span| span.content == which.key()) {
        true => at + 3,
        false => at + 1,
    };
    cells(line, at..ends)
}

/// The cells of the text on this line that the `which` button copies, when it holds one.
pub(crate) fn copied(line: &Line<'_>, which: Button) -> Option<Range<u16>> {
    let marks = |span: &Span<'_>| *span == mark(which);
    let from = line.spans.iter().position(marks)?;
    let to = line.spans.iter().rposition(marks)?;
    cells(line, from..to)
}

/// The cells that these spans of the line take.
fn cells(line: &Line<'_>, spans: Range<usize>) -> Option<Range<u16>> {
    let wide = |spans: &[Span<'_>]| spans.iter().map(Span::width).sum::<usize>();
    let from = u16::try_from(wide(&line.spans[..spans.start])).ok()?;
    let to = u16::try_from(wide(&line.spans[..spans.end])).ok()?;
    Some(from..to)
}

/// The button of `lines` under `at`, drawn in `inner` from line `top` on. The text of a command
/// or an ID belongs to its copy button.
pub(crate) fn on_button(
    inner: Rect,
    lines: &[Line<'_>],
    top: usize,
    at: Position,
) -> Option<Button> {
    if !inner.contains(at) {
        return None;
    }
    let line = lines.get(usize::from(at.y - inner.y) + top)?;
    let x = at.x - inner.x;
    let over = |cells: Option<Range<u16>>| cells.is_some_and(|cells| cells.contains(&x));
    let text = |which: &Button| over(copied(line, *which));
    let hit = |which: &Button| over(button(line, *which));
    let mut all = Button::ALL.into_iter();
    all.clone().find(text).or_else(|| all.find(hit))
}

/// Shows on the screen what a click copies, and with which button, for `lines` drawn in `inner`
/// from line `top` on, when `over`, the button under the mouse, copies.
pub(crate) fn highlight(
    t: &Theme,
    buf: &mut Buffer,
    inner: Rect,
    (lines, top): (&[Line<'_>], usize),
    over: Option<Button>,
) {
    let Some(which) = over.filter(|which| matches!(which, Button::Copy | Button::CopyId)) else {
        return;
    };
    for (y, line) in (inner.y..inner.bottom()).zip(lines.iter().skip(top)) {
        for cells in [copied(line, which), button(line, which)]
            .into_iter()
            .flatten()
        {
            let lit = Rect::new(inner.x + cells.start, y, cells.end - cells.start, 1);
            buf.set_style(lit.intersection(inner), t.hovered());
        }
    }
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
    fn a_command_has_a_heading_and_its_button_and_key_behind_its_text() {
        let t = t();
        let shown = Shown::Command {
            text: "fastgate run tui --filter theme::",
            note: None,
        };
        let lines = command(&t, "Run it again", shown, 50);
        assert_eq!(
            texts(&lines),
            ["Run it again", "fastgate run tui --filter theme::  ⧉ c",]
        );
        assert_eq!(button(&lines[0], Button::Copy), None);
        assert_eq!(copied(&lines[0], Button::Copy), None);
        assert_eq!(copied(&lines[1], Button::Copy), Some(0..33));
        assert_eq!(button(&lines[1], Button::Copy), Some(35..38));
    }

    #[test]
    fn a_rule_stands_over_the_name_of_a_part_and_has_no_word_in_it() {
        let t = t();
        let mut lines = vec![
            Line::raw("Time  8s"),
            Line::default(),
            heading(&t, "What it used", 14),
            Line::raw("Idle  4%"),
            Line::default(),
            Line::raw("Usual  7s"),
            heading(&t, "A name of many words", 14),
        ];
        ruled(&t, &mut lines, 14);
        let rule = "─".repeat(14);
        let ruled = [
            "Time  8s",
            &rule,
            "What it used",
            "Idle  4%",
            "",
            "Usual  7s",
            "A name of man…",
        ];
        assert_eq!(texts(&lines), ruled);
    }

    #[test]
    fn a_console_without_the_icon_has_the_button_in_words() {
        let shown = Shown::Command {
            text: "fastgate gate",
            note: None,
        };
        let lines = command(&t().on_console(), "Run it again", shown, 40);
        assert_eq!(texts(&lines)[1], "fastgate gate  [copy] c");
        assert_eq!(button(&lines[1], Button::Copy), Some(15..23));
    }

    #[test]
    fn a_command_on_one_line_is_clicked_on_its_text_and_button_and_not_on_its_name() {
        let shown = Shown::Command {
            text: "fastgate gate",
            note: None,
        };
        let lines = command_in(&t(), "Run it again", shown, (60, 1));
        assert_eq!(texts(&lines), ["Run it again  fastgate gate  ⧉ c"]);
        let inner = Rect::new(5, 2, 60, 1);
        let hits = |x: u16| on_button(inner, &lines, 0, Position::new(5 + x, 2));
        let copies: Vec<u16> = (0..60).filter(|x| hits(*x).is_some()).collect();
        let expected: Vec<u16> = (14..27).chain(29..32).collect();
        assert_eq!(copies, expected);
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
                "Run it again",
                "fastgate run cli --filter",
                "frame::events --no-cache",
                "⧉ c",
                "Its worktree is gone.",
            ]
        );
        for line in &lines {
            assert!(line.width() <= 28, "{line}");
        }
        let narrow = command(&t, "Run it again", shown, 2);
        assert!(texts(&narrow).contains(&"⧉".to_owned()), "{narrow:?}");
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
