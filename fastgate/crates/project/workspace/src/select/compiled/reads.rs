//! One combined matcher over every target's `reads` and `rewrites` globs.
//!
//! Matching one combined [`GlobSet`] instead of one set per target avoids repeating glob scans
//! across every target during tree checks and import routing. If the combined set exceeds globset's
//! size limit, lookups fall back to each target's own [`PatternSet`].

use crate::select::chosen::{left_out, plain};
use crate::select::matcher::{PatternSet, project_glob};
use crate::select::model::{Model, Pattern};
use fastgate_diag::{Diagnostic, codes};
use globset::{Glob, GlobSet, GlobSetBuilder};
use std::collections::HashMap;

/// Every target's `reads` and `rewrites`, indexed for fast per-path queries.
#[derive(Debug)]
pub(super) struct ReadsIndex {
    /// Targets with non-empty inputs, in sorted target-name order.
    targets: Vec<Inputs>,
    /// Combined glob set over all unique globs across `targets`.
    combined: Option<CombinedReads>,
    /// Per-target sets, populated only when `combined` exceeded globset's size limit.
    fallback: Vec<PatternSet>,
}

/// Each part has an independent list. An exclusion in one cannot cancel a sibling's read.
#[derive(Debug)]
struct Inputs {
    name: String,
    patterns: Vec<Pattern>,
    offset: usize,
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

    /// Which lines match the path or, for selection, a folder above it.
    fn matches(&self, path: &str, covering: bool) -> Vec<(usize, usize)> {
        let mut pairs = Vec::new();
        let mut hits = Vec::new();
        let ancestors = path
            .match_indices('/')
            .map(|(at, _)| &path[..at])
            .take_while(|_| covering)
            .filter(|folder| !folder.is_empty());
        for at in std::iter::once(path).chain(ancestors) {
            if let Some(combined) = &self.combined {
                combined.set.matches_into(at, &mut hits);
                for &glob in &hits {
                    pairs.extend_from_slice(&combined.owners[glob]);
                }
            } else {
                for (index, set) in self.fallback.iter().enumerate() {
                    pairs.extend(set.matching(at).into_iter().map(|line| (index, line)));
                }
            }
        }
        pairs.sort_unstable();
        pairs
    }

    /// As for a pass, the last matching line decides. Give the first match
    /// after the last exclusion as the reason.
    pub(super) fn readers(&self, path: &str) -> Vec<(&str, &Pattern)> {
        let hits = self.matches(path, true);
        let mut readers = Vec::new();
        for lines in hits.chunk_by(|a, b| a.0 == b.0) {
            let inputs = &self.targets[lines[0].0];
            let matches = lines.iter().rev().map(|&(_, i)| &inputs.patterns[i]);
            if let Some(line) = matches.take_while(|p| left_out(p).is_none()).last() {
                readers.push((inputs.name.as_str(), line));
            }
        }
        readers.dedup_by_key(|(name, _)| *name);
        readers
    }

    /// Every positive glob that has a match, for warnings about empty globs.
    pub(super) fn read_hits(&self, path: &str) -> Vec<(&str, usize)> {
        self.matches(path, false)
            .into_iter()
            .filter_map(|(target, line)| {
                let inputs = &self.targets[target];
                left_out(&inputs.patterns[line])
                    .is_none()
                    .then_some((inputs.name.as_str(), inputs.offset + line))
            })
            .collect()
    }
}

fn collect_targets(model: &Model) -> Vec<Inputs> {
    let mut targets = Vec::new();
    for (name, target) in &model.targets {
        let parts = model.parts.get(name).into_iter().flatten();
        let parts = parts.filter_map(|part| model.targets.get(part));
        let mut offset = 0;
        for part in std::iter::once(target).chain(parts) {
            let patterns: Vec<_> = part.inputs().cloned().collect();
            if !patterns.is_empty() {
                let next = offset + patterns.len();
                targets.push(Inputs {
                    name: name.clone(),
                    patterns,
                    offset,
                });
                offset = next;
            }
        }
    }
    targets
}

fn compile_unique(
    targets: &[Inputs],
    faults: &mut Vec<Diagnostic>,
) -> (GlobSetBuilder, Vec<Vec<(usize, usize)>>) {
    let mut builder = GlobSetBuilder::new();
    let mut owners: Vec<Vec<(usize, usize)>> = Vec::new();
    let mut seen: HashMap<&str, Result<usize, String>> = HashMap::new();
    for (target_idx, inputs) in targets.iter().enumerate() {
        for (pat_idx, pattern) in inputs.patterns.iter().enumerate() {
            let plain = left_out(pattern).unwrap_or(&pattern.glob);
            let entry = seen.entry(plain).or_insert_with(|| {
                let glob: Glob = project_glob(plain)?;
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

fn build_fallback(targets: &[Inputs], faults: &mut Vec<Diagnostic>) -> Vec<PatternSet> {
    let mut cache = HashMap::new();
    let mut sets = Vec::with_capacity(targets.len());
    for inputs in targets {
        let what = format!("the `reads` of target `{}`", inputs.name);
        let patterns: Vec<_> = inputs.patterns.iter().map(plain).collect();
        if let Some(set) = PatternSet::new_cached(&patterns, &what, faults, &mut cache) {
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
            ("c.t", vec![pat("shared/**"), pat("!shared/sub")]),
            (
                "d.t",
                vec![pat("shared/**"), pat("!shared/sub"), pat("shared/sub/b")],
            ),
            ("both.t", vec![]),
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
        model
            .parts
            .insert("both.t".into(), vec!["a.t".into(), "c.t".into()]);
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
            "shared/sub/b",
            "shared/other/b.txt",
            "docs/guide.md",
            "docs/deep/guide.md",
            "elsewhere.txt",
        ] {
            assert_eq!(combined.readers(path), fallback.readers(path), "{path}");
            assert_eq!(combined.read_hits(path), fallback.read_hits(path), "{path}");
        }
        let names = |path| {
            combined
                .readers(path)
                .into_iter()
                .map(|(name, _)| name)
                .collect::<Vec<_>>()
        };
        assert_eq!(names("shared/sub/a.txt"), ["a.t", "b.t", "both.t"]);
        assert_eq!(names("shared/sub/b"), ["a.t", "both.t", "d.t"]);
    }
}
