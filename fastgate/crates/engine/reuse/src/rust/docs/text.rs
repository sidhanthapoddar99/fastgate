//! Markdown chooses the examples. Rust tokens inside each compiled example
//! distinguish an actual macro from a comment or a quoted sample program.

use super::{Code, Kind, Token, cooked, tokens};
use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};

pub(super) fn unsure(source: &str, all: &[Token]) -> bool {
    let mut docs = String::new();
    let mut at = 0;
    while let Some(token) = all.get(at) {
        match token.kind {
            Kind::Doc => append(&mut docs, token.text(source)),
            Kind::Comment => {}
            Kind::Punct('#') if let Some((end, line)) = literal_doc(source, all, at) => {
                docs.push_str(&line);
                docs.push('\n');
                at = end;
            }
            _ => {
                if document(&docs) {
                    return true;
                }
                docs.clear();
                // A literal passed to a macro may itself be a document.
                if token.kind == Kind::Literal
                    && cooked(token.text(source)).is_some_and(|s| document(&s))
                {
                    return true;
                }
            }
        }
        at += 1;
    }
    document(&docs)
}

fn literal_doc(source: &str, all: &[Token], at: usize) -> Option<(usize, String)> {
    let text = |i| all.get(i).map(|t: &Token| t.text(source));
    let open = at + 1 + usize::from(text(at + 1) == Some("!"));
    if text(open) != Some("[")
        || text(open + 1) != Some("doc")
        || text(open + 2) != Some("=")
        || text(open + 4) != Some("]")
    {
        return None;
    }
    Some((open + 4, cooked(text(open + 3)?)?))
}

fn append(docs: &mut String, comment: &str) {
    let block = comment.starts_with("/*");
    let body = &comment[3..comment.len() - if block { 2 } else { 0 }];
    for line in body.split('\n') {
        let line = if block {
            line.trim_start().strip_prefix('*').unwrap_or(line)
        } else {
            line
        };
        docs.push_str(line.strip_prefix(' ').unwrap_or(line));
        docs.push('\n');
    }
}

pub(super) fn document(markdown: &str) -> bool {
    if !markdown.contains("include") {
        return false;
    }
    let mut code = String::new();
    let mut rust = false;
    let options = Options::ENABLE_TABLES
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS;
    for event in Parser::new_ext(markdown, options) {
        match event {
            Event::Start(Tag::CodeBlock(kind)) => {
                rust = match kind {
                    CodeBlockKind::Indented => true,
                    CodeBlockKind::Fenced(info) => compiled(&info),
                };
                code.clear();
            }
            Event::Text(s) if rust => code.push_str(&s),
            Event::End(TagEnd::CodeBlock) => {
                if rust && reads(&code) {
                    return true;
                }
                rust = false;
            }
            _ => {}
        }
    }
    false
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

fn reads(code: &str) -> bool {
    if !code.contains("include") {
        return false;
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
    let Some(tokens) = tokens(&body) else {
        return true;
    };
    let code = Code {
        source: &body,
        tokens: tokens.into_iter().filter(Token::is_code).collect(),
    };
    let named = code.named();
    named.unsure.is_some() || !named.files.is_empty() || !named.modules.is_empty()
}
