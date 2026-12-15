//! What the doctests of a Rust source file read that no dependency file names. rustdoc builds each
//! code block of a doc comment as a program of its own, and an `include_str!`, `include_bytes!` or
//! `include!` there reads a file that rustc never records. Neither does rustc record the file that
//! `#[doc = include_str!(..)]` makes docs of when only rustdoc expands it, as under
//! `#[cfg_attr(doc, ..)]`. And a `#[path]` attribute can place a module, with its doc comments,
//! outside the folder that is searched.

use super::lexer::{Kind, Token, tokens};

/// The macros that read a file at compile time.
const MACROS: [&str; 3] = ["include_str", "include_bytes", "include"];

/// One read that the docs of a source file make.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Read {
    /// A doc block reads this path, relative to the source file's folder unless absolute.
    Doctest(String),
    /// `#[doc = include_str!(..)]` makes docs of this file, relative as for `Doctest`. Its text
    /// holds doc blocks too.
    Docs(String),
    /// A read whose path is no plain string, or a module placed out of the source file's folder:
    /// nobody can say what it reads.
    Unknown,
}

/// Whether `source` could hold a read at all: the cheap test before the lexer runs.
pub fn mentions(source: &str) -> bool {
    source.contains("include") || source.contains("path")
}

/// Every read of the docs of `source`, `None` when the text does not lex.
pub fn reads(source: &str) -> Option<Vec<Read>> {
    let tokens = tokens(source)?;
    let mut found = Vec::new();
    for (at, token) in tokens.iter().enumerate() {
        match token.kind {
            Kind::Doc => found.extend(in_text(token.text(source))),
            Kind::Ident => found.extend(attribute(source, &tokens, at)),
            _ => {}
        }
    }
    Some(found)
}

/// Each read of a file macro in doc text: the path of each call with a plain string, `Unknown` for
/// any other call.
pub fn in_text(text: &str) -> Vec<Read> {
    let mut found = Vec::new();
    let mut at = 0;
    while let Some(start) = next_macro(text, at) {
        let (name, after) = start;
        at = after;
        let rest = text[after..].trim_start();
        let Some(rest) = rest.strip_prefix('!') else {
            // A call split before its `!` is no call that a reader sees here; a word is not one.
            if name != "include" && rest.is_empty() {
                found.push(Read::Unknown);
            }
            continue;
        };
        let rest = rest.trim_start();
        match rest.chars().next() {
            Some('(' | '[' | '{') => found.push(call(rest).map_or(Read::Unknown, Read::Doctest)),
            // Prose that names the macro, such as "`include_str!` reads".
            Some(_) => {}
            None => found.push(Read::Unknown),
        }
    }
    found
}

/// The next file macro name in `text` from `at`, standing alone, and the byte after it.
fn next_macro(text: &str, mut at: usize) -> Option<(&'static str, usize)> {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    while let Some(found) = text[at..].find("include") {
        let start = at + found;
        at = start + "include".len();
        if text[..start].chars().next_back().is_some_and(word) {
            continue;
        }
        let name = MACROS
            .into_iter()
            .find(|name| text[start..].starts_with(name))?;
        let end = start + name.len();
        if text[end..].chars().next().is_some_and(word) {
            continue;
        }
        return Some((name, end));
    }
    None
}

/// The path of a call whose arguments, `rest` from the opening delimiter, are one plain string.
fn call(rest: &str) -> Option<String> {
    let close = match rest.chars().next()? {
        '(' => ')',
        '[' => ']',
        _ => '}',
    };
    let (path, after) = literal(rest[1..].trim_start())?;
    let after = after.trim_start();
    let after = after.strip_prefix(',').unwrap_or(after).trim_start();
    after.starts_with(close).then_some(path)
}

/// The value of the string literal at the start of `text` and the text after it, `None` for any
/// form but a plain or raw string with no escape beyond `\\` and `\"`.
fn literal(text: &str) -> Option<(String, &str)> {
    if let Some(raw) = text.strip_prefix('r') {
        let hashes = raw.len() - raw.trim_start_matches('#').len();
        let body = raw[hashes..].strip_prefix('"')?;
        let end = format!("\"{}", "#".repeat(hashes));
        let close = body.find(&end)?;
        return Some((body[..close].to_owned(), &body[close + end.len()..]));
    }
    let body = text.strip_prefix('"')?;
    let mut value = String::new();
    let mut chars = body.char_indices();
    while let Some((at, c)) = chars.next() {
        match c {
            '"' => return Some((value, &body[at + 1..])),
            '\\' => match chars.next()?.1 {
                escaped @ ('\\' | '"') => value.push(escaped),
                _ => return None,
            },
            c => value.push(c),
        }
    }
    None
}

/// The read of the attribute part that starts at the identifier `tokens[at]`: `doc = <macro>!(..)`
/// or `path = ".."`. `None` when it is neither.
fn attribute(source: &str, tokens: &[Token], at: usize) -> Option<Read> {
    let text = |offset: usize| tokens.get(at + offset).map(|token| token.text(source));
    let punct = |offset: usize, c: char| {
        tokens
            .get(at + offset)
            .is_some_and(|token| token.kind == Kind::Punct(c))
    };
    if !punct(1, '=') {
        return None;
    }
    match text(0)? {
        "doc" => doc_value(source, &tokens[at + 2..]),
        "path" => {
            let opens = at.checked_sub(1).map(|before| tokens[before].kind);
            if !matches!(opens, Some(Kind::Punct('[' | ','))) {
                return None;
            }
            let value = tokens
                .get(at + 2)
                .filter(|token| token.kind == Kind::Literal);
            let value = value.and_then(|token| literal(token.text(source)));
            let outside = |path: &str| {
                path.starts_with('/') || path.split(['/', '\\']).any(|part| part == "..")
            };
            match value {
                Some((path, "")) if !outside(&path) => None,
                _ => Some(Read::Unknown),
            }
        }
        _ => None,
    }
}

/// The read of the value of `doc =`, whose tokens start `rest`.
fn doc_value(source: &str, rest: &[Token]) -> Option<Read> {
    let first = rest.first()?;
    match first.kind {
        // The text of a string is read here only as written, escapes and all, so a string that
        // names a file macro at all may read a file.
        Kind::Literal => first
            .text(source)
            .contains("include")
            .then_some(Read::Unknown),
        Kind::Ident if rest.get(1).is_some_and(|it| it.kind == Kind::Punct('!')) => {
            let name = first.text(source);
            let open = rest.get(2).map(|it| it.kind);
            let value = rest.get(3).filter(|it| it.kind == Kind::Literal);
            let close = rest.get(4).map(|it| it.kind);
            let plain = value.and_then(|it| literal(it.text(source)));
            match (name, open, plain, close) {
                (
                    "include_str",
                    Some(Kind::Punct('(')),
                    Some((path, "")),
                    Some(Kind::Punct(')')),
                ) => Some(Read::Docs(path)),
                _ => Some(Read::Unknown),
            }
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests;
