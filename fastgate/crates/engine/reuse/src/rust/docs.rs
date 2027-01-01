//! The files that a Rust source names in `include!`, `include_str!` or `include_bytes!`, anywhere
//! in its code, as `#[doc = include_str!("../README.md")]` does, and the modules it places with
//! `#[path]`. Only rustdoc expands such a call under `#[cfg(doctest)]` or `#[cfg_attr(doc, ..)]`,
//! and it records no file that it reads. Collect known paths in both source and compiled Markdown
//! examples. Report uncertainty separately so another unresolved read cannot hide those paths.
//! Paths relative to the manifest name a file. A fixed path below `OUT_DIR` belongs to its build
//! script.

mod text;

use super::lexer::{Kind, Token, tokens};
use std::collections::BTreeMap;
use std::ops::Range;

/// The macros that bring in a file by its path.
const MACROS: [&str; 3] = ["include", "include_str", "include_bytes"];

/// An expression in a doc attribute can assemble an arbitrary file macro.
const IN_TEXT: &str = "builds doc text the scan cannot work out";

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

/// A path made from a literal folder, a macro argument and a literal ending.
/// The argument may itself contain folder separators.
#[derive(Debug, PartialEq, Eq)]
pub struct PartialPath {
    pub kind: Macro,
    pub folder: String,
    pub prefix: String,
    pub suffix: String,
}

/// What one source says about the files that rustdoc reads for it.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Named {
    /// Each path that a file macro gives, with the folder it begins in. A fixed file below
    /// `OUT_DIR` is not among them, because the build script that writes it stands for it.
    pub files: Vec<(Macro, Base, String)>,
    /// File macros whose arguments select a set of files below the source folder.
    pub partial: Vec<PartialPath>,
    /// Each plain path that a `path` attribute gives a module, as written.
    pub modules: Vec<String>,
    /// Why the source may bring in a file that no path above names.
    pub unsure: Option<&'static str>,
    /// First uncertain line in the source or Markdown document, counting from one.
    pub line: Option<usize>,
    /// Why a file macro may read a file that no path above names, at the first line where one may:
    /// one under another name, one called through a macro's argument, or one whose path the scan
    /// cannot work out. Rustdoc can then read any file. An example that the scan cannot parse
    /// leaves it unset and only makes the source `unsure`, because such text is most often no
    /// example at all, such as another language's code brought in as a string.
    pub unnamed: Option<(&'static str, Option<usize>)>,
}

impl Named {
    /// A file macro may read a file that no path names.
    fn uncertain(&mut self, why: &'static str, line: Option<usize>) {
        self.doubt(why, line);
        if self.unnamed.is_none_or(|(_, old)| earlier(line, old)) {
            self.unnamed = Some((why, line));
        }
    }

    /// The scan cannot read part of the text.
    fn doubt(&mut self, why: &'static str, line: Option<usize>) {
        if self.unsure.is_none() || earlier(line, self.line) {
            self.unsure = Some(why);
            self.line = line;
        }
    }

    /// The doubts of `other`, without the paths it names.
    fn doubts(&mut self, other: &Self) {
        if let Some(why) = other.unsure {
            self.doubt(why, other.line);
        }
        if let Some((why, line)) = other.unnamed {
            self.uncertain(why, line);
        }
    }

    fn extend(&mut self, other: Self) {
        self.doubts(&other);
        self.files.extend(other.files);
        self.modules.extend(other.modules);
        self.partial.extend(other.partial);
    }

    /// Moves each line this names by `to`, as for text that is part of a larger one.
    fn moved(&mut self, to: impl Fn(Option<usize>) -> Option<usize>) {
        self.line = to(self.line);
        if let Some((_, line)) = &mut self.unnamed {
            *line = to(*line);
        }
    }
}

/// Whether `line` comes before `old`, where a known line comes before an unknown one.
fn earlier(line: Option<usize>, old: Option<usize>) -> bool {
    line.is_some_and(|n| old.is_none_or(|old| n < old))
}

fn line_at(text: &str, offset: usize) -> usize {
    1 + text.as_bytes()[..offset]
        .iter()
        .filter(|&&b| b == b'\n')
        .count()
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

/// Files that rustdoc examples can read in a complete text that a source brings in, which may be a
/// Markdown document or anything else.
pub fn perhaps_document(text: &str) -> Named {
    text::perhaps_document(text)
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
    let all = tokens(source)?;
    // A plain comment between the parts of a call changes nothing it reads.
    let tokens = all.iter().copied().filter(Token::is_code).collect();
    let mut docs = Assembled::new();
    let mut named = Code { source, tokens }.named(Some(&mut docs));
    named.extend(text::in_source(source, &all, docs));
    Some(named)
}

/// Byte start of a doc concat! mapped to its end and its assembled text. Only the
/// complete string can be parsed as Markdown alongside the other doc comments.
type Assembled = BTreeMap<usize, (usize, String)>;

/// The code of a source, without its comments.
struct Code<'s> {
    source: &'s str,
    tokens: Vec<Token>,
}

impl Code<'_> {
    fn named(&self, mut docs: Option<&mut Assembled>) -> Named {
        let attributes = self.attributes();
        let mut named = Named::default();
        for at in 0..self.tokens.len() {
            let line = || Some(line_at(self.source, self.tokens[at].start));
            if self.punct(at, '$') && self.called(at + 1) {
                named.uncertain(THROUGH, line());
            }
            match self.ident(at) {
                Some(name) if MACROS.contains(&name) && self.ident(at + 1) == Some("as") => {
                    named.uncertain(RENAMED, line());
                }
                Some(name) if MACROS.contains(&name) && self.called(at) => {
                    match self.place(at + 3) {
                        Some(Place::Named(base, path)) => {
                            named.files.push((kind(name), base, path))
                        }
                        Some(Place::Built) => {}
                        None if let Some(path) = self.partial(kind(name), at + 3) => {
                            named.partial.push(path);
                        }
                        None => named.uncertain(MADE, line()),
                    }
                }
                Some("concat")
                    if let Some(docs) = docs.as_deref_mut()
                        && self.in_doc(at, &attributes) =>
                {
                    if let Some((end, text)) = self.doc_text(at, 0) {
                        docs.insert(self.tokens[at].start, (self.tokens[end].end, text));
                    } else {
                        named.uncertain(IN_TEXT, line());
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

    fn in_doc(&self, at: usize, attributes: &[Range<usize>]) -> bool {
        self.called(at)
            && !self.file_argument(at)
            && attributes.iter().any(|range| {
                range.contains(&at)
                    && (range.start..at)
                        .any(|i| self.ident(i) == Some("doc") && self.punct(i + 1, '='))
            })
    }

    // A file macro already checks its own argument in place(). That
    // argument builds a path, not the document returned by the macro.
    fn file_argument(&self, at: usize) -> bool {
        at.checked_sub(3).is_some_and(|i| {
            self.called(i) && self.ident(i).is_some_and(|name| MACROS.contains(&name))
        })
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

    /// Only a macro argument between literal strings can vary here. A call that builds
    /// the path itself may read other files or lead outside the known folder.
    fn partial(&self, kind: Macro, at: usize) -> Option<PartialPath> {
        if self.ident(at) != Some("concat") || !self.called(at) {
            return None;
        }
        let mut next = at + 3;
        let mut head = String::new();
        while !self.punct(next, '$') {
            head.push_str(&self.path(next)?);
            if !self.punct(next + 1, ',') {
                return None;
            }
            next += 2;
        }
        self.ident(next + 1)?;
        next += 2;
        let mut suffix = String::new();
        while self.punct(next, ',') && !self.closes(next + 1) {
            suffix.push_str(&self.path(next + 1)?);
            next += 2;
        }
        next += usize::from(self.punct(next, ','));
        let (folder, prefix) = head.rsplit_once('/')?;
        if !self.closes(next)
            || folder.is_empty()
            || suffix.is_empty()
            || suffix.contains(['/', '\\'])
        {
            return None;
        }
        Some(PartialPath {
            kind,
            folder: folder.into(),
            prefix: prefix.into(),
            suffix,
        })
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
