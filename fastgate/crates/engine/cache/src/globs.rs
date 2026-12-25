//! Globs of files that a folder walk or a list of ignored entries meets.

use crate::Unkeyable;
use fastgate_base::path::slashes;
use fastgate_workspace::select::chosen::{Chosen, WILD, start};
use fastgate_workspace::select::{Pattern, braces::alternatives, matcher::project_glob};
use std::path::Path;

/// A list of globs that is asked with paths of the file system. A path that is no text lies in it
/// only by a folder above it.
#[derive(Clone)]
pub(crate) struct GlobScope(Chosen);

impl GlobScope {
    pub(crate) fn new(patterns: &[Pattern]) -> Result<Self, Unkeyable> {
        Chosen::new(patterns, "ignored input", &mut Vec::new())
            .map(Self)
            .ok_or_else(|| Unkeyable::new("an ignored input glob could not be compiled".into()))
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Whether a pattern names `path` or a folder above it.
    pub(crate) fn includes(&self, path: &Path) -> bool {
        let text = || path.ancestors().find_map(slashes);
        !self.is_empty() && text().is_some_and(|text| self.0.holds(&text))
    }

    pub(crate) fn matches(&self, path: &Path) -> bool {
        slashes(path).is_some_and(|text| self.0.names(&text))
    }

    /// Whether a pattern can name something below `directory`.
    pub(crate) fn can_contain(&self, directory: &Path) -> bool {
        slashes(directory).is_some_and(|text| self.0.can_hold_below(&text))
    }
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
            let beginning = &glob[..end];
            if project_glob(beginning).is_err() {
                return every();
            }
            let name = beginning.rsplit('/').next().unwrap_or_default();
            if !name.is_empty() && !wild(name) {
                names.push(beginning.to_owned());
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
            .map(|glob| Pattern::in_file((*glob).to_owned(), std::path::Path::new("api.yaml")))
            .collect()
    }
}
