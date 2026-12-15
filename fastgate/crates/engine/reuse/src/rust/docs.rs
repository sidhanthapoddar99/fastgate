//! The files that a Rust source names by a plain path in `include!`, `include_str!` or
//! `include_bytes!`, anywhere in its code, as `#[doc = include_str!("../README.md")]` does, and the
//! modules it places with `#[path]`. Only rustdoc expands such a call under `#[cfg(doctest)]` or
//! `#[cfg_attr(doc, ..)]`, and it records no file that it reads. Doc text is the code of the
//! doctests, and the scan cannot follow a file macro there, nor one under another name, so either
//! makes the source unsure. A path that a macro makes is not named in the text at all.

use super::lexer::{Kind, Token, tokens};
use std::ops::Range;

/// The macros that bring in a file by its path.
const MACROS: [&str; 3] = ["include", "include_str", "include_bytes"];

/// Why a source that names a file macro in doc text or a string is unsure.
const IN_TEXT: &str = "names a file macro in doc text or a string, where a doctest can run it";

/// Why a source that gives a file macro another name is unsure.
const RENAMED: &str = "gives a file macro another name";

/// How a file macro brings in its file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Macro {
    /// `include!`, as code.
    Code,
    /// `include_str!`, as a string, which can be doc text.
    Text,
    /// `include_bytes!`.
    Bytes,
}

/// What one source says about the files that rustdoc reads for it.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Named {
    /// Each plain path that a file macro gives, as written, relative to the source's folder
    /// unless absolute.
    pub files: Vec<(Macro, String)>,
    /// Each plain path that a `path` attribute gives a module, as written.
    pub modules: Vec<String>,
    /// Why the source may bring in a file that no path above names.
    pub unsure: Option<&'static str>,
}

/// Whether `source` could name a file at all: the cheap test before the lexer runs. An escape in
/// a string can spell any name.
pub fn mentions(source: &str) -> bool {
    ["include", "path", "\\x", "\\u{"]
        .iter()
        .any(|it| source.contains(it))
}

/// Whether `text` names a file macro: `include_str` or `include_bytes` as a word, or `include`
/// before `!` or `as`, or at the end of a line, where the next line of a doc comment can go on with
/// `!`. The word `include` inside a sentence does not.
pub fn names_a_file_macro(text: &str) -> bool {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    text.match_indices("include").any(|(at, name)| {
        if text[..at].chars().next_back().is_some_and(word) {
            return false;
        }
        let rest = &text[at + name.len()..];
        if let Some(after) = rest
            .strip_prefix("_str")
            .or_else(|| rest.strip_prefix("_bytes"))
        {
            return !after.starts_with(word);
        }
        if rest.starts_with(word) {
            return false;
        }
        let ends_a_line = rest
            .split('\n')
            .next()
            .is_some_and(|line| line.trim().is_empty());
        let rest = rest.trim_start();
        let renamed = rest
            .strip_prefix("as")
            .is_some_and(|after| !after.starts_with(word));
        rest.starts_with('!') || renamed || ends_a_line
    })
}

/// What `source` names, `None` when the text does not lex.
pub fn named(source: &str) -> Option<Named> {
    let tokens = tokens(source)?;
    // A string is read for its value, so that an escape before a name cannot hide it.
    let text = |token: &Token| match token.kind {
        Kind::Doc => Some(token.text(source).to_owned()),
        Kind::Literal => {
            Some(cooked(token.text(source)).unwrap_or_else(|| token.text(source).into()))
        }
        _ => None,
    };
    let unsure = tokens
        .iter()
        .any(|token| text(token).is_some_and(|text| names_a_file_macro(&text)));
    // A plain comment between the parts of a call changes nothing it reads.
    let tokens = tokens.into_iter().filter(Token::is_code).collect();
    let mut named = Code { source, tokens }.named();
    if unsure {
        named.unsure = Some(IN_TEXT);
    }
    Some(named)
}

/// The code of a source, without its comments.
struct Code<'s> {
    source: &'s str,
    tokens: Vec<Token>,
}

impl Code<'_> {
    fn named(&self) -> Named {
        let attributes = self.attributes();
        let mut named = Named::default();
        for at in 0..self.tokens.len() {
            match self.ident(at) {
                Some(name) if MACROS.contains(&name) && self.ident(at + 1) == Some("as") => {
                    named.unsure = Some(RENAMED);
                }
                Some(name) if MACROS.contains(&name) => {
                    let called = self.punct(at + 1, '!') && self.opens(at + 2);
                    let file = self.path(at + 3).filter(|_| called);
                    named.files.extend(file.map(|file| (kind(name), file)));
                }
                Some("path") if attributes.iter().any(|range| range.contains(&at)) => {
                    let module = self.path(at + 2).filter(|_| self.punct(at + 1, '='));
                    named.modules.extend(module);
                }
                _ => {}
            }
        }
        named
    }

    /// The places of each attribute's brackets, `#[..]` or `#![..]`.
    fn attributes(&self) -> Vec<Range<usize>> {
        let mut ranges = Vec::new();
        for start in (0..self.tokens.len()).filter(|at| self.punct(*at, '#')) {
            let open = start + 1 + usize::from(self.punct(start + 1, '!'));
            let mut depth = 0_usize;
            for at in (open..self.tokens.len()).take_while(|_| self.punct(open, '[')) {
                depth += usize::from(self.punct(at, '['));
                depth -= usize::from(self.punct(at, ']'));
                if depth == 0 {
                    ranges.push(open..at);
                    break;
                }
            }
        }
        ranges
    }

    fn ident(&self, at: usize) -> Option<&str> {
        let token = self.tokens.get(at).filter(|it| it.kind == Kind::Ident)?;
        Some(bare(token.text(self.source)))
    }

    fn punct(&self, at: usize, c: char) -> bool {
        self.tokens
            .get(at)
            .is_some_and(|it| it.kind == Kind::Punct(c))
    }

    fn opens(&self, at: usize) -> bool {
        ['(', '[', '{'].into_iter().any(|c| self.punct(at, c))
    }

    /// The value of the plain string at `at`.
    fn path(&self, at: usize) -> Option<String> {
        let token = self.tokens.get(at).filter(|it| it.kind == Kind::Literal)?;
        cooked(token.text(self.source))
    }
}

fn kind(name: &str) -> Macro {
    match name {
        "include" => Macro::Code,
        "include_str" => Macro::Text,
        _ => Macro::Bytes,
    }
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
