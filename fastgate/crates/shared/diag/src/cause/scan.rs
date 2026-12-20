//! A line read as prose, quoted texts and bracketed values, whatever printed it: Rust's `{:?}`,
//! JSON, Python's `repr` and the like all nest their values in the same three pairs of brackets.
//!
//! One pass first finds where every quote and bracket closes, so reading the line then visits
//! each character a bounded number of times, however deep its values nest. A line that ends in
//! `…` was cut where it was kept: a value still open at its end runs to the cut.

/// The mark fastgate puts where it cut a kept line.
pub(crate) const CUT: char = '…';
/// Values nested deeper than this stand as one piece of text.
const DEEPEST: usize = 32;

/// One part of a line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Piece<'a> {
    Text(&'a str),
    /// A double-quoted text with its quotes, its escapes as printed. `cut`: it runs to the cut
    /// and has no closing quote.
    Quoted {
        raw: &'a str,
        cut: bool,
    },
    /// A bracketed value: its whole text, and its items split at its own commas. `cut`: it runs
    /// to the cut and has no closing bracket.
    Group {
        raw: &'a str,
        open: char,
        close: char,
        items: Vec<Vec<Piece<'a>>>,
        cut: bool,
    },
}

/// The pieces of `text`. A bracket or a quote that is never closed is read as prose, unless the
/// line was cut.
pub(super) fn pieces(text: &str) -> Vec<Piece<'_>> {
    let reader = Reader {
        text,
        ends: ends(text),
    };
    reader.pieces((0, text.len()), 0)
}

/// For each byte that opens a quote or a bracket, the byte after its closing sign, and whether
/// it runs to the cut instead.
fn ends(text: &str) -> Vec<Option<(usize, bool)>> {
    let cut = text.ends_with(CUT);
    let mut ends = vec![None; text.len()];
    let mut open: Vec<(usize, char)> = Vec::new();
    let mut at = 0;
    while let Some(c) = text[at..].chars().next() {
        match c {
            '"' => match quoted(&text[at..]) {
                Some(end) => {
                    ends[at] = Some((at + end, false));
                    at += end;
                    continue;
                }
                None if cut => {
                    ends[at] = Some((text.len(), true));
                    break;
                }
                None => {}
            },
            '{' | '[' | '(' => open.push((at, closing(c))),
            // A closing sign of another kind than the one open is prose.
            '}' | ']' | ')' if open.last().is_some_and(|(_, close)| *close == c) => {
                if let Some((start, _)) = open.pop() {
                    ends[start] = Some((at + 1, false));
                }
            }
            _ => {}
        }
        at += c.len_utf8();
    }
    if cut {
        for (start, _) in open {
            ends[start] = Some((text.len(), true));
        }
    }
    ends
}

/// The end of the quoted text at the start of `text`, after its closing quote.
fn quoted(text: &str) -> Option<usize> {
    let mut escaped = false;
    for (at, c) in text.char_indices().skip(1) {
        match c {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            '"' => return Some(at + 1),
            _ => {}
        }
    }
    None
}

fn closing(open: char) -> char {
    match open {
        '{' => '}',
        '[' => ']',
        _ => ')',
    }
}

struct Reader<'a> {
    text: &'a str,
    ends: Vec<Option<(usize, bool)>>,
}

impl<'a> Reader<'a> {
    /// The pieces between two bytes. A value inside is read once, by `piece`.
    fn pieces(&self, (from, to): (usize, usize), depth: usize) -> Vec<Piece<'a>> {
        let mut out = Vec::new();
        let (mut at, mut prose) = (from, from);
        while let Some(c) = self.text[at..to].chars().next() {
            let Some((end, cut)) = self.ends[at] else {
                at += c.len_utf8();
                continue;
            };
            let end = end.min(to);
            if prose < at {
                out.push(Piece::Text(&self.text[prose..at]));
            }
            out.push(self.piece(c, (at, end), cut, depth));
            (at, prose) = (end, end);
        }
        if prose < to {
            out.push(Piece::Text(&self.text[prose..to]));
        }
        out
    }

    fn piece(&self, open: char, (at, end): (usize, usize), cut: bool, depth: usize) -> Piece<'a> {
        let raw = &self.text[at..end];
        if open == '"' {
            return Piece::Quoted { raw, cut };
        }
        let inside = (at + 1, if cut { end } else { end - 1 });
        let items = match depth < DEEPEST {
            true => self.items(inside, depth + 1),
            false => vec![vec![Piece::Text(&self.text[inside.0..inside.1])]],
        };
        Piece::Group {
            raw,
            open,
            close: closing(open),
            items,
            cut,
        }
    }

    /// The items between two bytes, split at the commas that stand at this depth. A nested value
    /// is stepped over here.
    fn items(&self, (from, to): (usize, usize), depth: usize) -> Vec<Vec<Piece<'a>>> {
        if self.text[from..to].trim().is_empty() {
            return Vec::new();
        }
        let mut items = Vec::new();
        let (mut at, mut start) = (from, from);
        while let Some(c) = self.text[at..to].chars().next() {
            match self.ends[at] {
                Some((end, _)) => at = end.min(to),
                None if c == ',' => {
                    items.push(self.item((start, at), depth));
                    at += 1;
                    start = at;
                }
                None => at += c.len_utf8(),
            }
        }
        items.push(self.item((start, to), depth));
        items
    }

    /// One item, without the spaces around it.
    fn item(&self, (from, to): (usize, usize), depth: usize) -> Vec<Piece<'a>> {
        let text = &self.text[from..to];
        let start = from + (text.len() - text.trim_start().len());
        let end = (to - (text.len() - text.trim_end().len())).max(start);
        self.pieces((start, end), depth)
    }
}

/// `text` with every quoted text or bracketed value that is longer than `most` characters, or
/// cut, folded to `"…"`, `{…}`, `[…]` or `(…)`.
pub(crate) fn fold(text: &str, most: usize) -> String {
    let long = |raw: &str| raw.chars().count() > most;
    pieces(text)
        .iter()
        .map(|piece| match piece {
            Piece::Text(text) => (*text).to_owned(),
            Piece::Quoted { raw, cut } if *cut || long(raw) => "\"…\"".to_owned(),
            Piece::Group {
                raw,
                open,
                close,
                cut,
                ..
            } if *cut || long(raw) => format!("{open}…{close}"),
            Piece::Quoted { raw, .. } | Piece::Group { raw, .. } => (*raw).to_owned(),
        })
        .collect()
}
