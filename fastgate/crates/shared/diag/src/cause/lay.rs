//! A line of a message laid out to read: a value too long for one line is broken at its brackets
//! with one item to a line, a JSON document is pretty-printed, and a quoted text that holds line
//! breaks is shown as its lines, unescaped.

use super::scan::{Piece, pieces};

/// A bracketed value up to this many characters stays on one line.
const WIDE: usize = 60;
/// The cells each depth stands in by.
const STEP: usize = 2;

/// The lines `line` reads as.
pub fn lay(line: &str) -> Vec<String> {
    let mut out = Out::default();
    out.pieces(&pieces(line), 0);
    out.end()
}

#[derive(Default)]
struct Out {
    lines: Vec<String>,
    now: String,
}

impl Out {
    /// Starts a new line at this depth, keeping the last one when it holds anything.
    fn break_at(&mut self, indent: usize) {
        let last = std::mem::replace(&mut self.now, " ".repeat(indent));
        if !last.trim().is_empty() {
            self.lines.push(last.trim_end().to_owned());
        }
    }

    fn push(&mut self, text: &str) {
        let text = match self.now.trim().is_empty() {
            true => text.trim_start(),
            false => text,
        };
        self.now.push_str(text);
    }

    /// Words that close what comes before them, such as a comma, on the line that holds it.
    fn after(&mut self, text: &str) {
        match (self.now.trim().is_empty(), self.lines.last_mut()) {
            (true, Some(last)) => last.push_str(text),
            _ => self.now.push_str(text),
        }
    }

    fn end(mut self) -> Vec<String> {
        self.break_at(0);
        self.lines
    }

    fn pieces(&mut self, pieces: &[Piece<'_>], indent: usize) {
        for piece in pieces {
            match piece {
                Piece::Text(text) => self.push(text),
                Piece::Quoted { raw, cut } => self.quoted(raw, *cut, indent),
                Piece::Group {
                    raw,
                    open,
                    close,
                    items,
                    cut,
                } => {
                    let close = (!cut).then_some(*close);
                    self.group((raw, *open, close), items, indent);
                }
            }
        }
    }

    /// A quoted text with line breaks stands as its lines under the words before it. A text cut
    /// where the line was kept has no closing quote and keeps the cut's mark at its end.
    fn quoted(&mut self, raw: &str, cut: bool, indent: usize) {
        if !raw.contains("\\n") {
            return self.push(raw);
        }
        let inside = if cut {
            &raw[1..]
        } else {
            &raw[1..raw.len() - 1]
        };
        let text = unescape(inside);
        let lines = pretty(&text).unwrap_or_else(|| text.lines().map(str::to_owned).collect());
        for line in lines {
            self.break_at(indent + STEP);
            self.now.push_str(&line);
        }
        self.break_at(indent);
    }

    /// A bracketed value, one item to a line when it is too wide for one. A value cut where the
    /// line was kept, with no `close`, ends at its last item, which holds the cut's mark.
    fn group(
        &mut self,
        (raw, open, close): (&str, char, Option<char>),
        items: &[Vec<Piece<'_>>],
        indent: usize,
    ) {
        if raw.chars().count() <= WIDE {
            return self.push(raw);
        }
        if let Some(lines) = pretty(raw) {
            let pad = " ".repeat(indent);
            let mut lines = lines.into_iter();
            self.push(&lines.next().unwrap_or_default());
            for line in lines {
                self.break_at(0);
                self.now = format!("{pad}{line}");
            }
            return;
        }
        self.push(&open.to_string());
        let last = items.len().saturating_sub(1);
        for (at, item) in items.iter().enumerate() {
            self.break_at(indent + STEP);
            self.pieces(item, indent + STEP);
            if at < last {
                self.after(",");
            }
        }
        if let Some(close) = close {
            self.break_at(indent);
            self.now.push(close);
        }
    }
}

/// A JSON object or array, pretty-printed. `None` for any other text.
fn pretty(text: &str) -> Option<Vec<String>> {
    let text = text.trim();
    if !text.starts_with(['{', '[']) {
        return None;
    }
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    let pretty = serde_json::to_string_pretty(&value).ok()?;
    Some(pretty.lines().map(str::to_owned).collect())
}

/// The text a printed string stands for: `\n`, `\t`, `\r`, `\"`, `\\` and `\u{…}` or `\uXXXX`
/// undone. An escape it does not know stays as it was printed.
pub(super) fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => {}
            Some('u') => out.push_str(&code_point(&mut chars)),
            Some(other @ ('"' | '\\' | '\'' | '/')) => out.push(other),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

/// The character of a `\u{1F600}` or `\u00e9` escape, after its `u`.
fn code_point(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> String {
    let braced = chars.peek() == Some(&'{');
    let digits: String = match braced {
        true => chars.by_ref().skip(1).take_while(|c| *c != '}').collect(),
        false => chars.by_ref().take(4).collect(),
    };
    let found = u32::from_str_radix(&digits, 16)
        .ok()
        .and_then(char::from_u32);
    match (found, braced) {
        (Some(c), _) => c.to_string(),
        (None, true) => format!("\\u{{{digits}}}"),
        (None, false) => format!("\\u{digits}"),
    }
}
