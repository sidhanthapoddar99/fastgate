//! Markdown chooses the examples. Rust tokens inside each compiled example
//! distinguish an actual macro from a comment or a quoted sample program.

use super::{Assembled, Code, Kind, MACROS, Named, Token, cooked, line_at, names_a_file_macro};
use crate::rust::lexer;
use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};

const UNREADABLE: &str = "contains a Rust example the scan cannot parse";

pub(super) fn in_source(source: &str, all: &[Token], mut joined: Assembled) -> Named {
    let mut found = Named::default();
    let mut docs = Comments::default();
    let mut at = 0;
    while let Some(token) = all.get(at) {
        match token.kind {
            Kind::Doc => docs.append(token.text(source), token.start),
            Kind::Comment => {}
            Kind::Punct('#') if let Some(expr) = doc_value(source, all, at) => {
                if let Some((end, text)) = joined.remove(&all[expr].start) {
                    docs.assembled = true;
                    docs.literal(&text, all[expr], source);
                    at = all.partition_point(|t| t.start < end);
                } else if let Some(text) = cooked(all[expr].text(source)) {
                    docs.literal(&text, all[expr], source);
                    at = expr + 1;
                } else {
                    docs.flush(source, &mut found);
                }
            }
            Kind::Ident if let Some((end, text)) = joined.remove(&token.start) => {
                // A conditional doc attribute may live inside cfg_attr.
                docs.flush(source, &mut found);
                docs.assembled = true;
                docs.literal(&text, *token, source);
                at = all.partition_point(|t| t.start < end) - 1;
            }
            _ => {
                docs.flush(source, &mut found);
                // A literal passed to a macro may itself be a document.
                if token.kind == Kind::Literal
                    && let Some(markdown) = cooked(token.text(source))
                {
                    let mut prior = all[..at].iter().rev().filter(|t| t.is_code());
                    let mut word = || prior.next().map(|t| super::bare(t.text(source)));
                    let doc = word() == Some("=") && word() == Some("doc");
                    let mut other = match doc && matches!(word(), Some("[" | ",")) {
                        true => document(&markdown),
                        false => perhaps_document(&markdown),
                    };
                    if other.unsure.is_some() {
                        other.moved(|_| Some(line_at(source, token.start)));
                    }
                    found.extend(other);
                }
            }
        }
        at += 1;
    }
    docs.flush(source, &mut found);
    found
}

fn doc_value(source: &str, all: &[Token], at: usize) -> Option<usize> {
    let text = |i| all.get(i).map(|t: &Token| t.text(source));
    let open = at + 1 + usize::from(text(at + 1) == Some("!"));
    if text(open) != Some("[")
        || text(open + 1) != Some("doc")
        || text(open + 2) != Some("=")
        || text(open + 3).is_none()
    {
        return None;
    }
    Some(open + 3)
}

/// Keep one source offset per Markdown line. Comments need not occupy consecutive
/// source lines, and one string can supply multiple lines through escapes.
#[derive(Default)]
struct Comments {
    markdown: String,
    offsets: Vec<usize>,
    assembled: bool,
}

impl Comments {
    fn append(&mut self, comment: &str, mut offset: usize) {
        let block = comment.starts_with("/*");
        let body = &comment[3..comment.len() - if block { 2 } else { 0 }];
        offset += 3;
        for line in body.split('\n') {
            self.offsets.push(offset);
            offset += line.len() + 1;
            let line = if block {
                line.trim_start().strip_prefix('*').unwrap_or(line)
            } else {
                line
            };
            self.markdown
                .push_str(line.strip_prefix(' ').unwrap_or(line));
            self.markdown.push('\n');
        }
    }

    fn literal(&mut self, text: &str, token: Token, source: &str) {
        let mut lines = token.text(source).match_indices('\n');
        let mut offset = token.start;
        for line in text.split('\n') {
            self.offsets.push(offset);
            if let Some((i, _)) = lines.next() {
                offset = token.start + i + 1;
            }
            self.markdown.push_str(line);
            self.markdown.push('\n');
        }
    }

    fn flush(&mut self, source: &str, found: &mut Named) {
        if self.markdown.is_empty() {
            return;
        }
        let mut other = if self.assembled {
            self.assembled = false;
            assembled(&self.markdown)
        } else {
            document(&self.markdown)
        };
        other.moved(|line| {
            let offset = line.and_then(|line| self.offsets.get(line - 1));
            offset.map(|&offset| line_at(source, offset))
        });
        found.extend(other);
        self.markdown.clear();
        self.offsets.clear();
    }
}

/// An attribute assembled from fragments may itself form just part of an example.
/// Check a bare alias or unresolved call too, without treating prose as a file read.
fn assembled(markdown: &str) -> Named {
    let mut found = document(markdown);
    if !markdown.contains('`') && !markdown.contains("~~~") && names_a_file_macro(markdown) {
        found.doubts(&reads(markdown));
    }
    found
}

/// Like [`document`], for a text that may be none, such as a script or a web page that a program
/// holds as a string. What looks like an example there and cannot be parsed is most often its own
/// language, so it is a doubt only when the text names a file macro.
pub(super) fn perhaps_document(text: &str) -> Named {
    let mut found = document(text);
    if found.unsure == Some(UNREADABLE) && found.unnamed.is_none() && !names_a_file_macro(text) {
        found.unsure = None;
        found.line = None;
    }
    found
}

/// What the examples of a Markdown document read.
pub(super) fn document(markdown: &str) -> Named {
    let mut found = Named::default();
    if !possible(markdown) {
        return found;
    }
    let mut code = String::new();
    let mut start = 0;
    let mut rust = false;
    let options = Options::ENABLE_TABLES
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS;
    for (event, range) in Parser::new_ext(markdown, options).into_offset_iter() {
        match event {
            Event::Start(Tag::CodeBlock(kind)) => {
                rust = match kind {
                    CodeBlockKind::Indented => true,
                    CodeBlockKind::Fenced(info) => compiled(&info),
                };
                code.clear();
            }
            Event::Text(s) if rust => {
                if code.is_empty() {
                    start = range.start;
                }
                code.push_str(&s);
            }
            Event::End(TagEnd::CodeBlock) if rust => {
                let mut other = reads(&code);
                let above = line_at(markdown, start) - 1;
                other.moved(|line| line.map(|line| line + above));
                found.extend(other);
                rust = false;
            }
            _ => {}
        }
    }
    found
}

fn possible(source: &str) -> bool {
    source.contains("include") || source.contains('$') || source.contains("path")
}

fn compiled(info: &str) -> bool {
    let tags = info
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|t| !t.is_empty());
    let mut rust = false;
    let mut other = false;
    for tag in tags {
        match tag {
            "ignore" | "text" => return false,
            "rust" => rust = true,
            "should_panic" | "no_run" | "compile_fail" | "allow_fail" | "test_harness"
            | "standalone_crate" => {}
            _ if tag.starts_with("edition")
                || tag.starts_with("ignore-")
                || tag.starts_with('E') => {}
            _ => other = true,
        }
    }
    rust || !other
}

fn reads(code: &str) -> Named {
    if !possible(code) {
        return Named::default();
    }
    let body = code
        .lines()
        .map(|line| {
            let trimmed = line.trim();
            if trimmed == "#" {
                ""
            } else if trimmed.starts_with("##") {
                &trimmed[1..]
            } else {
                trimmed.strip_prefix("# ").unwrap_or(line)
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    let Some(tokens) = lexer::code(&body) else {
        return Named {
            unsure: Some(UNREADABLE),
            line: body.lines().position(possible).map(|i| i + 1),
            ..Named::default()
        };
    };
    let code = Code {
        source: &body,
        tokens: tokens.into_iter().filter(Token::is_code).collect(),
    };
    let mut found = code.named(None);
    if let Some(offset) = unbalanced(&code.tokens) {
        found.doubt(UNREADABLE, Some(line_at(&body, offset)));
    }
    found
}

/// An unterminated quoted sample can look like a Rust lifetime to the lexer.
/// Reject the unmatched delimiter without discarding any resolved file paths.
fn unbalanced(tokens: &[Token]) -> Option<usize> {
    let mut stack = Vec::new();
    for token in tokens {
        let close = match token.kind {
            Kind::Punct('(') => ')',
            Kind::Punct('[') => ']',
            Kind::Punct('{') => '}',
            Kind::Punct(c @ (')' | ']' | '}')) => {
                if stack.pop().map(|(expected, _)| expected) != Some(c) {
                    return Some(token.start);
                }
                continue;
            }
            _ => continue,
        };
        stack.push((close, token.start));
    }
    stack.first().map(|&(_, at)| at)
}

impl Code<'_> {
    fn invocation(&self, mut at: usize) -> Option<usize> {
        if self.punct(at, ':') && self.punct(at + 1, ':') {
            at += 2;
        }
        while self.ident(at).is_some() && self.punct(at + 1, ':') && self.punct(at + 2, ':') {
            at += 3;
        }
        (self.ident(at).is_some() && self.called(at)).then_some(at)
    }

    fn standard(&self, start: usize, call: usize) -> bool {
        let start = start + usize::from(self.punct(start, ':')) * 2;
        start == call || (call == start + 3 && matches!(self.ident(start), Some("std" | "core")))
    }

    /// A nonliteral fragment can finish a file macro's name or supply its argument.
    /// Keep that uncertainty, even when the fragment itself reads nothing.
    pub(super) fn doc_text(&self, call: usize, depth: usize) -> Option<(usize, String)> {
        if depth > 64 {
            return None;
        }
        let mut at = call + 3;
        match self.ident(call)? {
            "concat" => {}
            "stringify" | "env" | "option_env" | "line" | "column" | "file" | "module_path"
            | "cfg" => return Some((self.arguments_end(at, depth + 1)?, "\0".into())),
            _ => return None,
        }
        let mut text = String::new();
        while !self.closes(at) {
            if let Some(inner) = self.invocation(at) {
                if !self.standard(at, inner) {
                    return None;
                }
                let (end, part) = self.doc_text(inner, depth + 1)?;
                text.push_str(&part);
                at = end + 1;
            } else {
                text.push_str(&self.path(at)?);
                at += 1;
            }
            if self.punct(at, ',') {
                at += 1;
            } else if !self.closes(at) {
                return None;
            }
        }
        if text.contains('\0') && (names_a_file_macro(&text) || split_name(&text)) {
            return None;
        }
        Some((at, text))
    }

    fn arguments_end(&self, mut at: usize, nesting: usize) -> Option<usize> {
        let mut depth = 0;
        while let Some(token) = self.tokens.get(at) {
            if token.kind == Kind::Ident
                && let Some(inner) = self.invocation(at)
            {
                if !self.standard(at, inner) {
                    return None;
                }
                at = self.doc_text(inner, nesting)?.0 + 1;
                continue;
            }
            if self.closes(at) {
                if depth == 0 {
                    return Some(at);
                }
                depth -= 1;
            } else if self.opens(at) {
                depth += 1;
            }
            at += 1;
        }
        None
    }
}

/// Either side of an unknown fragment can be part of a file macro's name.
fn split_name(text: &str) -> bool {
    text.match_indices('\0').any(|(at, _)| {
        let (before, after) = text.split_at(at);
        let word = |c: char| !c.is_alphanumeric() && c != '_';
        let left = before.rsplit(word).next().unwrap_or_default();
        let right = after[1..].split(word).next().unwrap_or_default();
        MACROS.iter().any(|name| {
            (!left.is_empty() && name.starts_with(left))
                || (!right.is_empty() && name.ends_with(right))
        })
    })
}
