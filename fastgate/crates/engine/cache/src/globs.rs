//! Globs of files that a folder walk or a list of ignored entries meets.

use crate::Unkeyable;
use fastgate_workspace::select::{Pattern, matcher::PatternSet};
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

/// The part of a glob that spells out a path: all of it when it holds no wildcard.
pub(crate) fn literal(glob: &str) -> &str {
    match glob.contains(WILD) {
        true => start(glob),
        false => glob,
    }
}

pub(crate) fn start(glob: &str) -> &str {
    let end = glob.find(WILD).unwrap_or(glob.len());
    glob[..end]
        .rsplit_once('/')
        .map_or("", |(prefix, _)| prefix)
}

pub(crate) fn compile(patterns: &[Pattern]) -> Result<PatternSet, Unkeyable> {
    PatternSet::new(patterns, "ignored input", &mut Vec::new())
        .ok_or_else(|| Unkeyable("an ignored input glob could not be compiled".into()))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Globs as a config names them.
    pub(crate) fn globs(globs: &[&str]) -> Vec<Pattern> {
        use fastgate_workspace::config::{Find, LoadOptions, load};
        let dir = tempfile::tempdir().expect("a folder");
        std::fs::create_dir(dir.path().join(".git")).expect("a checkout");
        let text =
            format!("[boundary.suite]\npaths=['**']\n[cache]\ninclude-ignored = {globs:?}\n");
        fastgate_workspace::config::migrate::write_test_project(
            dir.path().join("fastgate.toml"),
            text,
        )
        .expect("written");
        let options = LoadOptions::files_only(Find::Upward(dir.path().into()));
        let loaded = load(&options).expect("a config");
        let named = loaded.project.cache.include_ignored.iter();
        let pattern = named.map(|glob| Pattern {
            glob: glob.value.clone(),
            source: glob.source.location("").expect("a place"),
        });
        pattern.collect()
    }
}
