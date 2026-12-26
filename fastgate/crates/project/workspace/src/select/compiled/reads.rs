//! One combined matcher over every target's `reads` and `rewrites` globs.
//!
//! Matching one combined [`GlobSet`] instead of one set per target avoids repeating glob scans
//! across every target during tree checks and import routing. If the combined set exceeds globset's
//! size limit, lookups fall back to each target's own [`PatternSet`].

use crate::select::matcher::{PatternSet, project_glob};
use crate::select::model::{Model, Pattern};
use fastgate_diag::{Diagnostic, codes};
use globset::{Glob, GlobSet, GlobSetBuilder};
use std::collections::HashMap;

/// Every target's `reads` and `rewrites`, indexed for fast per-path queries.
#[derive(Debug)]
pub(super) struct ReadsIndex {
    /// Targets with non-empty inputs, in sorted target-name order.
    targets: Vec<(String, Vec<Pattern>)>,
    /// Combined glob set over all unique globs across `targets`.
    combined: Option<CombinedReads>,
    /// Per-target sets, populated only when `combined` exceeded globset's size limit.
    fallback: Vec<PatternSet>,
}

#[derive(Debug)]
struct CombinedReads {
    set: GlobSet,
    /// For each glob index in `set`, every `(target_idx, pattern_idx)` that uses it,
    /// in `(target_idx, pattern_idx)` order.
    owners: Vec<Vec<(usize, usize)>>,
}

impl ReadsIndex {
    /// Validates every target's `reads` and builds the combined index.
    pub(super) fn new(model: &Model, faults: &mut Vec<Diagnostic>) -> Self {
        let targets = collect_targets(model);
        let before = faults.len();
        let (builder, owners) = compile_unique(&targets, faults);
        if faults.len() > before {
            return Self::empty();
        }
        if let Ok(set) = builder.build() {
            return Self {
                targets,
                combined: Some(CombinedReads { set, owners }),
                fallback: Vec::new(),
            };
        }
        let fallback = build_fallback(&targets, faults);
        Self {
            targets,
            combined: None,
            fallback,
        }
    }

    fn empty() -> Self {
        Self {
            targets: Vec::new(),
            combined: None,
            fallback: Vec::new(),
        }
    }

    /// Targets whose `reads` cover `path` or an ancestor folder, with each target's first matching
    /// pattern, in sorted target-name order.
    pub(super) fn readers(&self, path: &str) -> Vec<(&str, &Pattern)> {
        let Some(combined) = &self.combined else {
            return self
                .targets
                .iter()
                .zip(&self.fallback)
                .filter_map(|((name, _), set)| set.first_covering(path).map(|p| (name.as_str(), p)))
                .collect();
        };
        let mut best: Vec<(usize, usize)> = Vec::new();
        let mut hits = Vec::new();
        let ancestors = path
            .match_indices('/')
            .map(|(at, _)| &path[..at])
            .filter(|folder| !folder.is_empty());
        for at in std::iter::once(path).chain(ancestors) {
            combined.set.matches_into(at, &mut hits);
            for &glob_idx in &hits {
                best.extend_from_slice(&combined.owners[glob_idx]);
            }
        }
        best.sort_unstable();
        best.dedup_by_key(|(target_idx, _)| *target_idx);
        best.into_iter()
            .map(|(target_idx, pat_idx)| {
                let (name, patterns) = &self.targets[target_idx];
                (name.as_str(), &patterns[pat_idx])
            })
            .collect()
    }

    /// Every `(target, pattern_idx)` whose glob matches `path`, in sorted target then pattern order.
    pub(super) fn read_hits(&self, path: &str) -> Vec<(&str, usize)> {
        let Some(combined) = &self.combined else {
            return self
                .targets
                .iter()
                .zip(&self.fallback)
                .flat_map(|((name, _), set)| {
                    set.matching(path)
                        .into_iter()
                        .map(move |i| (name.as_str(), i))
                })
                .collect();
        };
        let mut pairs: Vec<(usize, usize)> = Vec::new();
        for glob_idx in combined.set.matches(path) {
            pairs.extend_from_slice(&combined.owners[glob_idx]);
        }
        pairs.sort_unstable();
        pairs
            .into_iter()
            .map(|(target_idx, pat_idx)| (self.targets[target_idx].0.as_str(), pat_idx))
            .collect()
    }
}

fn collect_targets(model: &Model) -> Vec<(String, Vec<Pattern>)> {
    let mut targets = Vec::new();
    for (name, target) in &model.targets {
        let parts = model.parts.get(name).into_iter().flatten();
        let parts = parts.filter_map(|part| model.targets.get(part));
        let inputs: Vec<Pattern> = target
            .inputs()
            .chain(parts.flat_map(|part| part.inputs()))
            .cloned()
            .collect();
        if !inputs.is_empty() {
            targets.push((name.clone(), inputs));
        }
    }
    targets
}

fn compile_unique(
    targets: &[(String, Vec<Pattern>)],
    faults: &mut Vec<Diagnostic>,
) -> (GlobSetBuilder, Vec<Vec<(usize, usize)>>) {
    let mut builder = GlobSetBuilder::new();
    let mut owners: Vec<Vec<(usize, usize)>> = Vec::new();
    let mut seen: HashMap<&str, Result<usize, String>> = HashMap::new();
    for (target_idx, (_, patterns)) in targets.iter().enumerate() {
        for (pat_idx, pattern) in patterns.iter().enumerate() {
            let entry = seen.entry(pattern.glob.as_str()).or_insert_with(|| {
                let glob: Glob = project_glob(&pattern.glob)?;
                let id = owners.len();
                builder.add(glob);
                owners.push(Vec::new());
                Ok(id)
            });
            match entry {
                Ok(id) => owners[*id].push((target_idx, pat_idx)),
                Err(why) => faults.push(
                    Diagnostic::error(&codes::select::BAD_GLOB, why.clone())
                        .at(pattern.source.clone()),
                ),
            }
        }
    }
    (builder, owners)
}

fn build_fallback(
    targets: &[(String, Vec<Pattern>)],
    faults: &mut Vec<Diagnostic>,
) -> Vec<PatternSet> {
    let mut cache = HashMap::new();
    let mut sets = Vec::with_capacity(targets.len());
    for (name, patterns) in targets {
        let what = format!("the `reads` of target `{name}`");
        if let Some(set) = PatternSet::new_cached(patterns, &what, faults, &mut cache) {
            sets.push(set);
        }
    }
    sets
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::select::model::{Model, Pattern, Rung, SelectionKind, Target};
    use fastgate_diag::Location;

    #[test]
    fn combined_and_fallback_reads_indexes_agree_on_readers_and_hits() {
        let pat = |glob: &str| Pattern {
            glob: glob.to_owned(),
            source: Location::file("test.yaml"),
        };
        let mut model = Model::default();
        for (name, reads) in [
            ("a.t", vec![pat("shared"), pat("docs/**")]),
            ("b.t", vec![pat("shared/sub/a.txt"), pat("docs/*.md")]),
            ("c.t", vec![pat("shared/**")]),
        ] {
            let target = Target {
                rung: Rung::Test,
                selection: SelectionKind::Default,
                reads,
                looks: Vec::new(),
                rewrites: Vec::new(),
                follows: Vec::new(),
                made_from: Vec::new(),
                description: None,
                source: Location::file("test.yaml"),
            };
            model.targets.insert(name.to_owned(), target);
        }
        let mut faults = Vec::new();
        let combined = ReadsIndex::new(&model, &mut faults);
        assert!(faults.is_empty() && combined.combined.is_some());
        let targets = collect_targets(&model);
        let fallback = ReadsIndex {
            fallback: build_fallback(&targets, &mut faults),
            targets,
            combined: None,
        };
        assert!(faults.is_empty());
        for path in [
            "shared",
            "shared/sub/a.txt",
            "shared/other/b.txt",
            "docs/guide.md",
            "docs/deep/guide.md",
            "elsewhere.txt",
        ] {
            assert_eq!(combined.readers(path), fallback.readers(path), "{path}");
            assert_eq!(combined.read_hits(path), fallback.read_hits(path), "{path}");
        }
    }
}
