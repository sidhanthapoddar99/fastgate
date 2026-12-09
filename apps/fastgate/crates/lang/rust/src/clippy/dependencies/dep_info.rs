//! Read Makefile dependency paths that prove which Rust modules Clippy checked.

use fastgate_lint::inputs::verified;
use std::{
    collections::BTreeSet,
    io::{self, Read},
    path::{Path, PathBuf},
};

const LIMIT: u64 = 8 * 1024 * 1024;

pub(super) fn paths(file: &Path, workspace: &Path) -> io::Result<BTreeSet<PathBuf>> {
    let mut text = String::new();
    verified::open(file)?
        .take(LIMIT + 1)
        .read_to_string(&mut text)?;
    if text.len() as u64 > LIMIT {
        return Err(invalid());
    }
    parse(&text, workspace).ok_or_else(invalid)
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid rustc dependency file")
}

fn parse(text: &str, base: &Path) -> Option<BTreeSet<PathBuf>> {
    let mut found = BTreeSet::new();
    let text = text.replace("\\\n", " ");
    for line in text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
    {
        let (_, inputs) = line.split_once(':')?;
        found.extend(words(inputs)?.into_iter().map(|word| base.join(word)));
    }
    (!found.is_empty()).then_some(found)
}

fn words(text: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut characters = text.chars();
    while let Some(c) = characters.next() {
        match c {
            '\\' => word.push(characters.next()?),
            '$' if characters.next()? == '$' => word.push('$'),
            '$' => return None,
            c if c.is_whitespace() => {
                if !word.is_empty() {
                    words.push(std::mem::take(&mut word));
                }
            }
            _ => word.push(c),
        }
    }
    if !word.is_empty() {
        words.push(word);
    }
    Some(words)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cargo_sources_keep_escaped_paths_and_omit_environment_entries() {
        let root = Path::new("workspace");
        let sources = parse(
            "checker: src/a.rs two\\ words.rs\n\nsrc/a.rs:\n# env-dep:PRIVATE_NAME=private value\n",
            root,
        )
        .unwrap();
        assert_eq!(
            sources,
            BTreeSet::from([root.join("src/a.rs"), root.join("two words.rs")])
        );
    }
}
