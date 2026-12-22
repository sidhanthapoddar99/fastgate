//! Pieces of lines that every page uses: a label with its value, a line with a right edge, two
//! halves, text cut to a width, and the words for what is not known. Bars and strips are beside
//! it. `width` is always a count of columns.

pub(crate) mod bar;
pub(crate) mod chart;
pub(crate) mod details;
pub(crate) mod highlight;
pub(crate) mod legend;
pub(crate) mod panel;
pub(crate) mod popup;
pub(crate) mod stacks;
pub(crate) mod strip;

use crate::cx::Gap;
use crate::fmt::{self, UNKNOWN};
use crate::pages::Side;
use crate::theme::{Role, Theme};
use ratatui::style::Style;
use ratatui::text::{Line, Span};

/// At least this many columns between two texts on one line.
pub(crate) const APART: usize = 2;

/// A dim name in a column of `width`, and its value.
pub(crate) fn label(t: &Theme, name: &str, width: u16, value: Vec<Span<'static>>) -> Line<'static> {
    let width = usize::from(width);
    let name = fmt::fit(name, width);
    let pad = width - fmt::cells(&name);
    let mut spans = vec![t.span(Role::Dim, name), Span::raw(" ".repeat(pad))];
    spans.extend(value);
    Line::from(spans)
}

/// A name with its text beside it, and the text's next lines under it. `names`: the name's cells.
pub(crate) fn told(
    t: &Theme,
    name: &str,
    text: &str,
    width: u16,
    names: u16,
) -> Vec<Line<'static>> {
    let lines = wrapped(t, Role::Text, text, width.saturating_sub(names));
    match lines.is_empty() {
        true => vec![label(t, name, names, Vec::new())],
        false => under(t, (name, names), lines),
    }
}

/// The first line beside its name, the others under it in the same column.
pub(crate) fn under(
    t: &Theme,
    (name, names): (&str, u16),
    lines: Vec<Line<'static>>,
) -> Vec<Line<'static>> {
    let named = lines.into_iter().enumerate().map(|(at, line)| {
        let name = if at == 0 { name } else { "" };
        label(t, name, names, line.spans)
    });
    named.collect()
}

/// As [`told`], in at most `most` lines. The last one says that there is more.
pub(crate) fn told_in(
    t: &Theme,
    (name, text): (&str, &str),
    (width, names): (u16, u16),
    most: usize,
) -> Vec<Line<'static>> {
    let mut lines = told(t, name, text, width, names);
    let cut = lines.len() > most;
    lines.truncate(most);
    if let Some(last) = lines.last_mut().filter(|_| cut) {
        last.push_span(t.span(Role::Text, "…"));
    }
    lines
}

/// The key that copies what stands on the same line.
pub(crate) const COPIES: &str = "c copies it";

/// A command under its name, and the key that copies it.
pub(crate) fn command(
    t: &Theme,
    (name, names): (&str, u16),
    command: String,
    width: u16,
    short: bool,
) -> Line<'static> {
    let hint = if short { "c copies" } else { COPIES };
    let left = label(t, name, names, vec![Span::styled(command, t.bold())]);
    ends(left, Line::from(t.span(Role::Dim, hint)), width)
}

/// A command and the key that copies it, on one line where it fits. A longer one wraps at its
/// words under its name, so no part of it is cut, and the key follows its end.
pub(crate) fn commands(
    t: &Theme,
    (name, names): (&str, u16),
    command: String,
    width: u16,
    short: bool,
) -> Vec<Line<'static>> {
    let hint = if short { "c copies" } else { COPIES };
    let whole = usize::from(names) + crate::fmt::cells(&command) + APART + crate::fmt::cells(hint);
    if whole <= usize::from(width) {
        return vec![self::command(t, (name, names), command, width, short)];
    }
    let mut lines: Vec<Line<'static>> = told(t, name, &command, width, names)
        .into_iter()
        .map(|mut line| {
            // The name keeps its look; the command's words are bold.
            for span in line.spans.iter_mut().skip(2) {
                span.style = t.bold().patch(span.style);
            }
            line
        })
        .collect();
    match lines.last_mut() {
        Some(last) if last.width() + APART + crate::fmt::cells(hint) <= usize::from(width) => {
            last.push_span(Span::raw(" ".repeat(APART)));
            last.push_span(t.span(Role::Dim, hint));
        }
        _ => lines.push(label(t, "", names, vec![t.span(Role::Dim, hint)])),
    }
    lines
}

/// `left`, and `right` so that it ends at `width`. `left` is cut first.
pub(crate) fn ends(left: Line<'static>, right: Line<'static>, width: u16) -> Line<'static> {
    let taken = right.width();
    if taken == 0 {
        return cut(left, width);
    }
    let Some(room) = usize::from(width).checked_sub(taken + APART) else {
        return filled(right, width, Side::Right);
    };
    let mut line = filled(left, u16::try_from(room).unwrap_or(width), Side::Left);
    line.push_span(Span::raw(" ".repeat(APART)));
    join(&mut line, right);
    line
}

/// Two halves: `right` starts at column `at`, and `left` is cut two columns before it.
pub(crate) fn halves(
    left: Vec<Line<'static>>,
    right: Vec<Line<'static>>,
    at: u16,
) -> Vec<Line<'static>> {
    let room = at.saturating_sub(2);
    let rows = left.len().max(right.len());
    let (mut left, mut right) = (left.into_iter(), right.into_iter());
    (0..rows)
        .map(|_| {
            let mut line = filled(left.next().unwrap_or_default(), room, Side::Left);
            if let Some(right) = right.next() {
                line.push_span(Span::raw(" ".repeat(usize::from(at - room))));
                join(&mut line, right);
            }
            line
        })
        .collect()
}

/// Adds a line to the end of another, keeping its colours.
fn join(line: &mut Line<'static>, more: Line<'static>) {
    let style = more.style;
    for mut span in more.spans {
        span.style = style.patch(span.style);
        line.push_span(span);
    }
}

/// The line when it fits, else as much of it as leaves room for `…`.
pub(crate) fn cut(line: Line<'static>, width: u16) -> Line<'static> {
    let width = usize::from(width);
    if line.width() <= width {
        return line;
    }
    let mut out = Line::default().style(line.style);
    let mut left = width.saturating_sub(1);
    for span in line.spans {
        if span.width() <= left {
            left -= span.width();
            out.push_span(span);
            continue;
        }
        // The mark takes a column, also when this span alone would just fit.
        let room = if width == 0 { 0 } else { left + 1 };
        let text = fmt::fit(&format!("{}…", span.content), room);
        out.push_span(Span::styled(text, span.style));
        break;
    }
    out
}

/// The line exactly `width` wide: cut, or filled with spaces on the side away from `side`.
pub(crate) fn filled(line: Line<'static>, width: u16, side: Side) -> Line<'static> {
    let mut line = cut(line, width);
    let pad = Span::raw(" ".repeat(usize::from(width) - line.width()));
    match side {
        Side::Left => line.push_span(pad),
        Side::Right => line.spans.insert(0, pad),
    }
    line
}

/// `reading…` for what the next document has, `none yet` where there is nothing to read, else
/// `unknown`. Why is one key away.
pub(crate) fn gap(t: &Theme, gap: &Gap) -> Span<'static> {
    let word = match gap {
        Gap::Reading => "reading…",
        Gap::Nothing(_) => "none yet",
        Gap::Unknown(_) => UNKNOWN,
    };
    t.span(Role::Dim, word)
}

/// For a thing that does not exist here.
pub(crate) fn dash(t: &Theme) -> Span<'static> {
    t.span(Role::Dim, "—")
}

/// Text over several lines, broken at words. A word longer than a line is broken inside.
pub(crate) fn wrapped(t: &Theme, role: Role, text: &str, width: u16) -> Vec<Line<'static>> {
    let width = usize::from(width.max(1));
    let mut lines: Vec<String> = Vec::new();
    let mut line = String::new();
    for word in text.split_whitespace() {
        let mut word = word.to_owned();
        if !line.is_empty() && fmt::cells(&line) + 1 + fmt::cells(&word) <= width {
            line.push(' ');
            line.push_str(&word);
            continue;
        }
        if !line.is_empty() {
            lines.push(std::mem::take(&mut line));
        }
        let mut pieces = broken(&word, u16::try_from(width).unwrap_or(u16::MAX));
        word = pieces.pop().unwrap_or_default();
        lines.append(&mut pieces);
        line = word;
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines
        .into_iter()
        .map(|l| Line::from(t.span(role, l)))
        .collect()
}

/// The text as it is, spaces included, in pieces that fit a line: for a command that a person
/// selects, or a line of a log. A sign wider than the line stands alone.
pub(crate) fn broken(text: &str, width: u16) -> Vec<String> {
    let width = usize::from(width.max(1));
    let mut pieces = vec![String::new()];
    let mut used = 0;
    for sign in Span::raw(text).styled_graphemes(ratatui::style::Style::new()) {
        let cells = fmt::cells(sign.symbol);
        if used > 0 && used + cells > width {
            pieces.push(String::new());
            used = 0;
        }
        used += cells;
        if let Some(piece) = pieces.last_mut() {
            piece.push_str(sign.symbol);
        }
    }
    pieces
}

/// The text of spans, for tests that read a line as a person does.
pub(crate) fn plain(spans: &[Span<'_>]) -> String {
    spans.iter().map(|s| s.content.as_ref()).collect()
}

/// The sign before a name that has its own colour: a project or an agent.
pub(crate) const DOT: &str = "●";

/// `● harbor`: the name after a dot in its own colour, which is the same on every page.
pub(crate) fn dotted(dot: Option<Style>, name: impl Into<String>) -> Line<'static> {
    let dot = match dot {
        Some(style) => Span::styled(DOT, style),
        None => Span::raw(" "),
    };
    Line::from(vec![dot, Span::raw(" "), Span::raw(name.into())])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::Scheme;

    fn t() -> Theme {
        Theme::exact(Scheme::Violet)
    }

    fn text(line: &Line<'_>) -> String {
        plain(&line.spans)
    }

    #[test]
    fn a_line_is_cut_with_a_mark_and_keeps_its_colours() {
        let t = t();
        let line = || Line::from(vec![t.span(Role::Bad, "✗ failed"), Span::raw(" in api")]);
        assert_eq!(text(&cut(line(), 15)), "✗ failed in api");
        let short = cut(line(), 11);
        assert_eq!(text(&short), "✗ failed i…");
        assert_eq!(short.spans[0].style, t.style(Role::Bad));
        assert_eq!(text(&cut(line(), 8)), "✗ faile…");
        assert_eq!(text(&cut(line(), 1)), "…");
        assert_eq!(text(&cut(line(), 0)), "");
    }

    #[test]
    fn the_right_edge_stays_and_the_left_gives_way() {
        let line = |w| {
            ends(
                Line::raw("How did each run go"),
                Line::raw("Last 7 days"),
                w,
            )
        };
        assert_eq!(text(&line(34)), "How did each run go    Last 7 days");
        assert_eq!(text(&line(24)), "How did ea…  Last 7 days");
        assert_eq!(text(&line(8)), "Last 7 …");
        for w in 0..40 {
            assert!(line(w).width() <= usize::from(w), "{w}");
        }
    }

    #[test]
    fn the_second_half_starts_where_it_is_told_whatever_the_first_holds() {
        let left = vec![Line::raw("a very long left side"), Line::raw("b")];
        let right = vec![Line::raw("one"), Line::raw("two"), Line::raw("three")];
        let lines: Vec<String> = halves(left, right, 12).iter().map(text).collect();
        assert_eq!(
            lines,
            ["a very lo…  one", "b           two", "            three"]
        );
    }

    #[test]
    fn a_sentence_breaks_at_words_and_a_long_word_inside() {
        let lines = |text: &str, w| -> Vec<String> {
            wrapped(&t(), Role::Text, text, w)
                .iter()
                .map(|l| plain(&l.spans))
                .collect()
        };
        assert_eq!(lines("one two three", 7), ["one two", "three"]);
        assert_eq!(lines("abcdefgh ij", 3), ["abc", "def", "gh", "ij"]);
        assert_eq!(lines("日本", 1), ["日", "本"], "it still ends");
        assert!(lines("", 10).is_empty());
        assert_eq!(
            broken("a  b  c", 3),
            ["a  ", "b  ", "c"],
            "every space stays"
        );
    }

    #[test]
    fn what_is_coming_and_what_is_unknown_read_differently() {
        let t = t();
        assert_eq!(gap(&t, &Gap::Reading).content, "reading…");
        assert_eq!(gap(&t, &Gap::Unknown("locked".into())).content, "unknown");
        assert_eq!(text(&label(&t, "Why", 6, vec![dash(&t)])), "Why   —");
    }
}
