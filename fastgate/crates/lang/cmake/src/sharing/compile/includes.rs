//! What a file can make the compiler look for: the names in its `#include`, `#include_next`,
//! `#import`, `#embed`, `__has_include` and `__has_embed`, in every branch, and whether it names
//! the moment of the compile. The compiler's own list says which files it read; these names say
//! where else a file of such a name could have been found.

use serde::{Deserialize, Serialize};

/// The names one file includes.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Includes {
    /// `"name"`: looked for beside the file first.
    pub quoted: Vec<String>,
    /// `<name>`.
    pub angled: Vec<String>,
    /// A name that a macro gives to an include, which cannot be read here.
    pub computed: bool,
    /// A name that a macro gives to `__has_include` or `__has_embed`. Such an ask may answer
    /// for a file that was not there, so no look can follow it.
    pub asked_computed: bool,
    /// `__DATE__` or `__TIME__`, which `SOURCE_DATE_EPOCH` fixes.
    pub date: bool,
    /// `__TIMESTAMP__`, the source's own time.
    pub timestamp: bool,
}

const DIRECTIVES: [&str; 4] = ["include_next", "include", "import", "embed"];
const ASKS: [&str; 3] = ["__has_include_next", "__has_include", "__has_embed"];

/// The names in `text`.
pub(crate) fn scan(text: &[u8]) -> Includes {
    let text = cleaned(&String::from_utf8_lossy(text));
    let mut found = Includes {
        date: text.contains("__DATE__") || text.contains("__TIME__"),
        timestamp: text.contains("__TIMESTAMP__"),
        ..Includes::default()
    };
    for line in text.lines() {
        if let Some(rest) = directive(line) {
            add(&mut found, rest, false);
        }
    }
    let first = |from: usize| {
        let found = ASKS
            .iter()
            .filter_map(|ask| Some((from + text[from..].find(ask)?, ask.len())));
        // At one place the longest name is the one written.
        found.min_by_key(|&(at, len)| (at, std::cmp::Reverse(len)))
    };
    let mut from = 0;
    while let Some((at, len)) = first(from) {
        let after = text[at + len..].trim_start();
        // Only a call counts: in prose, and in `#ifdef __has_include`, no `(` follows.
        if let Some(inside) = after.strip_prefix('(')
            && !defines(&text[..at])
        {
            add(&mut found, inside, true);
        }
        from = at + len;
    }
    found.quoted.sort();
    found.quoted.dedup();
    found.angled.sort();
    found.angled.dedup();
    found
}

/// What follows an include directive in `line`.
fn directive(line: &str) -> Option<&str> {
    let line = line.trim_start().strip_prefix('#')?.trim_start();
    let word = DIRECTIVES.iter().find(|word| line.starts_with(**word))?;
    let rest = &line[word.len()..];
    let joined = rest.starts_with(|letter: char| letter.is_alphanumeric() || letter == '_');
    (!joined).then_some(rest)
}

/// The text as the preprocessor's first phases leave it: a line that ends in a backslash joined
/// to the next, and each comment a space. A string, a character and the name after an include
/// directive or an ask keep their letters.
fn cleaned(text: &str) -> String {
    let joined = text.replace("\\\r\n", "").replace("\\\n", "");
    let mut out = String::with_capacity(joined.len());
    let mut letters = joined.chars().peekable();
    let mut close: Option<char> = None;
    while let Some(letter) = letters.next() {
        if let Some(end) = close {
            out.push(letter);
            if letter == '\\' && end != '>' {
                out.extend(letters.next());
            } else if letter == end || letter == '\n' {
                close = None;
            }
            continue;
        }
        match (letter, letters.peek()) {
            ('/', Some('*')) => {
                letters.next();
                let mut last = ' ';
                for letter in letters.by_ref() {
                    if letter == '\n' {
                        out.push('\n');
                    }
                    if last == '*' && letter == '/' {
                        break;
                    }
                    last = letter;
                }
                out.push(' ');
            }
            ('/', Some('/')) => while letters.next_if(|letter| *letter != '\n').is_some() {},
            ('"' | '\'', _) => {
                close = Some(letter);
                out.push(letter);
            }
            ('<', _) if names_next(&out) => {
                close = Some('>');
                out.push(letter);
            }
            _ => out.push(letter),
        }
    }
    out
}

/// Whether `before` ends in `#define`, so the ask after it is a macro of that name and no call.
fn defines(before: &str) -> bool {
    let line = before.rsplit('\n').next().unwrap_or(before).trim();
    let word = line.strip_prefix('#').map(str::trim_start);
    word == Some("define")
}

/// Whether `before` ends where a header's name comes next: after an include directive, or
/// inside an ask.
fn names_next(before: &str) -> bool {
    let line = before.rsplit('\n').next().unwrap_or(before).trim_end();
    let asks = ASKS.iter().any(|ask| {
        let open = line.strip_suffix('(').map(str::trim_end);
        open.is_some_and(|open| open.ends_with(ask))
    });
    asks || directive(line).is_some_and(|rest| rest.trim().is_empty())
}

/// Adds the name at the start of `rest`, or marks a computed one: in an ask when `asked`.
fn add(found: &mut Includes, rest: &str, asked: bool) {
    let rest = rest.trim_start();
    let name = |open: char, close: char| {
        let inner = rest.strip_prefix(open)?;
        Some(inner[..inner.find(close)?].to_owned())
    };
    match (name('"', '"'), name('<', '>')) {
        (Some(quoted), _) => found.quoted.push(quoted),
        (None, Some(angled)) => found.angled.push(angled),
        (None, None) if asked => found.asked_computed = true,
        (None, None) => found.computed = true,
    }
}

#[cfg(test)]
mod tests;
