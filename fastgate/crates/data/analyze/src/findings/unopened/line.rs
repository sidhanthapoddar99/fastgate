//! Synthesizes candidate `reads:` lines for targets affected by an unopened recipe change and
//! replays each candidate against the kept run records without starting any test.

use super::critical_path_saved;
use fastgate_analytics::commands::Command;
use fastgate_base::format::duration;
use fastgate_base::rerun_cause::{RecipeCause, collapse_dirs, is_ancestor};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

/// Suggested configuration action for one group affected by a recipe rerun.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TargetAdvice {
    /// Narrow what the group reads from the recipe, verified on kept runs (necessary test only).
    Reads {
        patterns: Vec<String>,
        /// YAML snippet ready to paste into the target's configuration.
        line: String,
        /// Kept runs of this group that would have reused their pass under `patterns`.
        replay_reused: usize,
        /// Kept runs of this group examined for this recipe.
        replay_total: usize,
    },
    /// The group listed the recipe's top folder (or the line cannot be narrowed): copy less.
    TrimRecipe { why: String },
    /// No `reads:` line can be suggested safely from the records (e.g. build inputs unknown).
    NoLine { why: String },
}

/// One observation of a `(target, recipe)` rerun in a kept command.
pub(super) struct Obs<'a> {
    pub(super) run: &'a Command,
    pub(super) cause: &'a RecipeCause,
}

/// Result of synthesizing candidate lines for all proven targets of one recipe and replaying them.
pub(super) struct ReplaySummary {
    pub(super) per_target: BTreeMap<String, TargetAdvice>,
    pub(super) replay_runs: usize,
    pub(super) replay_kept: usize,
    pub(super) replay_saved_ms: u64,
    pub(super) recommendation: String,
}

/// Candidate `reads:` matcher for dry-run replay over kept records.
struct Candidate {
    dirs: Vec<String>,
    root_files: BTreeSet<String>,
    patterns: Vec<String>,
    line: String,
}

impl Candidate {
    fn matches(&self, path: &str) -> bool {
        self.root_files.contains(path) || self.dirs.iter().any(|dir| is_ancestor(dir, path))
    }

    fn would_reuse(&self, cause: &RecipeCause) -> bool {
        cause.only_recipe_changed
            && cause.added_or_removed == 0
            && cause.changed_count > 0
            && (cause.changed_count as usize) == cause.changed.len()
            && !cause.changed.iter().any(|p| self.matches(p))
    }
}

/// Synthesizes advice per target and replays candidate `reads:` lines against all kept runs.
pub(super) fn evaluate<'a>(
    recipe: &str,
    proven_targets: &[&str],
    observations: &BTreeMap<&'a str, Vec<Obs<'a>>>,
    all_runs: &[&'a Command],
) -> ReplaySummary {
    let mut candidates: BTreeMap<&str, Candidate> = BTreeMap::new();
    let mut per_target: BTreeMap<String, TargetAdvice> = BTreeMap::new();
    let mut trim_targets: Vec<&str> = Vec::new();
    let mut no_build_targets: Vec<&str> = Vec::new();

    for &target in proven_targets {
        let obs = observations.get(target).map_or(&[][..], Vec::as_slice);
        match build_candidate(recipe, obs) {
            Ok(cand) => {
                let reused = obs.iter().filter(|o| cand.would_reuse(o.cause)).count();
                if reused == 0 {
                    trim_targets.push(target);
                    per_target.insert(
                        target.to_owned(),
                        TargetAdvice::TrimRecipe {
                            why: format!(
                                "listed or opened folders cover all changed files; have recipe `{recipe}` copy less"
                            ),
                        },
                    );
                } else {
                    per_target.insert(
                        target.to_owned(),
                        TargetAdvice::Reads {
                            patterns: cand.patterns.clone(),
                            line: cand.line.clone(),
                            replay_reused: reused,
                            replay_total: obs.len(),
                        },
                    );
                    candidates.insert(target, cand);
                }
            }
            Err(AdviceReason::TopFolderListed) => {
                trim_targets.push(target);
                per_target.insert(
                    target.to_owned(),
                    TargetAdvice::TrimRecipe {
                        why: format!(
                            "listed the top folder of recipe `{recipe}`; have recipe `{recipe}` copy less"
                        ),
                    },
                );
            }
            Err(AdviceReason::BuildUnknown) => {
                no_build_targets.push(target);
                per_target.insert(
                    target.to_owned(),
                    TargetAdvice::NoLine {
                        why: "build inputs are not recorded for this runner".to_owned(),
                    },
                );
            }
            Err(AdviceReason::Other(why)) => {
                per_target.insert(target.to_owned(), TargetAdvice::NoLine { why });
            }
        }
    }

    let (replay_runs, replay_kept, replay_saved_ms) =
        replay_critical_path(recipe, &candidates, all_runs);
    let recommendation = format_recommendation(
        recipe,
        &per_target,
        &trim_targets,
        &no_build_targets,
        (replay_runs, replay_kept, replay_saved_ms),
    );
    ReplaySummary {
        per_target,
        replay_runs,
        replay_kept,
        replay_saved_ms,
        recommendation,
    }
}

enum AdviceReason {
    TopFolderListed,
    BuildUnknown,
    Other(String),
}

fn build_candidate(recipe: &str, obs: &[Obs<'_>]) -> Result<Candidate, AdviceReason> {
    if obs.iter().any(|o| o.cause.top_folder_listed) {
        return Err(AdviceReason::TopFolderListed);
    }
    if obs.iter().any(|o| !o.cause.build_known) {
        return Err(AdviceReason::BuildUnknown);
    }
    if obs.iter().any(|o| o.cause.service_reads_made) {
        return Err(AdviceReason::Other(format!(
            "a service of this group reads files from recipe `{recipe}`"
        )));
    }
    let mut dirs_set = BTreeSet::new();
    let mut root_files = BTreeSet::new();
    for o in obs {
        dirs_set.extend(o.cause.opened_dirs.iter().cloned());
        dirs_set.extend(o.cause.listed_dirs.iter().cloned());
        dirs_set.extend(o.cause.built_dirs.iter().cloned());
        root_files.extend(o.cause.opened_root_files.iter().cloned());
        root_files.extend(o.cause.built_root_files.iter().cloned());
    }
    let dirs = collapse_dirs(dirs_set);
    if dirs.iter().any(String::is_empty) {
        return Err(AdviceReason::TopFolderListed);
    }
    root_files.retain(|file| !dirs.iter().any(|dir| is_ancestor(dir, file)));
    if dirs.is_empty() && root_files.is_empty() {
        return Err(AdviceReason::Other(format!(
            "opened nothing from recipe `{recipe}`; check whether it needs this recipe"
        )));
    }
    let mut patterns: Vec<String> = Vec::with_capacity(root_files.len() + dirs.len());
    patterns.extend(root_files.iter().cloned());
    patterns.extend(dirs.iter().map(|dir| format!("{dir}/**")));
    let line = format_reads_yaml(&patterns);
    Ok(Candidate {
        dirs,
        root_files,
        patterns,
        line,
    })
}

fn format_reads_yaml(patterns: &[String]) -> String {
    let items: Vec<String> = patterns
        .iter()
        .map(|p| {
            if p.contains(['*', '?', '[', '{', ' ', ':', '#', '\'']) {
                format!("'{}'", p.replace('\'', "''"))
            } else {
                p.clone()
            }
        })
        .collect();
    format!("reads: [{}]", items.join(", "))
}

fn replay_critical_path(
    recipe: &str,
    candidates: &BTreeMap<&str, Candidate>,
    runs: &[&Command],
) -> (usize, usize, u64) {
    if candidates.is_empty() {
        return (0, 0, 0);
    }
    let mut saved_runs = 0;
    let mut kept_runs = 0;
    let mut saved_total = Duration::ZERO;
    for &run in runs {
        let mut saw_recipe = false;
        let mut reused: BTreeSet<&str> = BTreeSet::new();
        for target in &run.targets {
            let Some(rc) = target
                .rerun_cause
                .as_ref()
                .and_then(|c| c.recipes.iter().find(|r| r.recipe == recipe))
            else {
                continue;
            };
            saw_recipe = true;
            if let Some(cand) = candidates.get(target.target.as_str())
                && cand.would_reuse(rc)
            {
                reused.insert(target.target.as_str());
            }
        }
        if saw_recipe {
            kept_runs += 1;
        }
        if !reused.is_empty() {
            let saved = critical_path_saved(run, &reused);
            saved_runs += 1;
            saved_total = saved_total.saturating_add(saved);
        }
    }
    let saved_ms = u64::try_from(saved_total.as_millis()).unwrap_or(u64::MAX);
    (saved_runs, kept_runs, saved_ms)
}

fn format_recommendation(
    recipe: &str,
    per_target: &BTreeMap<String, TargetAdvice>,
    trim_targets: &[&str],
    no_build_targets: &[&str],
    (replay_runs, replay_kept, replay_saved_ms): (usize, usize, u64),
) -> String {
    let mut parts = Vec::new();
    let reads_lines: Vec<String> = per_target
        .iter()
        .filter_map(|(target, adv)| match adv {
            TargetAdvice::Reads { line, .. } => Some(format!("{target}: {line}")),
            _ => None,
        })
        .collect();
    if !reads_lines.is_empty() {
        let saved = duration(replay_saved_ms);
        parts.push(format!(
            "Try {}; in the {} kept {} this line would have saved about {} ({} reused). Change a file that the tests need and see them run.",
            reads_lines.join("; "),
            replay_kept,
            if replay_kept == 1 { "run" } else { "runs" },
            saved,
            replay_runs,
        ));
    }
    if !trim_targets.is_empty() {
        parts.push(format!(
            "No narrower `reads:` line for {} because the top folder of recipe `{recipe}` was listed; have recipe `{recipe}` copy less.",
            trim_targets.join(", ")
        ));
    }
    if !no_build_targets.is_empty() {
        parts.push(format!(
            "No `reads:` line shown for {} because build inputs are not recorded for that runner.",
            no_build_targets.join(", ")
        ));
    }
    parts.join(" ")
}
