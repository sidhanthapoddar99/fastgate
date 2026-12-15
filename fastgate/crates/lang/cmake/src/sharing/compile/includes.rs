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
    /// A name that a macro gives, which cannot be read here.
    pub computed: bool,
    /// `__DATE__` or `__TIME__`, which `SOURCE_DATE_EPOCH` fixes.
    pub date: bool,
    /// `__TIMESTAMP__`, the source's own time.
    pub timestamp: bool,
}

const DIRECTIVES: [&str; 4] = ["include_next", "include", "import", "embed"];
const ASKS: [&str; 3] = ["__has_include_next", "__has_include", "__has_embed"];

/// The names in `text`.
pub(crate) fn scan(text: &[u8]) -> Includes {
    let text = String::from_utf8_lossy(text);
    let mut found = Includes {
        date: text.contains("__DATE__") || text.contains("__TIME__"),
        timestamp: text.contains("__TIMESTAMP__"),
        ..Includes::default()
    };
    for line in text.lines() {
        if let Some(rest) = directive(line) {
            add(&mut found, rest);
        }
        let mut rest = line;
        let first = |rest: &str| {
            let found = ASKS
                .iter()
                .filter_map(|ask| Some((rest.find(ask)?, ask.len())));
            // At one place the longest name is the one written.
            found.min_by_key(|&(at, len)| (at, std::cmp::Reverse(len)))
        };
        while let Some(at) = first(rest) {
            let after = rest[at.0 + at.1..].trim_start();
            // Only a call counts: in prose, and in `#ifdef __has_include`, no `(` follows.
            if let Some(inside) = after.strip_prefix('(') {
                add(&mut found, inside);
            }
            rest = &rest[at.0 + at.1..];
        }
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

/// Adds the name at the start of `rest`, or marks a computed one.
fn add(found: &mut Includes, rest: &str) {
    let rest = rest.trim_start();
    let name = |open: char, close: char| {
        let inner = rest.strip_prefix(open)?;
        Some(inner[..inner.find(close)?].to_owned())
    };
    match (name('"', '"'), name('<', '>')) {
        (Some(quoted), _) => found.quoted.push(quoted),
        (None, Some(angled)) => found.angled.push(angled),
        (None, None) => found.computed = true,
    }
}

#[cfg(test)]
mod tests;
