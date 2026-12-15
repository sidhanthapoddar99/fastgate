//! What the docs of a Rust source file bring in, and whether they may hold an example. rustdoc
//! builds each code block of a doc comment as a program of its own and records no file that it
//! reads, and no scan of the text can say what an example reads: a macro can take another name,
//! and a call can be split over lines or spelled with an escape. So docs that may hold a code block
//! are [`Read::Unknown`], and the test errs towards yes: three backticks or tildes anywhere, or a
//! line indented as far as an indented code block can start, counts as one.
//!
//! Neither does rustc record the file that `#[doc = include_str!(..)]` makes docs of when only
//! rustdoc expands it, as under `#[cfg_attr(doc, ..)]`, and a `#[path]` attribute or an
//! `include!` can bring in a source, with its doc comments, from anywhere. The scan accepts only
//! the forms it reads in full. Anything else is [`Read::Unknown`] too.

use super::lexer::{Kind, Token, tokens};
use std::iter::Peekable;
use std::str::Chars;

/// One read that the docs of a source file make.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Read {
    /// `#[doc = include_str!(..)]` makes docs of this file, relative to the source file's folder
    /// unless absolute. Its text can hold an example too.
    Docs(String),
    /// `#[path]` at the top of the file places a module at this Rust file, below the source file's
    /// folder.
    Module(String),
    /// Docs that may hold an example, or a form the scan does not read in full, so nobody can say
    /// what it brings in.
    Unknown(&'static str),
}

/// How many columns in a line of docs an indented code block starts.
const CODE_INDENT: usize = 4;

/// Whether `source` could hold docs or a read at all: the cheap test before the lexer runs.
pub fn mentions(source: &str) -> bool {
    ["///", "//!", "/**", "/*!", "doc", "path", "include"]
        .iter()
        .any(|word| source.contains(word))
}

/// Every read of the docs of `source`, `None` when the text does not lex.
pub fn reads(source: &str) -> Option<Vec<Read>> {
    let mut tokens = tokens(source)?;
    // A plain comment between the parts of an attribute or a call changes nothing they read.
    tokens.retain(|token| token.kind != Kind::Comment);
    let mut found = Vec::new();
    let mut docs = Docs::default();
    let mut depth = 0usize;
    for (at, token) in tokens.iter().enumerate() {
        match token.kind {
            Kind::Doc => match line_doc(token.text(source)) {
                Some(text) => {
                    let follows = at > 0 && tokens[at - 1].kind == Kind::Doc;
                    docs.comment(text, follows);
                }
                None => found.push(Read::Unknown(
                    "a block doc comment, whose layout the scan does not read",
                )),
            },
            Kind::Ident => found.extend(ident(source, &tokens, at, depth, &mut docs)),
            Kind::Punct('{') => depth += 1,
            Kind::Punct('}') => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    if docs.example() {
        found.push(Read::Unknown(
            "a doc example, which rustdoc builds with no record of the files it reads",
        ));
    }
    Some(found)
}

/// Whether `text`, a file that `#[doc = include_str!(..)]` makes docs of, may hold an example.
pub fn holds_example(text: &str) -> bool {
    let mut docs = Docs {
        included: true,
        ..Docs::default()
    };
    docs.string(text.to_owned());
    docs.example()
}

/// The text of a line doc comment, `None` for a block one.
fn line_doc(comment: &str) -> Option<&str> {
    comment
        .strip_prefix("///")
        .or_else(|| comment.strip_prefix("//!"))
}

/// The docs of one source file as rustdoc reads them: the text of its doc comments, and of its doc
/// attributes with their strings unescaped, in blocks: lines of doc comments one after another,
/// or one string.
#[derive(Default)]
struct Docs {
    blocks: Vec<Block>,
    /// Whether a doc attribute includes a file, whose lines rustdoc joins to the others.
    included: bool,
}

#[derive(Default)]
struct Block {
    lines: Vec<String>,
    /// Whether the block is a doc attribute's string.
    string: bool,
}

impl Docs {
    /// Adds the line of a doc comment, `follows` when the token before it is one too.
    fn comment(&mut self, line: &str, follows: bool) {
        match self.blocks.last_mut() {
            Some(block) if follows && !block.string => block.lines.push(line.to_owned()),
            _ => self.blocks.push(Block {
                lines: vec![line.to_owned()],
                string: false,
            }),
        }
    }

    fn string(&mut self, text: String) {
        let lines = text.lines().map(str::to_owned).collect();
        self.blocks.push(Block {
            lines,
            string: true,
        });
    }

    /// Whether the docs may hold a code block: a fence anywhere, or a line where an indented code
    /// block may start. rustdoc takes from each line of an item's docs the indent that all of
    /// them share, and counts each line of a doc attribute beside doc comments one column further
    /// in. The whole file is one item here, which shares no more indent than any of its items,
    /// and the lines of an included file, which the scan does not see here, may share none.
    fn example(&self) -> bool {
        let lines = || self.blocks.iter().flat_map(|block| &block.lines);
        if lines().any(|line| line.contains("```") || line.contains("~~~")) {
            return true;
        }
        let strings = self.blocks.iter().any(|block| block.string);
        let mixed = strings && self.blocks.iter().any(|block| !block.string);
        let further = |block: &Block| usize::from(block.string && (mixed || self.included));
        let shared = match self.included {
            true => 0,
            false => {
                let shares = self.blocks.iter().flat_map(|block| {
                    let lines = block.lines.iter().filter(|line| !line.trim().is_empty());
                    lines.map(move |line| leading(line, 1) + further(block))
                });
                shares.min().unwrap_or(0)
            }
        };
        let moved = |block: &Block| further(block) as isize - shared as isize;
        self.blocks
            .iter()
            .any(|block| coded(&block.lines, moved(block)))
    }
}

/// Whether an indented code block may start on a line of `lines`, a block that rustdoc moves by
/// `moved` columns: a line's indent, past the content of the list item it may continue, is that
/// wide, or the space after a list marker or a quote's `>`, where content starts one column on,
/// is wider. A tab counts as the widest it can be, and as the narrowest where it places the
/// content of a list item, so the scan errs towards a code block.
fn coded(lines: &[String], moved: isize) -> bool {
    let at = |width: usize| usize::try_from(width as isize + moved).unwrap_or(0);
    // The column where the content of the list item that the lines may continue starts.
    let mut item = 0;
    // Whether a list may start on the line: the first one, or one after a blank line.
    let mut open = true;
    for line in lines {
        if line.trim().is_empty() {
            open = true;
            continue;
        }
        let (wide, narrow) = (at(leading(line, CODE_INDENT)), at(leading(line, 1)));
        if narrow < item {
            item = 0;
        }
        if wide.saturating_sub(item) >= CODE_INDENT {
            return true;
        }
        let rest = line.trim_start_matches([' ', '\t']);
        if after_markers(rest) {
            return true;
        }
        if let Some(content) = list_item(rest, open).filter(|_| wide == narrow) {
            item = narrow + content;
        }
        open = false;
    }
    false
}

/// The width of the spaces and tabs at the front of `line`, a tab counting `tab` columns.
fn leading(line: &str, tab: usize) -> usize {
    let blanks = line.chars().take_while(|c| matches!(c, ' ' | '\t'));
    blanks.map(|c| if c == '\t' { tab } else { 1 }).sum()
}

/// Whether the space after a list marker or a quote's `>` at the front of `rest` is wide enough
/// to start a code block.
fn after_markers(rest: &str) -> bool {
    let marker = |c: &char| matches!(c, '>' | '-' | '+' | '*' | '.' | ')') || c.is_ascii_digit();
    let mut chars = rest.chars().peekable();
    while chars.next_if(marker).is_some() {
        while chars.next_if(marker).is_some() {}
        if width(&mut chars) > CODE_INDENT {
            return true;
        }
    }
    false
}

/// The column, from the front of `rest`, where the content of the list item that `rest` starts
/// begins, `None` when it may start none: an item has content, and an ordered one that may
/// continue a paragraph, unless a list may start on the line (`open`), is numbered 1. A line of
/// three or more `*` or `-` is a rule, and a tab leaves the column unsure.
fn list_item(rest: &str, open: bool) -> Option<usize> {
    let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    let first = rest.chars().next()?;
    let rule = rest.chars().filter(|c| *c == first).count() >= 3
        && rest.chars().all(|c| matches!(c, ' ') || c == first);
    let marker = match rest[digits..].chars().next()? {
        '.' | ')' if digits == 1 && first == '1' => 2,
        '.' | ')' if open && (1..=9).contains(&digits) => digits + 1,
        '-' | '+' | '*' if digits == 0 && !rule => 1,
        _ => return None,
    };
    let after = &rest[marker..];
    if !after.starts_with(' ') || after.trim().is_empty() || after.starts_with(" \t") {
        return None;
    }
    let spaces = leading(after, 1);
    let content = if spaces > CODE_INDENT { 1 } else { spaces };
    (!after[..spaces.min(after.len())].contains('\t')).then_some(marker + content)
}

/// The width of the spaces and tabs at the front of `chars`, which it takes.
fn width(chars: &mut Peekable<Chars<'_>>) -> usize {
    let mut width = 0;
    while let Some(c) = chars.next_if(|c| matches!(c, ' ' | '\t')) {
        width += if c == '\t' { CODE_INDENT } else { 1 };
    }
    width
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

/// The read that the identifier `tokens[at]` starts, at brace depth `depth`: an `include!` call,
/// or the `doc = ..` or `path = ..` part of an attribute. `None` when it is none of them.
fn ident(source: &str, tokens: &[Token], at: usize, depth: usize, docs: &mut Docs) -> Option<Read> {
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
        "doc" => doc_value(source, &tokens[at + 2..], docs),
        "path" => Some(path_value(source, tokens.get(at + 2), depth)),
        _ => None,
    }
}

/// The read of the value of `doc =`, whose tokens start `rest`: a plain string joins `docs`, a
/// file for `include_str!` of a plain string, and `Unknown` for anything else, such as a macro's
/// `$doc` or a path to `include_str!`.
fn doc_value(source: &str, rest: &[Token], docs: &mut Docs) -> Option<Read> {
    let text = |at: usize| rest.get(at).map(|token| token.text(source));
    let kind = |at: usize| rest.get(at).map(|token| token.kind);
    match kind(0) {
        Some(Kind::Literal) => match text(0).and_then(cooked) {
            Some(text) => {
                docs.string(text);
                None
            }
            None => Some(unknown_doc()),
        },
        Some(Kind::Ident) if text(0).map(bare) == Some("include_str") => {
            let plain = rest.get(3).filter(|it| it.kind == Kind::Literal);
            let plain = plain.and_then(|it| cooked(it.text(source)));
            let call = [kind(1), kind(2), kind(4)];
            let punct = [Kind::Punct('!'), Kind::Punct('('), Kind::Punct(')')].map(Some);
            match plain {
                Some(path) if call == punct => {
                    docs.included = true;
                    Some(Read::Docs(path))
                }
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
    let value = value.and_then(|token| cooked(token.text(source)));
    let below = |path: &str| {
        let mut parts = path.split(['/', '\\']);
        !path.starts_with(['/', '\\']) && parts.all(|part| !part.is_empty() && part != "..")
    };
    match value {
        Some(path) if depth == 0 && path.ends_with(".rs") && below(&path) => Read::Module(path),
        _ => Read::Unknown("a `#[path]` that fastgate cannot place"),
    }
}

#[cfg(test)]
mod tests;
