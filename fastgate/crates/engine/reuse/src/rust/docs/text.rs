//! A line break in prose, a value returned from a match and an example containing
//! sample source code can all contain the name of a file macro without calling it.

use super::{Kind, Token, cooked, names, names_a_file_macro, tokens};

pub(super) fn unsure(source: &str, tokens: &[Token]) -> bool {
    let mut at = 0;
    while let Some(token) = tokens.get(at) {
        let text = token.text(source);
        match token.kind {
            Kind::Doc if text.starts_with("//") => {
                let mut lines = Vec::new();
                let prefix = &text[..3];
                while let Some(next) = tokens.get(at).filter(|t| t.kind == Kind::Doc)
                    && let Some(line) = next.text(source).strip_prefix(prefix)
                {
                    lines.push(line.strip_prefix(' ').unwrap_or(line));
                    at += 1;
                }
                if comments(&lines) {
                    return true;
                }
                continue;
            }
            Kind::Doc if names_a_file_macro(text) => return true,
            Kind::Literal => {
                let value = cooked(text);
                let value = value.as_deref().unwrap_or(text);
                if names_a_file_macro(value) && !returned(source, tokens, at, value) {
                    return true;
                }
            }
            _ => {}
        }
        at += 1;
    }
    false
}

/// In a run of line comments a following ordinary word cannot be the bang
/// of a call. A rename ends at the alias, never with two adjacent words.
pub(super) fn prose(rest: &str) -> bool {
    // An inline code span following a line wrap cannot complete a call.
    // Leave fenced blocks and rustdoc's hidden lines to the conservative scan.
    if let Some(span) = rest.strip_prefix('`')
        && !span.starts_with('`')
        && span.lines().next().is_some_and(|line| line.contains('`'))
    {
        return true;
    }
    let word = |s: &str| s.chars().take_while(|c| c.is_ascii_alphabetic()).count();
    let n = word(rest);
    if n == 0 {
        return false;
    }
    if &rest[..n] != "as" {
        return true;
    }
    let name = rest[n..].trim_start();
    let end = word(name);
    end > 0 && name[end..].starts_with(char::is_whitespace) && word(name[end..].trim_start()) > 0
}

/// Accept a simple label used directly as a match arm's value or format.
/// Never do this inside an attribute or in the input or body of a macro.
fn returned(source: &str, all: &[Token], at: usize, value: &str) -> bool {
    if !value.ends_with("include")
        || !value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || ".-_".contains(c))
    {
        return false;
    }
    let preceding = |n| at.checked_sub(n).map(|i| all[i].text(source));
    let format = preceding(1) == Some(",")
        && preceding(3) == Some("(")
        && preceding(4) == Some("!")
        && preceding(5) == Some("write");
    let offset = if format { 5 } else { 0 };
    if preceding(offset + 1) != Some(">") || preceding(offset + 2) != Some("=") {
        return false;
    }
    let mut stack = Vec::new();
    for (i, t) in all[..at - offset].iter().enumerate() {
        match t.kind {
            Kind::Punct('(' | '[' | '{') => stack.push(i),
            Kind::Punct(')' | ']' | '}') => {
                stack.pop();
            }
            _ => {}
        }
    }
    let Some(&open) = stack.last() else {
        return false;
    };
    open >= 2
        && all[open - 2].text(source) == "match"
        && stack.into_iter().all(|i| {
            all[i].kind == Kind::Punct('{')
                && !all[..i]
                    .iter()
                    .rev()
                    .filter(|t| t.is_code())
                    .take(2)
                    .any(|t| t.kind == Kind::Punct('!'))
        })
}

/// Only a complete, plain fenced example has a known start for the Rust
/// lexer. Indented code, other Markdown and a broken fence stay conservative.
fn comments(lines: &[&str]) -> bool {
    if !lines.iter().any(|line| names_a_file_macro(line)) {
        return false;
    }
    let text = lines.join("\n");
    if !names(&text, true) {
        return false;
    }
    let fences: Vec<_> = lines
        .iter()
        .enumerate()
        .filter(|(_, line)| line.contains("```") || line.contains("~~~"))
        .map(|(i, _)| i)
        .collect();
    let [start, end] = fences.as_slice() else {
        return true;
    };
    if !matches!(lines[*start], "```rust" | "```") || lines[*end] != "```" {
        return true;
    }
    if names(&lines[..*start].join("\n"), true) || names(&lines[*end + 1..].join("\n"), true) {
        return true;
    }
    let body = lines[*start + 1..*end]
        .iter()
        .map(|line| line.trim_start().strip_prefix("# ").unwrap_or(line))
        .collect::<Vec<_>>()
        .join("\n");
    example(body)
}

/// Restrict the exception to raw string initializers. A file macro in any
/// surrounding code, including a hidden line, must still be seen.
fn example(mut source: String) -> bool {
    let Some(code) = tokens(&source) else {
        return true;
    };
    let mut values = Vec::new();
    for group in code.windows(5) {
        let [a, b, c, d, e] = group else {
            continue;
        };
        if a.text(&source) == "let"
            && b.kind == Kind::Ident
            && c.text(&source) == "="
            && d.kind == Kind::Literal
            && d.text(&source).starts_with("r#")
            && cooked(d.text(&source)).is_some()
            && e.text(&source) == ";"
        {
            values.push(d.start..d.end);
        }
    }
    for range in values.into_iter().rev() {
        source.replace_range(range, "\"\"");
    }
    names_a_file_macro(&source)
}
