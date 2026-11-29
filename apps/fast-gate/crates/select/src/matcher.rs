//! Globs compiled once into sets, and the rule matcher every selection and tree check reads.
//!
//! A glob is relative to the project root and uses `/` as a literal separator: `*` and `?` stay in
//! one folder, `**` is a whole path component. One [`PatternSet`] answers "which of these globs
//! match", and the [`RuleMatcher`] answers "which rules match, in rule order".

use crate::model::{Pattern, Rule};
use fast_gate_diag::{Diagnostic, codes};
use globset::{Glob, GlobBuilder, GlobSet, GlobSetBuilder};

/// Compiles one glob, or explains why it cannot match a project path.
fn compile(pattern: &Pattern) -> Result<Glob, Box<Diagnostic>> {
    let bad = |why: String| {
        Box::new(Diagnostic::error(&codes::select::BAD_GLOB, why).at(pattern.source.clone()))
    };
    let glob = &pattern.glob;
    if glob.is_empty() {
        return Err(bad("the glob is empty".into()));
    }
    if glob.starts_with('/') {
        return Err(bad(format!(
            "`{glob}` starts with `/`; globs are relative to the project root"
        )));
    }
    if glob.split('/').any(|part| part == "." || part == "..") {
        return Err(bad(format!(
            "`{glob}` holds a `.` or `..` component, which no changed path has"
        )));
    }
    // globset reads a `**` inside a name as `*`, which stays in one folder; a port from a shell
    // `case` that wrote `foo**` meant to cross folders, so the glob is refused, not reinterpreted.
    if glob
        .split('/')
        .any(|part| part.contains("**") && part != "**")
    {
        return Err(bad(format!(
            "`{glob}` has `**` inside a name; `**` must be a whole path component, as in `a/**/b`"
        )));
    }
    GlobBuilder::new(glob)
        .literal_separator(true)
        .backslash_escape(true)
        .build()
        .map_err(|e| bad(format!("`{glob}` is not a valid glob: {}", e.kind())))
}

/// A list of globs compiled into one set. It keeps the patterns, so a match can name its glob.
#[derive(Debug, Clone)]
pub struct PatternSet {
    patterns: Vec<Pattern>,
    set: GlobSet,
}

impl PatternSet {
    /// Compiles every glob, pushing one diagnostic per bad glob. A set with a bad glob is `None`.
    pub fn new(patterns: &[Pattern], faults: &mut Vec<Diagnostic>) -> Option<Self> {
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
            Ok(set) => Some(Self {
                patterns: patterns.to_vec(),
                set,
            }),
            Err(e) => {
                let mut d = Diagnostic::error(
                    &codes::select::BAD_GLOB,
                    format!("these globs cannot be compiled together: {}", e.kind()),
                );
                if let Some(first) = patterns.first() {
                    d = d.at(first.source.clone());
                }
                faults.push(d);
                None
            }
        }
    }

    /// The first glob that matches the path, in written order.
    pub fn first_match(&self, path: &str) -> Option<&Pattern> {
        self.set
            .matches(path)
            .into_iter()
            .min()
            .map(|i| &self.patterns[i])
    }

    pub fn is_match(&self, path: &str) -> bool {
        self.set.is_match(path)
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
            for pattern in &rule.paths {
                match compile(pattern) {
                    Ok(glob) => {
                        builder.add(glob);
                        owners.push((index, pattern.clone()));
                    }
                    Err(d) => faults.push(*d),
                }
            }
            if let Some(set) = PatternSet::new(&rule.except, faults) {
                except.push(set);
            }
        }
        if faults.len() > before {
            return None;
        }
        let paths = match builder.build() {
            Ok(set) => set,
            Err(e) => {
                faults.push(Diagnostic::error(
                    &codes::select::BAD_GLOB,
                    format!("the rules' globs cannot be compiled together: {}", e.kind()),
                ));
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
    use fast_gate_diag::Location;

    fn pat(glob: &str) -> Pattern {
        Pattern {
            glob: glob.into(),
            source: Location::file("fast-gate.toml"),
        }
    }

    fn set(globs: &[&str]) -> PatternSet {
        let patterns: Vec<Pattern> = globs.iter().map(|g| pat(g)).collect();
        let mut faults = Vec::new();
        let set = PatternSet::new(&patterns, &mut faults).expect("valid globs");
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
    fn bad_globs_are_errors_that_point_at_their_source() {
        for bad in ["", "/abs", "./x", "a/../b", "a**b", "[z-a]"] {
            let mut faults = Vec::new();
            assert!(
                PatternSet::new(&[pat(bad)], &mut faults).is_none(),
                "{bad:?}"
            );
            assert_eq!(faults.len(), 1, "{bad:?}");
            assert_eq!(faults[0].code.id, "FG4001");
            assert!(faults[0].location.is_some());
        }
    }
}
