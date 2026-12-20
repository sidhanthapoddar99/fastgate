//! A line read as prose, quoted texts and bracketed values, whatever printed it: Rust's `{:?}`,
//! JSON, Python's `repr` and the like all nest their values in the same three pairs of brackets.

/// One part of a line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Piece<'a> {
    Text(&'a str),
    /// A double-quoted text with its quotes, its escapes as printed.
    Quoted(&'a str),
    /// A bracketed value: its whole text, and its items split at its own commas.
    Group {
        raw: &'a str,
        open: char,
        close: char,
        items: Vec<Vec<Piece<'a>>>,
    },
}

/// The pieces of `text`. A bracket or a quote that is never closed is read as prose.
pub(super) fn pieces(text: &str) -> Vec<Piece<'_>> {
    let mut out = Vec::new();
    let mut at = 0;
    let mut prose = 0;
    while at < text.len() {
        let rest = &text[at..];
        let found = match rest.chars().next() {
            Some('"') => quoted(rest).map(|end| (Piece::Quoted(&rest[..end]), end)),
            Some(c @ ('{' | '[' | '(')) => group(rest, c),
            _ => None,
        };
        match found {
            Some((piece, end)) => {
                if prose < at {
                    out.push(Piece::Text(&text[prose..at]));
                }
                out.push(piece);
                at += end;
                prose = at;
            }
            None => at += rest.chars().next().map_or(1, char::len_utf8),
        }
    }
    if prose < text.len() {
        out.push(Piece::Text(&text[prose..]));
    }
    out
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

/// The bracketed value at the start of `text`, and its length.
fn group(text: &str, open: char) -> Option<(Piece<'_>, usize)> {
    let close = closing(open);
    let mut depth: Vec<char> = Vec::new();
    let mut at = 0;
    while at < text.len() {
        let rest = &text[at..];
        let c = rest.chars().next()?;
        match c {
            '"' => {
                at += quoted(rest)?;
                continue;
            }
            '{' | '[' | '(' => depth.push(closing(c)),
            '}' | ']' | ')' if depth.last() == Some(&c) => {
                depth.pop();
                if depth.is_empty() {
                    let raw = &text[..at + 1];
                    let items = items(&raw[1..at]);
                    let piece = Piece::Group {
                        raw,
                        open,
                        close,
                        items,
                    };
                    return Some((piece, at + 1));
                }
            }
            // A closing bracket of another kind: the brackets do not nest, so this is prose.
            '}' | ']' | ')' => return None,
            _ => {}
        }
        at += c.len_utf8();
    }
    None
}

/// The items inside a bracket, split at the commas that stand at its own depth.
fn items(inside: &str) -> Vec<Vec<Piece<'_>>> {
    if inside.trim().is_empty() {
        return Vec::new();
    }
    let mut parts = Vec::new();
    let mut start = 0;
    let mut offset = 0;
    // Commas only ever stand in prose pieces at this depth.
    for piece in pieces(inside) {
        let len = length(&piece);
        if let Piece::Text(text) = piece {
            for (at, _) in text.match_indices(',') {
                parts.push(&inside[start..offset + at]);
                start = offset + at + 1;
            }
        }
        offset += len;
    }
    parts.push(&inside[start..]);
    parts.into_iter().map(|part| pieces(part.trim())).collect()
}

fn length(piece: &Piece<'_>) -> usize {
    match piece {
        Piece::Text(text) | Piece::Quoted(text) => text.len(),
        Piece::Group { raw, .. } => raw.len(),
    }
}

/// `text` with every quoted text or bracketed value longer than `most` characters folded to
/// `"…"`, `{…}`, `[…]` or `(…)`.
pub(crate) fn fold(text: &str, most: usize) -> String {
    let long = |raw: &str| raw.chars().count() > most;
    pieces(text)
        .iter()
        .map(|piece| match piece {
            Piece::Text(text) => (*text).to_owned(),
            Piece::Quoted(raw) if long(raw) => "\"…\"".to_owned(),
            Piece::Group {
                raw, open, close, ..
            } if long(raw) => format!("{open}…{close}"),
            Piece::Quoted(raw) | Piece::Group { raw, .. } => (*raw).to_owned(),
        })
        .collect()
}
