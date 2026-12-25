//! Compares a recipe's output diff against what a fresh target opened, listed, or compiled from,
//! recording a bounded [`RerunCause`] on the target's verdict note when a recipe caused the rerun.

#[cfg(test)]
mod tests;

use super::{Run, boundary::MadeWatch};
use crate::recipes::{Files, MadeDiff};
use crate::session::TargetReport;
use crate::verdict::TargetStatus;
use fastgate_base::path::slashes;
use fastgate_base::rerun_cause::{
    MAX_CHANGED_NAMES, RecipeCause, RerunCause, fold_dirs, fold_files, is_ancestor, parent_dir,
};
use fastgate_reuse::compiled::CompiledDigest;
use fastgate_workspace::config::{Loaded, Run as TargetRun, RunKind};
use fastgate_workspace::select::Pattern;
use fastgate_workspace::select::chosen::taken;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// Inputs gathered for one recipe comparison before folding into [`RecipeCause`].
struct RecipeCheck<'a> {
    recipe: &'a str,
    current: &'a Files,
    diff: Option<&'a MadeDiff>,
    diff_matches_prev: bool,
    top_folders: Vec<String>,
    watch: Option<&'a MadeWatch>,
    built_files: BTreeSet<String>,
    built_dirs: BTreeSet<String>,
    only_recipe_changed: bool,
    build_known: bool,
    service_reads_made: bool,
    has_reads: bool,
}

impl Run<'_> {
    /// Populates `note.rerun_cause` when `target` ran whole, passed fresh, and at least one
    /// recipe differed since the target's previous run. Does nothing on reused or non-recipe runs.
    pub(super) fn record_rerun_cause(&mut self, target: &TargetReport) {
        let watch = self.made_watch.remove(&target.name);
        if !eligible_for_cause(target, self.filters.on(&target.name).is_some(), self.scoped.contains_key(&target.name)) {
            return;
        }
        let Some((_, note)) = self.decisions.get(&target.name) else {
            return;
        };
        let changed_recipes: Vec<String> = note
            .changed
            .iter()
            .filter_map(|part| part.strip_prefix("recipe ").map(str::to_owned))
            .collect();
        if changed_recipes.is_empty() {
            return;
        }
        let only_recipe_changed = note.changed.iter().all(|part| part.starts_with("recipe "));
        let prev_facts = self
            .store
            .previous_facts(&self.loaded.root, &target.name)
            .unwrap_or_default();
        let cause = self.build_rerun_cause(
            target,
            &changed_recipes,
            only_recipe_changed,
            &prev_facts,
            watch.as_ref(),
        );
        if let Some(cause) = cause
            && let Some((_, note)) = self.decisions.get_mut(&target.name)
        {
            note.rerun_cause = Some(cause);
        }
    }

    fn build_rerun_cause(
        &self,
        target: &TargetReport,
        changed_recipes: &[String],
        only_recipe_changed: bool,
        prev_facts: &BTreeMap<String, String>,
        watch: Option<&MadeWatch>,
    ) -> Option<RerunCause> {
        let blocks = self.recipes.blocks.as_ref()?;
        let run = self.loaded.config.runs.get(&target.name)?;
        let build_known = target_build_known(run, target);
        let reads = super::recipes::target_reads(self.loaded, &target.name);
        let canonical_root = fastgate_base::path::canonical(&self.loaded.root).ok();
        let mut recipes = Vec::with_capacity(changed_recipes.len());
        for name in changed_recipes {
            let Some(block) = self.loaded.config.recipes.blocks.get(name) else {
                continue;
            };
            let Some(Ok(current)) = self.recipes.contents.get(name) else {
                continue;
            };
            let diff = blocks.last_diff(name, &self.recipes.moment);
            let diff_matches_prev = diff.as_ref().is_some_and(|d| {
                d.to == current.content(&[])
                    && prev_facts.get(&format!("recipe {name}"))
                        == Some(&self.store.fact_part_hex(&d.from))
            });
            let top_folders = recipe_top_folders(&self.loaded.root, &block.writes);
            let (built_files, built_dirs) = compiled_in_recipe(
                &self.loaded.root,
                canonical_root.as_deref(),
                target,
                current,
                &top_folders,
            );
            let service_reads_made = service_reads_recipe(self.loaded, run, current, &top_folders);
            recipes.push(evaluate_recipe(RecipeCheck {
                recipe: name,
                current,
                diff: diff.as_ref(),
                diff_matches_prev,
                top_folders,
                watch,
                built_files,
                built_dirs,
                only_recipe_changed,
                build_known,
                service_reads_made,
                has_reads: current.named(reads),
            }));
        }
        (!recipes.is_empty()).then_some(RerunCause { recipes })
    }
}

fn eligible_for_cause(target: &TargetReport, filtered: bool, scoped: bool) -> bool {
    target.reused.is_none()
        && target.status == TargetStatus::Passed
        && target.rested() == 0
        && !filtered
        && !scoped
}

/// Evaluates exact unopened-change proof before folding opened/listed/compiled sets into dirs.
fn evaluate_recipe(c: RecipeCheck<'_>) -> RecipeCause {
    let opened_in_recipe = opened_from_watch(c.watch, c.current);
    let listed_in_recipe = listed_from_watch(c.watch, &c.top_folders, &c.built_dirs);
    let top_folder_listed = is_top_listed(c.watch, &c.top_folders, &c.built_dirs);
    let (changed, changed_count, added_or_removed) = match c.diff.filter(|_| c.diff_matches_prev) {
        Some(d) => (d.modified.clone(), d.modified_count, d.added_or_removed),
        None => (Vec::new(), 0, 0),
    };
    let watch_complete = all_changed_watched(c.watch, &changed);
    let changed_opened = changed
        .iter()
        .any(|path| opened_in_recipe.contains(path.as_str()) || c.built_files.contains(path));
    let unopened_proven = c.only_recipe_changed
        && !c.has_reads
        && !c.service_reads_made
        && c.diff_matches_prev
        && watch_complete
        && added_or_removed == 0
        && changed_count > 0
        && (changed_count as usize) <= MAX_CHANGED_NAMES
        && !changed_opened;
    let (opened_dirs, opened_root_files) = fold_files(opened_in_recipe, &c.top_folders);
    let (built_dirs, built_root_files) =
        fold_files(c.built_files.iter().map(String::as_str), &c.top_folders);
    let listed_dirs = fold_dirs(listed_in_recipe, &c.top_folders);
    RecipeCause {
        recipe: c.recipe.to_owned(),
        changed,
        changed_count,
        added_or_removed,
        opened_dirs,
        opened_root_files,
        listed_dirs,
        built_dirs,
        built_root_files,
        unopened_proven,
        top_folder_listed,
        build_known: c.build_known,
        service_reads_made: c.service_reads_made,
        only_recipe_changed: c.only_recipe_changed,
        watch_complete,
        has_reads: c.has_reads,
    }
}

fn opened_from_watch<'a>(watch: Option<&'a MadeWatch>, current: &Files) -> BTreeSet<&'a str> {
    watch
        .into_iter()
        .flat_map(|w| w.opened.iter().map(String::as_str))
        .filter(|path| current.each.contains_key(*path))
        .collect()
}

fn listed_from_watch<'a>(
    watch: Option<&'a MadeWatch>,
    top_folders: &[String],
    built_dirs: &'a BTreeSet<String>,
) -> BTreeSet<&'a str> {
    let mut listed: BTreeSet<&str> = watch
        .into_iter()
        .flat_map(|w| w.listed.iter().map(String::as_str))
        .filter(|dir| top_folders.iter().any(|top| is_ancestor(top, dir)))
        .collect();
    listed.extend(built_dirs.iter().map(String::as_str));
    listed
}

fn is_top_listed(
    watch: Option<&MadeWatch>,
    top_folders: &[String],
    built_dirs: &BTreeSet<String>,
) -> bool {
    let watched = watch.is_some_and(|w| {
        top_folders.iter().any(|top| {
            w.listed.contains(top) || (!top.is_empty() && w.listed.iter().any(|l| is_ancestor(l, top)))
        })
    });
    watched || top_folders.iter().any(|top| built_dirs.contains(top))
}

fn all_changed_watched(watch: Option<&MadeWatch>, changed: &[String]) -> bool {
    watch.is_some_and(|w| {
        w.complete
            && !changed.is_empty()
            && changed
                .iter()
                .all(|path| w.watched_dirs.contains(parent_dir(path)))
    })
}

/// Whether compiled build inputs are known for this target (or it is not a compiled build).
fn target_build_known(run: &TargetRun, target: &TargetReport) -> bool {
    let compiled_ok = || {
        target
            .compiled_inputs
            .as_ref()
            .is_some_and(|c| c.refusal.is_none())
    };
    match &run.kind {
        RunKind::Rust(_) => compiled_ok(),
        RunKind::Suite(suite) if suite.tool.builds() => compiled_ok(),
        RunKind::Go(_) | RunKind::Parts(_) => false,
        RunKind::Suite(_) | RunKind::Command { .. } | RunKind::PerFile(_) => target
            .compiled_inputs
            .as_ref()
            .is_none_or(|c| c.refusal.is_none()),
    }
}

/// Compiler-reported (`BuiltFrom`) files and watched directories inside `current`.
fn compiled_in_recipe(
    root: &Path,
    canonical_root: Option<&Path>,
    target: &TargetReport,
    current: &Files,
    top_folders: &[String],
) -> (BTreeSet<String>, BTreeSet<String>) {
    let mut files = BTreeSet::new();
    let mut dirs = BTreeSet::new();
    let Some(compiled) = target
        .compiled_inputs
        .as_ref()
        .filter(|c| c.refusal.is_none())
    else {
        return (files, dirs);
    };
    for (path, digest) in &compiled.files {
        let Some(rel) = relative_to_root(root, canonical_root, path) else {
            continue;
        };
        match digest {
            CompiledDigest::Dir if top_folders.iter().any(|top| is_ancestor(top, &rel)) => {
                dirs.insert(rel);
            }
            CompiledDigest::Dir => {}
            _ if current.each.contains_key(&rel) => {
                files.insert(rel);
            }
            _ => {}
        }
    }
    (files, dirs)
}

fn relative_to_root(root: &Path, canonical_root: Option<&Path>, path: &Path) -> Option<String> {
    if let Ok(rel) = path.strip_prefix(root) {
        return slashes(rel);
    }
    if let Some(canon) = canonical_root {
        if let Ok(rel) = path.strip_prefix(canon) {
            return slashes(rel);
        }
        if let Ok(resolved) = fastgate_base::path::canonical(path)
            && let Ok(rel) = resolved.strip_prefix(canon)
        {
            return slashes(rel);
        }
    }
    (!path.is_absolute()).then(|| slashes(path)).flatten()
}

/// Top-level output folders written by a recipe's `writes:` patterns.
fn recipe_top_folders(root: &Path, writes: &[Pattern]) -> Vec<String> {
    let mut tops = BTreeSet::new();
    for pattern in taken(writes) {
        let prefix: Vec<&str> = pattern
            .glob
            .split('/')
            .take_while(|seg| !seg.contains(['*', '?', '[', '{']))
            .collect();
        let joined = prefix.join("/");
        let folder = if joined.is_empty() {
            String::new()
        } else if pattern.glob.contains(['*', '?', '[', '{']) || root.join(&joined).is_dir() {
            joined
        } else {
            parent_dir(&joined).to_owned()
        };
        tops.insert(folder);
    }
    tops.into_iter().collect()
}

/// True when any service used by `run` reads files made by the recipe (or declares no `reads`).
fn service_reads_recipe(
    loaded: &Loaded,
    run: &TargetRun,
    current: &Files,
    top_folders: &[String],
) -> bool {
    for svc in loaded.resource_closure(&run.resources) {
        let Some(res) = loaded.project.resource.get(&svc).map(|s| &s.value) else {
            return true;
        };
        if !res.says_reads() || current.named(&res.input_patterns(&loaded.root)) {
            return true;
        }
        let mentions_made = res.commands().any(|cmd| {
            cmd.run.value.iter().any(|arg| {
                let norm = arg.trim_start_matches("./");
                let path = PathBuf::from(norm);
                let norm = slashes(&path).unwrap_or_else(|| norm.to_owned());
                top_folders
                    .iter()
                    .any(|top| !top.is_empty() && is_ancestor(top, &norm))
            })
        });
        if mentions_made {
            return true;
        }
    }
    false
}
