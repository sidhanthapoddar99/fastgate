//! What the doctests of a Rust source file read that no dependency file names. rustdoc builds each
//! code block of a doc comment as a program of its own, and an `include_str!` or `include_bytes!`
//! there reads a file that rustc never records. Neither does rustc record the file that
//! `#[doc = include_str!(..)]` makes docs of when only rustdoc expands it, as under
//! `#[cfg_attr(doc, ..)]`. A `#[path]` attribute or an `include!` can bring in a source, with its
//! doc comments, from anywhere.
//!
//! The scan accepts only the forms it reads in full. Anything else is [`Read::Unknown`], and the
//! caller then cannot list what the doctests read.

use super::lexer::{Kind, Token, tokens};

/// One read that the docs of a source file make.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Read {
    /// A doc block reads this path with `include_str!` or `include_bytes!`, relative to the source
    /// file's folder unless absolute.
    Doctest(String),
    /// `#[doc = include_str!(..)]` makes docs of this file, relative as for `Doctest`. Its text
    /// holds doc blocks too.
    Docs(String),
    /// `#[path]` at the top of the file places a module at this Rust file, below the source file's
    /// folder.
    Module(String),
    /// A form the scan does not read in full, so nobody can say what it brings in.
    Unknown(&'static str),
}

/// Whether `source` could hold a read at all: the cheap test before the lexer runs.
pub fn mentions(source: &str) -> bool {
    ["include", "path", "doc"]
        .iter()
        .any(|word| source.contains(word))
}

/// Every read of the docs of `source`, `None` when the text does not lex.
pub fn reads(source: &str) -> Option<Vec<Read>> {
    let mut tokens = tokens(source)?;
    // A plain comment between the parts of an attribute or a call changes nothing they read.
    tokens.retain(|token| token.kind != Kind::Comment);
    let mut found = Vec::new();
    let mut depth = 0usize;
    for (at, token) in tokens.iter().enumerate() {
        match token.kind {
            Kind::Doc => found.extend(in_text(token.text(source))),
            Kind::Ident => found.extend(ident(source, &tokens, at, depth)),
            Kind::Punct('{') => depth += 1,
            Kind::Punct('}') => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    Some(found)
}

/// Each read of a file macro in doc text: the path of each `include_str!` or `include_bytes!` with
/// a plain string, `Unknown` for an `include!` or any other call. A comment before the `!` or the
/// call's opening is `Unknown` too, because Rust reads past it while prose has none there.
pub fn in_text(text: &str) -> Vec<Read> {
    let mut found = Vec::new();
    let mut at = 0;
    let comment = |rest: &str| rest.starts_with("//") || rest.starts_with("/*");
    while let Some((name, after)) = next_macro(text, at) {
        at = after;
        let rest = text[after..].trim_start();
        if comment(rest) {
            found.push(Read::Unknown(
                "a comment inside a file macro in a doc block",
            ));
            continue;
        }
        let Some(rest) = rest.strip_prefix('!') else {
            // A call split before its `!` is no call a reader sees here; the word alone is prose.
            if name != "include" && rest.is_empty() {
                found.push(Read::Unknown("a file macro split over lines"));
            }
            continue;
        };
        let rest = rest.trim_start();
        if comment(rest) {
            found.push(Read::Unknown(
                "a comment inside a file macro in a doc block",
            ));
            continue;
        }
        match rest.chars().next() {
            Some('(' | '[' | '{') if name == "include" => {
                found.push(Read::Unknown("an `include!` in a doc block"));
            }
            Some('(' | '[' | '{') => found.push(call(rest).map_or(
                Read::Unknown("a file macro whose path is no plain string"),
                Read::Doctest,
            )),
            // Prose that names the macro, such as "`include_str!` reads".
            Some(_) => {}
            None => found.push(Read::Unknown("a file macro split over lines")),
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
        let name = ["include_str", "include_bytes", "include"]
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

/// The read that the identifier `tokens[at]` starts, at brace depth `depth`: an `include!` call,
/// or the `doc = ..` or `path = ..` part of an attribute. `None` when it is none of them.
fn ident(source: &str, tokens: &[Token], at: usize, depth: usize) -> Option<Read> {
    let kind = |offset: usize| tokens.get(at + offset).map(|token| token.kind);
    let name = bare(tokens[at].text(source));
    if name == "include" && kind(1) == Some(Kind::Punct('!')) {
        return Some(Read::Unknown("an `include!`"));
    }
    let before = at.checked_sub(1).map(|before| tokens[before].kind);
    let in_attribute = matches!(before, Some(Kind::Punct('[' | ',')));
    if !in_attribute || kind(1) != Some(Kind::Punct('=')) {
        return None;
    }
    match name {
        "doc" => doc_value(source, &tokens[at + 2..]),
        "path" => Some(path_value(source, tokens.get(at + 2), depth)),
        _ => None,
    }
}

/// The read of the value of `doc =`, whose tokens start `rest`: nothing for a plain string that
/// names no file macro, a file for `include_str!` of a plain string, and `Unknown` for anything
/// else, such as a macro's `$doc` or a path to `include_str!`.
fn doc_value(source: &str, rest: &[Token]) -> Option<Read> {
    let text = |at: usize| rest.get(at).map(|token| token.text(source));
    let kind = |at: usize| rest.get(at).map(|token| token.kind);
    match kind(0) {
        // The text of a string is read here only as written, escapes and all, so a string that
        // names a file macro at all may read a file.
        Some(Kind::Literal) if !text(0)?.contains("include") => None,
        Some(Kind::Ident) if text(0).map(bare) == Some("include_str") => {
            let plain = rest.get(3).filter(|it| it.kind == Kind::Literal);
            let plain = plain.and_then(|it| literal(it.text(source)));
            let call = [kind(1), kind(2), kind(4)];
            let punct = [Kind::Punct('!'), Kind::Punct('('), Kind::Punct(')')].map(Some);
            match plain {
                Some((path, "")) if call == punct => Some(Read::Docs(path)),
                _ => Some(unknown_doc()),
            }
        }
        _ => Some(unknown_doc()),
    }
}

/// An identifier as rustc names it: `r#doc` is `doc`.
fn bare(ident: &str) -> &str {
    ident.strip_prefix("r#").unwrap_or(ident)
}

/// The name of each module that `source` declares with `mod`, in order, inline or in a file of its
/// own; `None` for one whose name a macro makes, and `None` in place of the list when the text
/// does not lex. A module file lies in a folder named after the modules above it.
pub fn modules(source: &str) -> Option<Vec<Option<String>>> {
    let mut tokens = tokens(source)?;
    tokens.retain(|token| token.kind != Kind::Comment);
    let named = tokens
        .iter()
        .enumerate()
        .filter(|(_, token)| token.kind == Kind::Ident && token.text(source) == "mod");
    let name = |at: usize| {
        let next = tokens.get(at + 1).filter(|token| token.kind == Kind::Ident);
        next.map(|token| bare(token.text(source)).to_owned())
    };
    Some(named.map(|(at, _)| name(at)).collect())
}

fn unknown_doc() -> Read {
    Read::Unknown("a `doc` attribute that is no plain string")
}

/// The read of the value of `path =` at brace depth `depth`: a module for a plain string that
/// names a Rust file below the source file's folder, at the top of the file, where the path is
/// relative to that folder. `Unknown` for any other.
fn path_value(source: &str, value: Option<&Token>, depth: usize) -> Read {
    let value = value.filter(|token| token.kind == Kind::Literal);
    let value = value.and_then(|token| literal(token.text(source)));
    let below = |path: &str| {
        let mut parts = path.split(['/', '\\']);
        !path.starts_with(['/', '\\']) && parts.all(|part| !part.is_empty() && part != "..")
    };
    match value {
        Some((path, "")) if depth == 0 && path.ends_with(".rs") && below(&path) => {
            Read::Module(path)
        }
        _ => Read::Unknown("a `#[path]` that fastgate cannot place"),
    }
}

#[cfg(test)]
mod tests;
