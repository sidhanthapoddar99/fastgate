//! Globs of files that a folder walk or a list of ignored entries meets.

use crate::Unkeyable;
use fastgate_workspace::select::{Pattern, braces::alternatives, matcher::PatternSet};
use std::path::{Path, PathBuf};

/// A matcher plus prefixes a directory walk has to reach to discover its matches.
#[derive(Clone)]
pub(crate) struct GlobScope {
    exact: PatternSet,
    prefixes: PatternSet,
    uncertain: Vec<PathBuf>,
}

impl GlobScope {
    pub(crate) fn new(patterns: &[Pattern]) -> Result<Self, Unkeyable> {
        let exact = compile(patterns)?;
        let mut prefixes = Vec::new();
        let mut uncertain = Vec::new();
        for pattern in patterns {
            if pattern.glob.rsplit('/').next() == Some("**") {
                prefixes.push(pattern.clone());
            }
            for (end, _) in pattern.glob.match_indices('/') {
                let prefix = Pattern {
                    glob: pattern.glob[..end].into(),
                    source: pattern.source.clone(),
                };
                if compile(std::slice::from_ref(&prefix)).is_err() {
                    // A slash may occur inside a brace alternative or an escaped component.
                    // Keep its literal starting directory when a prefix cannot stand alone.
                    uncertain.push(PathBuf::from(start(&pattern.glob)));
                    break;
                }
                prefixes.push(prefix);
            }
        }
        Ok(Self {
            exact,
            prefixes: compile(&prefixes)?,
            uncertain,
        })
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.exact.is_empty()
    }

    /// Whether a pattern names `path` or a folder above it.
    pub(crate) fn includes(&self, path: &Path) -> bool {
        path.ancestors().any(|ancestor| self.matches(ancestor))
    }

    pub(crate) fn matches(&self, path: &Path) -> bool {
        path.to_str().is_some_and(|text| self.exact.is_match(text))
    }

    pub(crate) fn can_contain(&self, directory: &Path) -> bool {
        directory
            .to_str()
            .is_some_and(|text| self.prefixes.is_match(text))
            || self
                .uncertain
                .iter()
                .any(|root| directory.starts_with(root) || root.starts_with(directory))
    }
}

/// The characters that make a name in a glob more than a name.
const WILD: [char; 5] = ['*', '?', '[', '{', '\\'];

/// The glob that names the file `path` and no other.
pub(crate) fn exact(path: &str) -> String {
    let one = |char: char| match WILD.contains(&char) {
        true => format!("[{char}]"),
        false => char.to_string(),
    };
    path.chars().map(one).collect()
}

/// The part of a glob that spells out a path: all of it when it holds no wildcard.
pub(crate) fn literal(glob: &str) -> &str {
    match pattern(glob) {
        true => start(glob),
        false => glob,
    }
}

pub(crate) fn pattern(glob: &str) -> bool {
    glob.contains(WILD)
}

pub(crate) fn start(glob: &str) -> &str {
    let end = glob.find(WILD).unwrap_or(glob.len());
    glob[..end]
        .rsplit_once('/')
        .map_or("", |(prefix, _)| prefix)
}

/// The beginnings of a glob that end in a name it spells out, such as `**/logs` and
/// `**/logs/a.json` for `**/logs/a.json`, and none for `**/*.json`. Each alternative in braces is a
/// glob of its own. Where a glob cannot be taken apart, every path counts as spelled out.
pub(crate) fn named(pattern: &Pattern) -> Vec<String> {
    let every = || vec!["**".to_owned()];
    let Some(globs) = alternatives(&pattern.glob) else {
        return every();
    };
    let mut names = Vec::new();
    for glob in &globs {
        let ends = glob.match_indices('/').map(|(end, _)| end);
        for end in ends.chain([glob.len()]) {
            let beginning = Pattern {
                glob: glob[..end].into(),
                source: pattern.source.clone(),
            };
            if compile(std::slice::from_ref(&beginning)).is_err() {
                return every();
            }
            let name = beginning.glob.rsplit('/').next().unwrap_or_default();
            if !name.is_empty() && !wild(name) {
                names.push(beginning.glob);
            }
        }
    }
    names.sort_unstable();
    names.dedup();
    names
}

/// Whether a part of a glob holds a wildcard, so it spells out no name.
fn wild(part: &str) -> bool {
    let mut chars = part.chars();
    while let Some(char) = chars.next() {
        match char {
            '\\' => _ = chars.next(),
            '*' | '?' | '[' => return true,
            _ => {}
        }
    }
    false
}

pub(crate) fn compile(patterns: &[Pattern]) -> Result<PatternSet, Unkeyable> {
    PatternSet::new(patterns, "ignored input", &mut Vec::new())
        .ok_or_else(|| Unkeyable::new("an ignored input glob could not be compiled".into()))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn a_glob_spells_out_the_names_that_hold_no_wildcard() {
        for (glob, names) in [
            ("**", &[][..]),
            ("**/*.{json,md}", &[]),
            ("logs/**", &["logs"]),
            ("logs/a.txt", &["logs", "logs/a.txt"]),
            ("**/logs/*.txt", &["**/logs"]),
            ("a/log?/b", &["a", "a/log?/b"]),
            ("{logs,tmp*}/*", &["logs"]),
            ("**/{*.json,*.md}", &[]),
            (r"app/\[id\]/*", &["app", r"app/\[id\]"]),
            ("{logs/a,b}/x", &["b", "b/x", "logs", "logs/a", "logs/a/x"]),
        ] {
            assert_eq!(named(&globs(&[glob])[0]), names, "{glob}");
        }
    }

    /// Globs as a config names them.
    pub(crate) fn globs(globs: &[&str]) -> Vec<Pattern> {
        globs
            .iter()
            .map(|glob| Pattern::in_file((*glob).to_owned(), std::path::Path::new("fastgate.toml")))
            .collect()
    }
}
