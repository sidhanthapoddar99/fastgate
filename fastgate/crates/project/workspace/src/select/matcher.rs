//! Globs compiled once into sets, and the rule matcher every selection and tree check reads.
//!
//! A glob is relative to the project root and uses `/` as a literal separator: `*` and `?` stay in
//! one folder, `**` is a whole path component. One [`PatternSet`] answers "which of these globs
//! match", and the [`RuleMatcher`] answers "which rules match, in rule order".

use crate::select::model::{Pattern, Rule};
use fastgate_diag::{Diagnostic, codes};
use globset::{Glob, GlobSet, GlobSetBuilder};
use std::collections::HashMap;
use std::sync::Arc;

/// Compiles one glob, or explains why it cannot match a project path.
fn compile(pattern: &Pattern) -> fastgate_diag::Result<Glob> {
    let bad = |why: String| {
        Diagnostic::error(&codes::select::BAD_GLOB, why)
            .at(pattern.source.clone())
            .boxed()
    };
    project_glob(&pattern.glob).map_err(bad)
}

/// Compile a repository-relative path pattern with the same rules as selection.
pub fn project_glob(glob: &str) -> Result<Glob, String> {
    if glob.is_empty() {
        return Err("the glob is empty".into());
    }
    if glob.starts_with('~') || glob.contains('$') {
        return Err("selection globs use literal paths in the repository".into());
    }
    if glob.starts_with('/') {
        return Err(format!(
            "`{glob}` starts with `/`; globs are relative to the project root"
        ));
    }
    if glob.split('/').any(|part| part == "." || part == "..") {
        return Err(format!(
            "`{glob}` holds a `.` or `..` component, which no changed path has"
        ));
    }
    // globset reads a ** inside a name as *, which stays in one folder.
    if glob
        .split('/')
        .any(|part| part.contains("**") && part != "**")
    {
        return Err(format!(
            "`{glob}` has `**` inside a name; `**` must be a whole path component, as in `a/**/b`"
        ));
    }
    fastgate_base::glob::path(glob)
        .map_err(|e| format!("`{glob}` is not a valid glob: {}", e.kind()))
}

/// A set whose globs compiled one by one but not together, which happens only past a size limit.
/// It names the set and points at its longest glob, the likeliest cause.
fn too_large<'a>(
    what: &str,
    patterns: impl Iterator<Item = &'a Pattern>,
    e: &globset::Error,
) -> Diagnostic {
    let mut d = Diagnostic::error(
        &codes::select::BAD_GLOB,
        format!("{what} cannot be compiled together: {}", e.kind()),
    );
    if let Some(longest) = patterns.max_by_key(|p| p.glob.len()) {
        d = d.at(longest.source.clone()).note(format!(
            "the longest glob in it has {} characters",
            longest.glob.len()
        ));
    }
    d
}

/// The entry of a list as its author wrote it. A folder's name in `paths` stands beside what lies
/// below it, `web` beside `web/**`, and a person wrote only the name.
pub(super) fn written(list: &[Pattern], at: usize) -> &Pattern {
    let own = &list[at];
    let name = own.glob.strip_suffix("/**");
    let beside = [at.wrapping_sub(1), at + 1].into_iter();
    let mut beside = beside.filter_map(|at| list.get(at));
    let named = beside.find(|other| Some(&*other.glob) == name && other.source == own.source);
    named.unwrap_or(own)
}

/// A list of globs compiled into one set. It keeps the patterns, so a match can name its glob.
#[derive(Debug, Clone)]
pub struct PatternSet {
    patterns: Vec<Pattern>,
    set: Option<Arc<GlobSet>>,
}

impl PatternSet {
    /// Compiles every glob, pushing one diagnostic per bad glob. A set with a bad glob is `None`.
    /// `what` names the set in a diagnostic, such as "the `reads` of target `api`".
    pub fn new(patterns: &[Pattern], what: &str, faults: &mut Vec<Diagnostic>) -> Option<Self> {
        Self::new_cached(patterns, what, faults, &mut HashMap::new())
    }

    /// As [`Self::new`], reusing compiled [`GlobSet`] instances across identical glob lists.
    pub(crate) fn new_cached(
        patterns: &[Pattern],
        what: &str,
        faults: &mut Vec<Diagnostic>,
        cache: &mut HashMap<Vec<String>, Arc<GlobSet>>,
    ) -> Option<Self> {
        if patterns.is_empty() {
            return Some(Self {
                patterns: Vec::new(),
                set: None,
            });
        }
        let key: Vec<String> = patterns.iter().map(|p| p.glob.clone()).collect();
        if let Some(set) = cache.get(&key) {
            return Some(Self {
                patterns: patterns.to_vec(),
                set: Some(Arc::clone(set)),
            });
        }
        let mut builder = GlobSetBuilder::new();
        let mut ok = true;
        for pattern in patterns {
            match compile(pattern) {
                Ok(glob) => {
                    builder.add(glob);
                }
                Err(d) => {
                    faults.push(*d);
                    ok = false;
                }
            }
        }
        if !ok {
            return None;
        }
        // Every glob compiled on its own above, so building the set only fails on limits such as
        // regex size; that is a fault of this config too.
        match builder.build() {
            Ok(set) => {
                let set = Arc::new(set);
                cache.insert(key, Arc::clone(&set));
                Some(Self {
                    patterns: patterns.to_vec(),
                    set: Some(set),
                })
            }
            Err(e) => {
                faults.push(too_large(what, patterns.iter(), &e));
                None
            }
        }
    }

    /// The first glob that matches the path, in written order.
    pub fn first_match(&self, path: &str) -> Option<&Pattern> {
        self.set
            .as_ref()?
            .matches(path)
            .into_iter()
            .min()
            .map(|i| written(&self.patterns, i))
    }

    /// The first glob, in written order, that matches the path or a folder above it, as a
    /// target's key counts every file below a folder its `reads` match. A deleted path counts the
    /// same way.
    pub fn first_covering(&self, path: &str) -> Option<&Pattern> {
        let set = self.set.as_ref()?;
        let ancestors = path.match_indices('/').map(|(at, _)| &path[..at]);
        let paths = std::iter::once(path).chain(ancestors.filter(|folder| !folder.is_empty()));
        let first = paths
            .filter_map(|at| set.matches(at).into_iter().min())
            .min()?;
        Some(&self.patterns[first])
    }

    /// The index of every glob that matches the path, in written order.
    pub fn matching(&self, path: &str) -> Vec<usize> {
        let Some(set) = self.set.as_ref() else {
            return Vec::new();
        };
        let mut found = set.matches(path);
        found.sort_unstable();
        found
    }

    /// The globs, in written order.
    pub fn patterns(&self) -> &[Pattern] {
        &self.patterns
    }

    pub fn is_match(&self, path: &str) -> bool {
        self.set.as_ref().is_some_and(|set| set.is_match(path))
    }

    pub fn is_empty(&self) -> bool {
        self.patterns.is_empty()
    }
}

/// One rule that matches a path: its index in the model's rule list and the glob that matched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RuleHit<'a> {
    pub rule: usize,
    pub pattern: &'a Pattern,
}

/// Every rule's `paths` in one glob set, and each rule's `except` in its own.
#[derive(Debug, Clone)]
pub struct RuleMatcher {
    /// All `paths` globs of every rule, in rule order then written order.
    paths: GlobSet,
    /// For each glob in `paths`: the rule it belongs to and the pattern.
    owners: Vec<(usize, Pattern)>,
    /// Each rule's `except` set, by rule index.
    except: Vec<PatternSet>,
}

impl RuleMatcher {
    /// Compiles every rule's globs. Any bad glob makes the matcher `None`, with one diagnostic each.
    pub fn new(rules: &[Rule], faults: &mut Vec<Diagnostic>) -> Option<Self> {
        let before = faults.len();
        let mut builder = GlobSetBuilder::new();
        let mut owners = Vec::new();
        let mut except = Vec::new();
        for (index, rule) in rules.iter().enumerate() {
            for (at, pattern) in rule.paths.iter().enumerate() {
                match compile(pattern) {
                    Ok(glob) => {
                        builder.add(glob);
                        owners.push((index, written(&rule.paths, at).clone()));
                    }
                    Err(d) => faults.push(*d),
                }
            }
            let what = format!("the `except` of rule {index}");
            if let Some(set) = PatternSet::new(&rule.except, &what, faults) {
                except.push(set);
            }
        }
        if faults.len() > before {
            return None;
        }
        let paths = match builder.build() {
            Ok(set) => set,
            Err(e) => {
                let patterns = owners.iter().map(|(_, p)| p);
                faults.push(too_large("the `paths` of every rule", patterns, &e));
                return None;
            }
        };
        Some(Self {
            paths,
            owners,
            except,
        })
    }

    /// Every rule that matches the path, in rule order, each with the first of its globs that
    /// matched. A rule matches when one of its `paths` does and none of its `except` does.
    pub fn hits(&self, path: &str) -> Vec<RuleHit<'_>> {
        let mut glob_hits = self.paths.matches(path);
        glob_hits.sort_unstable();
        let mut hits: Vec<RuleHit<'_>> = Vec::new();
        for i in glob_hits {
            let (rule, pattern) = &self.owners[i];
            if hits.last().is_some_and(|h| h.rule == *rule) {
                continue;
            }
            if self.except[*rule].is_match(path) {
                continue;
            }
            hits.push(RuleHit {
                rule: *rule,
                pattern,
            });
        }
        hits
    }

    /// The rule that takes the path: the first that matches it.
    pub fn first(&self, path: &str) -> Option<RuleHit<'_>> {
        self.hits(path).into_iter().next()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_diag::Location;

    fn pat(glob: &str) -> Pattern {
        Pattern {
            glob: glob.into(),
            source: Location::file("fastgate.toml"),
        }
    }

    fn set(globs: &[&str]) -> PatternSet {
        let patterns: Vec<Pattern> = globs.iter().map(|g| pat(g)).collect();
        let mut faults = Vec::new();
        let set = PatternSet::new(&patterns, "test", &mut faults).expect("valid globs");
        assert!(faults.is_empty());
        set
    }

    #[test]
    fn a_star_stays_inside_one_folder() {
        let s = set(&["apps/*"]);
        assert!(s.is_match("apps/x"));
        assert!(!s.is_match("apps/x/y"));
    }

    #[test]
    fn a_double_star_crosses_folders_and_matches_none() {
        let s = set(&["apps/**", "**/README.md"]);
        assert!(s.is_match("apps/x/y/z.rs"));
        assert!(s.is_match("README.md"));
        assert!(s.is_match("a/b/README.md"));
        assert!(!s.is_match("docs/x.md"));
    }

    #[test]
    fn the_first_written_glob_is_named() {
        let s = set(&["**/*.rs", "src/**"]);
        assert_eq!(
            s.first_match("src/a.rs").map(|p| p.glob.as_str()),
            Some("**/*.rs")
        );
        assert_eq!(
            s.first_match("src/a.md").map(|p| p.glob.as_str()),
            Some("src/**")
        );
    }

    #[test]
    fn a_folder_is_named_as_it_was_written() {
        let at = |line, glob: &str| Pattern {
            source: Location {
                line: Some(line),
                ..pat(glob).source
            },
            glob: glob.into(),
        };
        let list = [
            at(1, "a/**"),
            at(1, "a"),
            at(2, "b/**"),
            at(3, "b"),
            at(4, "c/**"),
        ];
        let shown: Vec<_> = (0..list.len()).map(|i| &*written(&list, i).glob).collect();
        assert_eq!(shown, ["a", "a", "b/**", "b", "c/**"]);
    }

    #[cfg(not(windows))]
    #[test]
    fn a_backslash_escapes_a_wildcard_outside_windows() {
        let s = set(&[r"docs/\*.md"]);
        assert!(s.is_match("docs/*.md"));
        assert!(!s.is_match("docs/a.md"));
    }

    #[cfg(windows)]
    #[test]
    fn a_backslash_separates_folders_on_windows() {
        let s = set(&[r"docs\*.md"]);
        assert!(s.is_match("docs/a.md"));
        assert!(!s.is_match("docs/a/b.md"));
    }

    #[test]
    fn bad_globs_are_errors_that_point_at_their_source() {
        for bad in ["", "/abs", "./x", "a/../b", "a**b", "[z-a]"] {
            let mut faults = Vec::new();
            assert!(
                PatternSet::new(&[pat(bad)], "test", &mut faults).is_none(),
                "{bad:?}"
            );
            assert_eq!(faults.len(), 1, "{bad:?}");
            assert_eq!(faults[0].code.id, "FG4001");
            assert!(faults[0].location.is_some());
        }
    }
}
