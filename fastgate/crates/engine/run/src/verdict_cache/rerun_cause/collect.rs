//! Helper lookups for recipe rerun-cause evaluation: compiled (`BuiltFrom`) inputs inside a
//! recipe's outputs, recipe top folders, and service read-closure checks.

use crate::recipes::Files;
use crate::session::TargetReport;
use fastgate_base::path::{canonical, lexical, slashes};
use fastgate_base::rerun_cause::{is_ancestor, parent_dir};
use fastgate_reuse::compiled::CompiledDigest;
use fastgate_workspace::config::{Loaded, Run as TargetRun, RunKind};
use fastgate_workspace::select::Pattern;
use fastgate_workspace::select::chosen::taken;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// Whether compiled build inputs are known for this target (or it is not a compiled build).
pub(super) fn target_build_known(run: &TargetRun, target: &TargetReport) -> bool {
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
pub(super) fn compiled_in_recipe(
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

/// Normalizes `path` (resolving `.` / `..` components such as `app/src/../../copy/file`) to a
/// forward-slash path relative to `root`.
pub(super) fn relative_to_root(
    root: &Path,
    canonical_root: Option<&Path>,
    path: &Path,
) -> Option<String> {
    let clean = lexical(path);
    if let Ok(rel) = clean.strip_prefix(root) {
        return slashes(rel);
    }
    if let Some(canon) = canonical_root {
        if let Ok(rel) = clean.strip_prefix(canon) {
            return slashes(rel);
        }
        if let Ok(resolved) = canonical(path)
            && let Ok(rel) = resolved.strip_prefix(canon)
        {
            return slashes(rel);
        }
    }
    if !path.is_absolute() {
        let joined = lexical(&root.join(path));
        if let Ok(rel) = joined.strip_prefix(root) {
            return slashes(rel);
        }
    }
    None
}

/// Top-level output folders written by a recipe's `writes:` patterns.
pub(super) fn recipe_top_folders(root: &Path, writes: &[Pattern]) -> Vec<String> {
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
pub(super) fn service_reads_recipe(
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
