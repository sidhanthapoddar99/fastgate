//! What the text of a Python file says about its imports.

use crate::imports::{calls, starts_word};

const WALKS: [&str; 8] = [
    "glob",
    "rglob",
    "iterdir",
    "walk",
    "listdir",
    "scandir",
    "iter_modules",
    "walk_packages",
];
const COMPUTED: [&str; 6] = [
    "import_module",
    "importorskip",
    "__import__",
    "import_string",
    "run_module",
    "run_path",
];

/// `a`, `a.b` or `a.b:c`.
pub(super) fn is_dotted(text: &str) -> bool {
    let word = |part: &str| {
        !part.is_empty()
            && !part.starts_with(|c: char| c.is_ascii_digit())
            && part.chars().all(|c| c.is_alphanumeric() || c == '_')
    };
    text.split(['.', ':']).all(word)
}

/// Whether an importing function at `at` is called with one plain text, or only imported itself.
/// Under another name, or handed to other code, it can import anything.
fn plain(line: &str, at: usize, name: &str) -> bool {
    let after = line[at + name.len()..].trim_start();
    let Some(first) = after.strip_prefix('(') else {
        let statement = ["from ", "import "]
            .iter()
            .any(|word| line.trim_start().starts_with(word));
        let listed = line.trim().trim_end_matches([',', ')']).trim_end() == name;
        return (statement || listed) && !after.starts_with("as ");
    };
    let first = first.trim_start().trim_start_matches(['r', 'b', 'u']);
    ['"', '\''].iter().any(|quote| {
        let text = first
            .strip_prefix(*quote)
            .and_then(|text| text.split_once(*quote));
        text.is_some_and(|(_, rest)| rest.trim_start().starts_with([',', ')']))
    })
}

/// Whether the line imports a name that no text of it says.
pub(super) fn computed(line: &str) -> bool {
    COMPUTED.iter().any(|name| {
        line.match_indices(name)
            .any(|(at, _)| starts_word(line, at) && !plain(line, at, name))
    })
}

/// What a line of test code does that names no file.
pub(super) fn wide(line: &str) -> Option<&'static str> {
    if computed(line) {
        return Some("it imports a name that is computed");
    }
    // `ast.walk` walks no folder.
    calls(&line.replace("ast.walk(", ""), &WALKS).then_some("it walks through folders")
}

/// The names after `import`: up to the end of the line, or of the brackets.
pub(super) fn names_of(after: &str) -> Vec<String> {
    let after = after.trim_start_matches([' ', '\t', '\\', '\r', '\n']);
    let body: Vec<&str> = match after.strip_prefix('(') {
        Some(inside) => inside
            .split(')')
            .next()
            .unwrap_or_default()
            .lines()
            .collect(),
        None => {
            let mut more = true;
            after
                .lines()
                .take_while(|line| std::mem::replace(&mut more, line.ends_with('\\')))
                .collect()
        }
    };
    let body: Vec<&str> = body
        .iter()
        .filter_map(|line| line.split(['#', ';', '\\']).next())
        .collect();
    let first = |part: &str| {
        Some(
            part.split_whitespace()
                .next()?
                .trim_matches(['"', '\'', '`'])
                .to_owned(),
        )
    };
    body.join(" ")
        .split(',')
        .filter_map(first)
        .filter(|name| is_dotted(name))
        .collect()
}
