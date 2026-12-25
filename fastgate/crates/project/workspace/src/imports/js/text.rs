//! What the text of a JavaScript file says about its imports.

use crate::imports::starts_word;
use aho_corasick::AhoCorasick;
use std::borrow::Cow;
use std::sync::OnceLock;

/// The words in front of a text that make it an import.
const IMPORTS: [&str; 12] = [
    "import",
    "from",
    "require",
    "require.resolve",
    "requireActual",
    "requireMock",
    "importActual",
    "importMock",
    "mock",
    "doMock",
    "unstable_mockModule",
    "import.meta.resolve",
];

/// Whether the code before a text makes it the name of an import.
pub(super) fn imports(head: &str) -> bool {
    let head = head.trim_end();
    let word = head.trim_end_matches(['(', ' ']);
    IMPORTS.iter().any(|name| {
        let Some(before) = word.strip_suffix(name) else {
            return false;
        };
        // `from` is a plain word too. A statement with it starts its line with one of these.
        let statement = ["import", "export", "}", "*", "from"]
            .iter()
            .any(|start| head.trim_start().starts_with(start));
        let call = head.ends_with('(');
        starts_word(head, before.len())
            && if *name == "from" {
                statement && !call
            } else {
                call || *name == "import"
            }
    })
}

/// Keywords that can make a line compute an import name, matched in one pass before deeper checks.
const COMPUTED_HINTS: [&str; 13] = [
    "createRequire(",
    "import.meta.glob",
    "require.context",
    "import",
    "require",
    "require.resolve",
    "requireActual",
    "requireMock",
    "importActual",
    "importMock",
    "doMock",
    "unstable_mockModule",
    "import.meta.resolve",
];

fn computed_matcher() -> &'static AhoCorasick {
    static MATCHER: OnceLock<AhoCorasick> = OnceLock::new();
    MATCHER.get_or_init(|| {
        AhoCorasick::new(COMPUTED_HINTS).expect("static computed import hints compile")
    })
}

/// Whether an import on this line takes something other than one plain text.
pub(super) fn computed(line: &str, rest: &str) -> bool {
    if !computed_matcher().is_match(line) {
        return false;
    }
    // A `require` that gets another name is not seen when it is called.
    let renamed = line.contains("createRequire(") && !line.contains("require =");
    if renamed || line.contains("import.meta.glob") || line.contains("require.context") {
        return true;
    }
    IMPORTS
        .iter()
        .filter(|name| !["from", "mock"].contains(name))
        .any(|name| {
            line.match_indices(name)
                .filter(|(at, _)| starts_word(line, *at) && !method(&line[..*at], name))
                .any(|(at, _)| {
                    let Some(mut first) = rest[at + name.len()..].trim_start().strip_prefix('(')
                    else {
                        return false;
                    };
                    first = first.trim_start();
                    while let Some((_, after)) = first
                        .strip_prefix("/*")
                        .and_then(|inside| inside.split_once("*/"))
                    {
                        first = after.trim_start();
                    }
                    let Some(quote) = first.chars().next().filter(|c| "'\"`".contains(*c)) else {
                        return !first.starts_with(')');
                    };
                    let Some((text, after)) = first[1..].split_once(quote) else {
                        return true;
                    };
                    text.contains("${") || !after.trim_start().starts_with([')', ','])
                })
        })
}

/// Whether the name is a method of something else, as in `System.import(`.
fn method(before: &str, name: &str) -> bool {
    let own = ["import", "require"].contains(&name);
    own && before.ends_with('.') && !before.ends_with("module.")
}

/// The text with every `import type ... from "..."` blanked, because no code is left of it.
pub(super) fn without_types(text: &str) -> Cow<'_, str> {
    if !text.contains("type") {
        return Cow::Borrowed(text);
    }
    let mut out: Option<String> = None;
    for word in ["import", "export"] {
        for (at, _) in text
            .match_indices(word)
            .filter(|(at, _)| starts_word(text, *at))
        {
            let Some(end) = types_end(&text[at + word.len()..]) else {
                continue;
            };
            let range = at..at + word.len() + end;
            let blank: String = text[range.clone()]
                .chars()
                .map(|c| if c == '\n' { c } else { ' ' })
                .collect();
            if blank.len() == range.len() {
                out.get_or_insert_with(|| text.to_owned())
                    .replace_range(range, &blank);
            }
        }
    }
    out.map_or(Cow::Borrowed(text), Cow::Owned)
}

/// Where ` type { a, b as c } from "x"` ends, when the text starts with exactly that.
fn types_end(text: &str) -> Option<usize> {
    let space = |text: &str| text.len() - text.trim_start().len();
    let mut at = space(text);
    at += text[at..]
        .strip_prefix("type")
        .filter(|rest| rest.starts_with([' ', '\n', '{', '*']))
        .map(|_| 4)?;
    at += space(&text[at..]);
    let names = match text[at..].starts_with('{') {
        true => text[at..].find('}')? + 1,
        false => text[at..].find(|c: char| !(c.is_alphanumeric() || "_$* \n".contains(c)))?,
    };
    // Without brackets the names and `from` are one run of words.
    let words = &text[at..at + names];
    let after = match words.starts_with('{') {
        true => {
            at + names
                + space(&text[at + names..])
                + text[at + names..]
                    .trim_start()
                    .strip_prefix("from")
                    .map(|_| 4)?
        }
        false => {
            at + words
                .trim_end()
                .strip_suffix("from")
                .filter(|names| !names.trim().is_empty())?
                .len()
                + 4
        }
    };
    let quote = after + space(&text[after..]);
    let mark = text[quote..]
        .chars()
        .next()
        .filter(|c| "'\"".contains(*c))?;
    Some(quote + 1 + text[quote + 1..].find([mark, '\n'])? + 1)
}
