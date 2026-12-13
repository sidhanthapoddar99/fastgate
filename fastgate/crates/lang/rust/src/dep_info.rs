//! Reads the `.d` files in which rustc names what it read.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// The input paths of a rustc `.d` file, with relative ones resolved against `base`, or `None` when
/// it lists none. Cargo reads the file the same way.
pub(crate) fn parse(text: &str, base: &Path) -> Option<BTreeSet<PathBuf>> {
    let rules = text.lines().filter(|line| !line.starts_with('#'));
    let found: BTreeSet<PathBuf> = rules
        .filter_map(|line| line.split_once(": "))
        .flat_map(|(_, inputs)| words(inputs))
        .map(|word| base.join(word))
        .collect();
    (!found.is_empty()).then_some(found)
}

/// The names of the environment variables that the crate read while it compiled, as `env!` does.
pub(crate) fn env_names(text: &str) -> BTreeSet<String> {
    text.lines()
        .filter_map(|line| line.trim().strip_prefix("# env-dep:"))
        .map(|entry| entry.split_once('=').map_or(entry, |(name, _)| name))
        .map(str::to_owned)
        .collect()
}

/// Splits a list of paths. rustc puts a backslash before a space in a path and escapes nothing else,
/// so `$` and every other backslash stand for themselves.
fn words(inputs: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    for c in inputs.chars() {
        if c != ' ' {
            word.push(c);
        } else if word.ends_with('\\') {
            word.pop();
            word.push(' ');
        } else {
            words.push(std::mem::take(&mut word));
        }
    }
    words.push(word);
    words.retain(|word| !word.is_empty());
    words
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cargo_sources_keep_escaped_paths_apart_from_environment_names() {
        let root = Path::new("workspace");
        let text = "checker: src/a.rs two\\ words.rs\n\nsrc/a.rs:\n\
                    # env-dep:PRIVATE_NAME=private value\n# env-dep:UNSET\n";
        let sources = parse(text, root).unwrap();
        assert_eq!(
            env_names(text),
            BTreeSet::from(["PRIVATE_NAME".to_owned(), "UNSET".to_owned()])
        );
        assert_eq!(
            sources,
            BTreeSet::from([root.join("src/a.rs"), root.join("two words.rs")])
        );
    }

    #[test]
    fn only_a_space_is_escaped() {
        let text = "out/lib.d: lib.rs $id.in a$$b.in a\\\\ b.in a\\b.in c:\\ d.in h#x.in\n\nlib.rs:\n$id.in:\n";
        let names = [
            "lib.rs", "$id.in", "a$$b.in", "a\\ b.in", "a\\b.in", "c: d.in", "h#x.in",
        ];
        assert_eq!(
            parse(text, Path::new("")).unwrap(),
            names.map(PathBuf::from).into()
        );
        assert_eq!(parse("out/lib.d:\n", Path::new("")), None);
    }

    #[test]
    fn windows_drive_colons_do_not_split_the_target() {
        let root = Path::new("workspace");
        let sources = parse(
            "C:\\work\\out\\lib.rlib: C:\\work\\src\\lib.rs\r\nC:\\work\\src\\lib.rs:\r\n",
            root,
        )
        .unwrap();
        assert_eq!(
            sources,
            BTreeSet::from([root.join("C:\\work\\src\\lib.rs")])
        );
    }
}
