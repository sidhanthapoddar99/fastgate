//! A small Rust lexer: enough to find brackets, attributes and macro calls in source text, with the
//! byte span of every token. It knows comments, every string, character and lifetime form, and raw
//! identifiers, so a brace inside any of them is never taken for code. Text it cannot read to the
//! end, such as an unclosed string or comment, is `None`, and every caller then proves nothing.

/// What one token is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    /// A plain comment, which no compiler reads.
    Comment,
    /// A doc comment, which is an attribute.
    Doc,
    /// A string, byte string, C string or character, raw or not, with its suffix apart.
    Literal,
    Lifetime,
    Ident,
    Number,
    /// One character of punctuation.
    Punct(char),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Token {
    pub(crate) kind: Kind,
    pub(crate) start: usize,
    pub(crate) end: usize,
}

impl Token {
    pub(crate) fn text<'t>(&self, source: &'t str) -> &'t str {
        &source[self.start..self.end]
    }

    /// Whether the token is code, not a comment of either kind.
    pub(crate) fn is_code(&self) -> bool {
        !matches!(self.kind, Kind::Comment | Kind::Doc)
    }
}

/// Every token of `source`, or `None` when the text does not lex to its end. A shebang line or a
/// front matter block is `None` too, because neither is read here.
pub(crate) fn tokens(source: &str) -> Option<Vec<Token>> {
    let shebang = source.starts_with("#!") && !source[2..].trim_start().starts_with('[');
    if shebang || source.starts_with("---") {
        return None;
    }
    code(source)
}

pub(crate) fn code(source: &str) -> Option<Vec<Token>> {
    let mut out = Vec::new();
    let mut at = 0;
    while at < source.len() {
        let rest = &source[at..];
        let first = rest.chars().next()?;
        if first.is_whitespace() {
            at += first.len_utf8();
            continue;
        }
        let (kind, length) = token(rest, first)?;
        out.push(Token {
            kind,
            start: at,
            end: at + length,
        });
        at += length;
    }
    Some(out)
}

/// The kind and byte length of the token at the start of `rest`, which begins with `first`.
fn token(rest: &str, first: char) -> Option<(Kind, usize)> {
    if let Some(found) = comment(rest) {
        return found;
    }
    if let Some(length) = raw_string(rest) {
        return Some((Kind::Literal, length?));
    }
    if let Some(length) = quoted(rest) {
        return Some((Kind::Literal, length?));
    }
    if let Some(found) = quote_mark(rest) {
        return found;
    }
    if let Some(after) = rest.strip_prefix("r#")
        && after.starts_with(ident_start)
    {
        return Some((Kind::Ident, 2 + ident_length(after)));
    }
    if ident_start(first) {
        return Some((Kind::Ident, ident_length(rest)));
    }
    if first.is_ascii_digit() {
        return Some((Kind::Number, ident_length(rest)));
    }
    Some((Kind::Punct(first), first.len_utf8()))
}

/// A comment at the start of `rest`: `None` when there is none, `Some(None)` when it never ends.
fn comment(rest: &str) -> Option<Option<(Kind, usize)>> {
    if rest.starts_with("//") {
        let length = rest.find('\n').unwrap_or(rest.len());
        let line = &rest[..length];
        let doc = (line.starts_with("///") && !line.starts_with("////")) || line.starts_with("//!");
        return Some(Some((if doc { Kind::Doc } else { Kind::Comment }, length)));
    }
    if !rest.starts_with("/*") {
        return None;
    }
    let mut depth = 0usize;
    let mut at = 0;
    let bytes = rest.as_bytes();
    while at + 1 < bytes.len() {
        match &bytes[at..at + 2] {
            b"/*" => {
                depth += 1;
                at += 2;
            }
            b"*/" => {
                depth -= 1;
                at += 2;
                if depth == 0 {
                    let text = &rest[..at];
                    let outer = text.starts_with("/**") && !text.starts_with("/***") && at > 4;
                    let doc = outer || text.starts_with("/*!");
                    return Some(Some((if doc { Kind::Doc } else { Kind::Comment }, at)));
                }
            }
            _ => at += 1,
        }
    }
    Some(None)
}

/// A raw string, `r"…"`, `r#"…"#`, `br…` or `cr…`: `None` when `rest` starts with none, `Some(None)`
/// when it never closes.
fn raw_string(rest: &str) -> Option<Option<usize>> {
    let prefix = ["br", "cr", "r"]
        .into_iter()
        .find(|prefix| rest.starts_with(prefix))?;
    let after = &rest[prefix.len()..];
    let hashes = after.len() - after.trim_start_matches('#').len();
    if !after[hashes..].starts_with('"') {
        return None;
    }
    let body = prefix.len() + hashes + 1;
    let close = format!("\"{}", "#".repeat(hashes));
    Some(rest[body..].find(&close).map(|at| body + at + close.len()))
}

/// A string with escapes, `"…"`, `b"…"` or `c"…"`: `None` when `rest` starts with none,
/// `Some(None)` when it never closes.
fn quoted(rest: &str) -> Option<Option<usize>> {
    let body = ["b\"", "c\"", "\""]
        .into_iter()
        .find(|prefix| rest.starts_with(prefix))?
        .len();
    Some(closing(rest, body, b'"'))
}

/// The end of a literal that started before `from` and closes with `quote`, past escapes.
fn closing(rest: &str, from: usize, quote: u8) -> Option<usize> {
    let bytes = rest.as_bytes();
    let mut at = from;
    while at < bytes.len() {
        match bytes[at] {
            b'\\' => at += 2,
            byte if byte == quote => return Some(at + 1),
            _ => at += 1,
        }
    }
    None
}

/// A character, a byte or a lifetime at the start of `rest`: `None` when it starts with none of
/// them, `Some(None)` when it is none of them although it starts with a quote mark.
fn quote_mark(rest: &str) -> Option<Option<(Kind, usize)>> {
    let skip = if rest.starts_with("b'") {
        1
    } else if rest.starts_with('\'') {
        0
    } else {
        return None;
    };
    let body = &rest[skip + 1..];
    let mut chars = body.chars();
    let found = match (chars.next(), chars.next()) {
        (Some('\\'), _) => closing(rest, skip + 1, b'\'').map(|end| (Kind::Literal, end)),
        (Some(one), Some('\'')) if one != '\'' => {
            Some((Kind::Literal, skip + 1 + one.len_utf8() + 1))
        }
        (Some(one), _) if skip == 0 && ident_start(one) => {
            Some((Kind::Lifetime, 1 + ident_length(body)))
        }
        _ => None,
    };
    Some(found)
}

fn ident_start(c: char) -> bool {
    c == '_' || c.is_alphabetic()
}

/// The byte length of the identifier or number at the start of `text`.
fn ident_length(text: &str) -> usize {
    text.find(|c: char| !(c == '_' || c.is_alphanumeric()))
        .unwrap_or(text.len())
}

#[cfg(test)]
mod tests {
    use super::{Kind, tokens};

    fn kinds(source: &str) -> Vec<(Kind, &str)> {
        let found = tokens(source).expect("lexes");
        found.iter().map(|t| (t.kind, t.text(source))).collect()
    }

    #[test]
    fn braces_inside_strings_comments_and_characters_are_not_code() {
        let source = r##"let a = "{"; let b = r#"}"#; let c = '{'; /* { /* } */ */ // }
let d = b'}'; let e = br"{"; let f = c"}"; 'outer: loop {}"##;
        let braces: Vec<_> = kinds(source)
            .into_iter()
            .filter(|(kind, _)| matches!(kind, Kind::Punct('{' | '}')))
            .collect();
        assert_eq!(braces, [(Kind::Punct('{'), "{"), (Kind::Punct('}'), "}")]);
    }

    #[test]
    fn lifetimes_characters_and_raw_identifiers_are_told_apart() {
        let found = kinds("fn f<'a>(x: &'a str) -> char { r#type; '\\'' ; 'é' }");
        assert!(found.contains(&(Kind::Lifetime, "'a")));
        assert!(found.contains(&(Kind::Literal, "'\\''")));
        assert!(found.contains(&(Kind::Literal, "'é'")));
        assert!(found.contains(&(Kind::Ident, "r#type")));
    }

    #[test]
    fn doc_comments_are_attributes_and_plain_comments_are_not() {
        let found = kinds("/// a\n//// b\n//! c\n/** d */\n/*** e */\n/**/\nx");
        let doc: Vec<_> = found.iter().map(|(kind, _)| *kind == Kind::Doc).collect();
        assert_eq!(doc, [true, false, true, true, false, false, false]);
    }

    #[test]
    fn text_that_does_not_end_is_refused() {
        for source in [
            "\"open",
            "/* open",
            "r#\"open\"",
            "'",
            "#!/bin/sh\nfn f() {}",
            "---\n",
        ] {
            assert_eq!(tokens(source), None, "{source}");
        }
        assert!(tokens("#![allow(dead_code)]\nfn f() {}").is_some());
    }
}
