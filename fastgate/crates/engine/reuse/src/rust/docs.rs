//! The files that a Rust source names in `include!`, `include_str!` or `include_bytes!`, anywhere
//! in its code, as `#[doc = include_str!("../README.md")]` does, and the modules it places with
//! `#[path]`. Only rustdoc expands such a call under `#[cfg(doctest)]` or `#[cfg_attr(doc, ..)]`,
//! and it records no file that it reads. Doc text is the code of the doctests, and the scan cannot
//! follow a file macro there, nor one under another name, nor a path that a macro makes, nor a
//! macro called through a macro's argument, `$read!`, which can be a file macro, so each makes the
//! source unsure. Two made paths are known: one below the package's folder, which names
//! its file, and a fixed one below `OUT_DIR`, which the build script writes.

mod text;

use super::lexer::{Kind, Token, tokens};
use std::ops::Range;

/// The macros that bring in a file by its path.
const MACROS: [&str; 3] = ["include", "include_str", "include_bytes"];

/// Why a source that names a file macro in doc text or a string is unsure.
const IN_TEXT: &str = "names a file macro in doc text or a string, where a doctest can run it";

/// Why a source that gives a file macro another name is unsure.
const RENAMED: &str = "gives a file macro another name";

/// Why a source is unsure that calls a macro through a macro's argument, `$read!`, which can be a
/// file macro that reads a path the scan never sees, while the call shows another.
const THROUGH: &str = "calls a macro through a macro's argument, which can be a file macro";

/// Why a source whose file macro takes a path the scan cannot work out is unsure.
const MADE: &str = "gives a file macro a path the scan cannot work out";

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

/// The folder that a file macro's path begins in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Base {
    /// The source's own folder, for a plain string. An absolute path begins nowhere.
    Source,
    /// The package's folder, for `concat!(env!("CARGO_MANIFEST_DIR"), "/..")`.
    Package,
}

/// What one source says about the files that rustdoc reads for it.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Named {
    /// Each path that a file macro gives, with the folder it begins in. A fixed file below
    /// `OUT_DIR` is not among them, because the build script that writes it stands for it.
    pub files: Vec<(Macro, Base, String)>,
    /// Each plain path that a `path` attribute gives a module, as written.
    pub modules: Vec<String>,
    /// Why the source may bring in a file that no path above names.
    pub unsure: Option<&'static str>,
}

/// Whether `source` could name a file at all: the cheap test before the lexer runs. An escape in
/// a string can spell any name.
pub fn mentions(source: &str) -> bool {
    ["include", "path", "$", "\\x", "\\u{"]
        .iter()
        .any(|it| source.contains(it))
        || (source.contains("doc") && source.contains("concat"))
}

/// Whether `text` names a file macro: `include_str` or `include_bytes` as a word, or `include`
/// before `!`, `as` or a comment, or at the end of a line, where the next line of a doc comment can
/// go on with `!`. The word `include` inside a sentence does not.
pub fn names_a_file_macro(text: &str) -> bool {
    names(text)
}

/// In a complete document we can inspect the next line, unlike a single
/// comment token or one string in an attribute assembled from fragments.
pub fn document_names_a_file_macro(text: &str) -> bool {
    text::document(text)
}

fn names(text: &str) -> bool {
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
        let commented = rest.starts_with("/*") || rest.starts_with("//");
        rest.starts_with('!') || commented || renamed || ends_a_line
    })
}

/// What `source` names, `None` when the text does not lex.
pub fn named(source: &str) -> Option<Named> {
    let tokens = tokens(source)?;
    let unsure = text::unsure(source, &tokens);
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
            if self.punct(at, '$') && self.called(at + 1) {
                named.unsure = Some(THROUGH);
            }
            match self.ident(at) {
                Some(name) if MACROS.contains(&name) && self.ident(at + 1) == Some("as") => {
                    named.unsure = Some(RENAMED);
                }
                Some(name) if MACROS.contains(&name) && self.called(at) => {
                    match self.place(at + 3) {
                        Some(Place::Named(base, path)) => {
                            named.files.push((kind(name), base, path))
                        }
                        Some(Place::Built) => {}
                        None => named.unsure = Some(MADE),
                    }
                }
                Some("concat")
                    if self.called(at)
                        && !self.file_argument(at)
                        && attributes.iter().any(|range| {
                            range.contains(&at)
                                && (range.start..at)
                                    .any(|i| self.ident(i) == Some("doc") && self.punct(i + 1, '='))
                        }) =>
                {
                    if self
                        .doc_concat(at + 3)
                        .is_none_or(|text| names_a_file_macro(&text))
                    {
                        named.unsure = Some(IN_TEXT);
                    }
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

    // A file macro already checks its own argument in place(). That
    // argument builds a path, not the document returned by the macro.
    fn file_argument(&self, at: usize) -> bool {
        at.checked_sub(3).is_some_and(|i| {
            self.called(i) && self.ident(i).is_some_and(|name| MACROS.contains(&name))
        })
    }

    /// Adjacent pieces of a doc string can spell a macro name together.
    /// A nested expression may supply any name, so only accept plain strings.
    fn doc_concat(&self, mut at: usize) -> Option<String> {
        let mut text = String::new();
        while !self.closes(at) {
            text.push_str(&self.path(at)?);
            at += 1;
            if self.punct(at, ',') {
                at += 1;
            } else if !self.closes(at) {
                return None;
            }
        }
        Some(text)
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

    fn closes(&self, at: usize) -> bool {
        [')', ']', '}'].into_iter().any(|c| self.punct(at, c))
    }

    /// Whether the name at `at` is called as a macro.
    fn called(&self, at: usize) -> bool {
        self.punct(at + 1, '!') && self.opens(at + 2)
    }

    /// Where the path at `at`, a file macro's first argument, leads: a plain string, or `concat!`
    /// of `env!("CARGO_MANIFEST_DIR")` or `env!("OUT_DIR")` and plain strings that begin with `/`.
    /// Below `OUT_DIR` the path must stay there. `None` for any other, a string that does not
    /// decode among them.
    fn place(&self, at: usize) -> Option<Place> {
        if self
            .tokens
            .get(at)
            .is_some_and(|it| it.kind == Kind::Literal)
        {
            return Some(Place::Named(Base::Source, self.path(at)?));
        }
        let made = self.ident(at) == Some("concat") && self.called(at);
        if !made
            || self.ident(at + 3) != Some("env")
            || !self.called(at + 3)
            || !self.closes(at + 7)
        {
            return None;
        }
        let variable = self.path(at + 6)?;
        let (mut child, mut next) = (String::new(), at + 8);
        while self.punct(next, ',') && !self.closes(next + 1) {
            child.push_str(&self.path(next + 1)?);
            next += 2;
        }
        next += usize::from(self.punct(next, ','));
        let below = child.strip_prefix('/').filter(|_| self.closes(next))?;
        match variable.as_str() {
            "CARGO_MANIFEST_DIR" => Some(Place::Named(
                Base::Package,
                below.trim_start_matches('/').into(),
            )),
            "OUT_DIR" if !below.is_empty() && below.split('/').all(|part| part != "..") => {
                Some(Place::Built)
            }
            _ => None,
        }
    }

    /// The value of the plain string at `at`.
    fn path(&self, at: usize) -> Option<String> {
        let token = self.tokens.get(at).filter(|it| it.kind == Kind::Literal)?;
        cooked(token.text(self.source))
    }
}

/// Where a file macro's path leads.
enum Place {
    Named(Base, String),
    /// A fixed file below `OUT_DIR`.
    Built,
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
