//! Compact per-target rerun cause facts recorded when a recipe's output changes.
//!
//! Kept bounded to [`MAX_CAUSE_BYTES`] per fresh target so a large run writes
//! little to disk: changed paths are capped at [`MAX_CHANGED_NAMES`] with total
//! counts, and opened or compiled files are folded into their parent folders.

use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// Hard upper bound on one target's serialized rerun-cause record (64 KiB).
pub const MAX_CAUSE_BYTES: usize = 64 * 1024;

/// Maximum number of modified file paths kept per recipe change.
pub const MAX_CHANGED_NAMES: usize = 20;

/// Target upper bound on folded folders kept in one list before folding upward.
pub const MAX_DIRS: usize = 128;

/// Maximum number of individual files kept directly inside a recipe's top folder.
pub const MAX_ROOT_FILES: usize = 32;

/// Why a fresh target ran again when one or more recipes it waits for changed.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RerunCause {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recipes: Vec<RecipeCause>,
}

/// Compact observation for one recipe whose output changed before a target ran.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecipeCause {
    /// Recipe name (without the `"recipe "` prefix).
    pub recipe: String,
    /// Relative paths (from project root, forward slashes) modified in place, up to 20.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changed: Vec<String>,
    /// Total count of files modified in place by the recipe.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub changed_count: u32,
    /// Total count of files added or removed in the recipe's outputs.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub added_or_removed: u32,
    /// Folded subfolders (below the recipe's top folder) holding opened recipe files.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub opened_dirs: Vec<String>,
    /// Opened recipe files directly inside a recipe's top folder (kept exact so
    /// a `reads:` line does not widen to the entire recipe output).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub opened_root_files: Vec<String>,
    /// Folded folders inside the recipe's outputs that were listed (`read_dir`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub listed_dirs: Vec<String>,
    /// Folded subfolders holding compiler-reported (`BuiltFrom`) files inside the recipe.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub built_dirs: Vec<String>,
    /// Compiler-reported (`BuiltFrom`) files directly inside a recipe's top folder.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub built_root_files: Vec<String>,
    /// Proven that none of the recipe's changed files was opened by this target.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unopened_proven: bool,
    /// True when any top-level output folder of the recipe itself was listed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub top_folder_listed: bool,
    /// True when compiled build inputs are known (or the target is not a compiled build).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub build_known: bool,
    /// True when a service used by this target reads files written by this recipe.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub service_reads_made: bool,
    /// True when only recipe part(s) differed in the target's pass key.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub only_recipe_changed: bool,
    /// True when the Linux runtime watch covered all changed files without gaps.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub watch_complete: bool,
    /// True when the target's `reads` already narrows this recipe's outputs.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub has_reads: bool,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

impl RerunCause {
    pub fn is_empty(&self) -> bool {
        self.recipes.is_empty()
    }

    /// Serializes this record, trimming large lists if needed so the output never
    /// exceeds [`MAX_CAUSE_BYTES`]. Returns `None` when empty or encoding fails.
    pub fn to_bounded_json<E>(
        &self,
        encode: impl Fn(&Self) -> Result<String, E>,
    ) -> Option<String> {
        if self.is_empty() {
            return None;
        }
        let text = encode(self).ok()?;
        if text.len() <= MAX_CAUSE_BYTES {
            return Some(text);
        }
        let mut shrunk = self.clone();
        for cap in [64, 32, 16, 8, 0] {
            shrunk.shrink_lists(cap);
            if let Ok(text) = encode(&shrunk)
                && text.len() <= MAX_CAUSE_BYTES
            {
                return Some(text);
            }
        }
        shrunk.recipes.truncate(8);
        let text = encode(&shrunk).ok()?;
        (text.len() <= MAX_CAUSE_BYTES).then_some(text)
    }

    fn shrink_lists(&mut self, cap: usize) {
        for r in &mut self.recipes {
            r.opened_dirs.truncate(cap);
            r.listed_dirs.truncate(cap);
            r.built_dirs.truncate(cap);
            r.opened_root_files.truncate(cap.min(MAX_ROOT_FILES));
            r.built_root_files.truncate(cap.min(MAX_ROOT_FILES));
            r.changed.truncate(cap.min(MAX_CHANGED_NAMES));
        }
    }
}

/// Parent folder of a forward-slash relative path, or `""` for a top-level file.
pub fn parent_dir(path: &str) -> &str {
    match path.rsplit_once('/') {
        Some((dir, _)) => dir,
        None => "",
    }
}

/// Removes directories already covered by an ancestor directory in `dirs`.
pub fn collapse_dirs(dirs: BTreeSet<String>) -> Vec<String> {
    let mut kept: Vec<String> = Vec::with_capacity(dirs.len());
    for dir in dirs {
        let covered = kept.iter().any(|ancestor| is_ancestor(ancestor, &dir));
        if !covered {
            kept.push(dir);
        }
    }
    kept
}

/// Whether `ancestor` equals `path` or is a parent directory of `path`.
pub fn is_ancestor(ancestor: &str, path: &str) -> bool {
    if ancestor.is_empty() {
        return true;
    }
    path == ancestor
        || path
            .strip_prefix(ancestor)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// Folds relative file paths into `(subfolders, root_files)` relative to `top_folders`.
/// Files sitting directly inside one of `top_folders` stay exact in `root_files`
/// (up to [`MAX_ROOT_FILES`]); deeper files fold to their parent folder, collapsed
/// by ancestor prefix and bounded to [`MAX_DIRS`].
pub fn fold_files<'a>(
    files: impl IntoIterator<Item = &'a str>,
    top_folders: &[String],
) -> (Vec<String>, Vec<String>) {
    let mut dirs = BTreeSet::new();
    let mut root_files = BTreeSet::new();
    for file in files {
        let dir = parent_dir(file);
        if top_folders.iter().any(|top| top == dir) {
            root_files.insert(file.to_owned());
        } else {
            dirs.insert(dir.to_owned());
        }
    }
    let dirs = bound_dirs(collapse_dirs(dirs), top_folders);
    let root_files: Vec<String> = root_files.into_iter().take(MAX_ROOT_FILES).collect();
    (dirs, root_files)
}

/// Collapses and bounds a set of listed directory paths to [`MAX_DIRS`].
pub fn fold_dirs<'a>(
    listed: impl IntoIterator<Item = &'a str>,
    top_folders: &[String],
) -> Vec<String> {
    let set: BTreeSet<String> = listed.into_iter().map(str::to_owned).collect();
    bound_dirs(collapse_dirs(set), top_folders)
}

fn bound_dirs(mut dirs: Vec<String>, top_folders: &[String]) -> Vec<String> {
    let mut max_depth = dirs
        .iter()
        .map(|d| d.bytes().filter(|&b| b == b'/').count())
        .max()
        .unwrap_or(0);
    while dirs.len() > MAX_DIRS && max_depth > 1 {
        let mut next = BTreeSet::new();
        for dir in dirs {
            let depth = dir.bytes().filter(|&b| b == b'/').count();
            let folded = if depth >= max_depth {
                let p = parent_dir(&dir);
                if top_folders.iter().any(|top| top == p) {
                    dir
                } else {
                    p.to_owned()
                }
            } else {
                dir
            };
            next.insert(folded);
        }
        dirs = collapse_dirs(next);
        max_depth -= 1;
    }
    dirs.truncate(MAX_DIRS);
    dirs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fold_files_preserves_root_files_and_collapses_nested_subfolders() {
        let tops = vec!["copy".to_owned()];
        let files = [
            "copy/Cargo.toml",
            "copy/crates/a/src/lib.rs",
            "copy/crates/a/src/sub/mod.rs",
            "copy/crates/b/src/main.rs",
        ];
        let (dirs, root_files) = fold_files(files, &tops);
        assert_eq!(root_files, vec!["copy/Cargo.toml"]);
        assert_eq!(dirs, vec!["copy/crates/a/src", "copy/crates/b/src"]);
    }

    #[test]
    fn bounded_json_caps_huge_cause_at_64_kib() {
        let long_dirs: Vec<String> = (0..500)
            .map(|i| format!("copy/very/deep/nested/folder/name/segment_{i:04}/sub/dir/extra"))
            .collect();
        let cause = RerunCause {
            recipes: (0..4)
                .map(|n| RecipeCause {
                    recipe: format!("copy-{n}"),
                    changed: (0..20)
                        .map(|i| format!("copy/changed/file_{i:02}.rs"))
                        .collect(),
                    changed_count: 20,
                    opened_dirs: long_dirs.clone(),
                    listed_dirs: long_dirs.clone(),
                    built_dirs: long_dirs.clone(),
                    unopened_proven: true,
                    build_known: true,
                    only_recipe_changed: true,
                    watch_complete: true,
                    ..Default::default()
                })
                .collect(),
        };
        let raw = serde_json::to_string(&cause).unwrap();
        assert!(raw.len() > MAX_CAUSE_BYTES, "raw was {}", raw.len());
        let bounded = cause.to_bounded_json(serde_json::to_string).unwrap();
        assert!(
            bounded.len() <= MAX_CAUSE_BYTES,
            "bounded was {}",
            bounded.len()
        );
        let parsed: RerunCause = serde_json::from_str(&bounded).unwrap();
        assert!(!parsed.recipes.is_empty());
    }

    #[test]
    fn fifty_fresh_groups_stay_compact_on_disk() {
        let cause = RerunCause {
            recipes: vec![RecipeCause {
                recipe: "stage".into(),
                changed: vec!["stage/apps/other/lib.rs".into()],
                changed_count: 1,
                opened_dirs: vec!["stage/apps/web/src".into(), "stage/packages/shared".into()],
                opened_root_files: vec!["stage/package.json".into()],
                listed_dirs: vec!["stage/apps/web/tests".into()],
                built_dirs: vec!["stage/crates/core/src".into()],
                unopened_proven: true,
                build_known: true,
                only_recipe_changed: true,
                watch_complete: true,
                ..Default::default()
            }],
        };
        let one = cause.to_bounded_json(serde_json::to_string).unwrap();
        let fifty = one.len() * 50;
        assert!(one.len() < 1024, "one group was {} bytes", one.len());
        assert!(fifty < 32 * 1024, "50 groups was {fifty} bytes");
    }
}
