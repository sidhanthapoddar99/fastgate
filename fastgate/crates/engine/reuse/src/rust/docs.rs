//! The files that a Rust source names by a plain path in `include!`, `include_str!` or
//! `include_bytes!`, anywhere in its code, as `#[doc = include_str!("../README.md")]` does. Only
//! rustdoc expands such a call under `#[cfg(doctest)]` or `#[cfg_attr(doc, ..)]`, and it records no
//! file that it reads. The scan takes no more than plain paths: a path that a macro makes, or a
//! file macro under another name, cannot be named from the text.

use super::lexer::{Kind, tokens};

/// The macros that bring in a file by its path.
const MACROS: [&str; 3] = ["include", "include_str", "include_bytes"];

/// Whether `source` could name a file at all: the cheap test before the lexer runs.
pub fn mentions(source: &str) -> bool {
    source.contains("include")
}

/// Each plain path that `source` gives a file macro, as written, relative to the source's folder
/// unless absolute; `None` when the text does not lex.
pub fn included(source: &str) -> Option<Vec<String>> {
    let mut tokens = tokens(source)?;
    // A plain comment between the parts of a call changes nothing it reads.
    tokens.retain(|token| token.kind != Kind::Comment);
    let kind = |at: usize| tokens.get(at).map(|token| token.kind);
    let text = |at: usize| tokens.get(at).map(|token| token.text(source));
    let opens = |at: usize| matches!(kind(at), Some(Kind::Punct('(' | '[' | '{')));
    let called = |at: usize| {
        kind(at) == Some(Kind::Ident)
            && text(at).is_some_and(|name| MACROS.contains(&bare(name)))
            && kind(at + 1) == Some(Kind::Punct('!'))
            && opens(at + 2)
            && kind(at + 3) == Some(Kind::Literal)
    };
    let paths = (0..tokens.len()).filter(|at| called(*at));
    Some(
        paths
            .filter_map(|at| text(at + 3).and_then(cooked))
            .collect(),
    )
}

/// The value of `literal`, a whole string token, `None` for any form but a plain string with
/// Rust's escapes or a raw string.
fn cooked(literal: &str) -> Option<String> {
    if let Some(raw) = literal.strip_prefix('r') {
        let hashes = raw.len() - raw.trim_start_matches('#').len();
        let body = raw[hashes..].strip_prefix('"')?;
        return body
            .strip_suffix(&format!("\"{}", "#".repeat(hashes)))
            .map(str::to_owned);
    }
    let body = literal.strip_prefix('"')?.strip_suffix('"')?;
    let mut value = String::new();
    let mut chars = body.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            value.push(c);
            continue;
        }
        match chars.next()? {
            'n' => value.push('\n'),
            'r' => value.push('\r'),
            't' => value.push('\t'),
            '0' => value.push('\0'),
            escaped @ ('\\' | '"' | '\'') => value.push(escaped),
            'x' => {
                let code: String = [chars.next()?, chars.next()?].into_iter().collect();
                value.push(char::from(
                    u8::from_str_radix(&code, 16).ok().filter(u8::is_ascii)?,
                ));
            }
            'u' => {
                chars.next().filter(|c| *c == '{')?;
                let code: String = chars.by_ref().take_while(|c| *c != '}').collect();
                value.push(char::from_u32(u32::from_str_radix(&code, 16).ok()?)?);
            }
            // A line ends in a backslash: the line break and the blanks after it go.
            '\n' => while chars.next_if(|c| c.is_whitespace()).is_some() {},
            _ => return None,
        }
    }
    Some(value)
}

/// An identifier as rustc names it: `r#doc` is `doc`.
fn bare(ident: &str) -> &str {
    ident.strip_prefix("r#").unwrap_or(ident)
}

#[cfg(test)]
mod tests;
