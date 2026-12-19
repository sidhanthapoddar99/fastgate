//! Single-pass pre-run walk for Go `go list` proofs, with strict stamp and byte budgeting.

use super::stamp::{
    DirKind, DirStamp, FileStamp, folder_tag, skip_go_dir, stamp_entry, stamp_file_opt,
};
use fastgate_base::fs::inspect::Identity;
use std::collections::{BTreeMap, BTreeSet};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

/// Cap on stamped entries (files, dirs and child names) in one Go proof.
const MAX_STAMPS: usize = 50_000;
/// Cap on estimated bytes for one Go entry (stamps + answer).
const MAX_ENTRY_BYTES: usize = 16 << 20;

#[derive(Clone, Copy)]
pub(super) struct Budget {
    entries: usize,
    bytes: usize,
}

impl Budget {
    pub(super) fn new() -> Self {
        Self {
            entries: 0,
            bytes: 0,
        }
    }

    pub(super) fn charge(&mut self, entries: usize, bytes: usize) -> Option<()> {
        self.entries = self.entries.checked_add(entries)?;
        self.bytes = self.bytes.checked_add(bytes)?;
        (self.entries <= MAX_STAMPS && self.bytes <= MAX_ENTRY_BYTES).then_some(())
    }

    pub(super) fn charge_path(&mut self, path: &Path, overhead: usize) -> Option<()> {
        self.charge(1, path.as_os_str().len().saturating_add(overhead))
    }

    pub(super) fn charge_dir_stamp(&mut self, dir: &DirStamp) -> Option<()> {
        self.charge_path(&dir.path, 96)?;
        if let Some(names) = &dir.child_dirs {
            let bytes = names.iter().fold(0usize, |acc, n| {
                acc.saturating_add(n.len().saturating_add(24))
            });
            self.charge(names.len(), bytes)?;
        }
        Some(())
    }
}

pub(super) struct PreWalk {
    now_secs: i64,
    pub(super) files: BTreeMap<PathBuf, Option<FileStamp>>,
    pub(super) dirs: BTreeMap<PathBuf, DirStamp>,
    /// Full subdirectory trees below directories that contain `.go` files, keyed by package dir.
    /// `None` means a symlink directory or the stamp budget stopped complete traversal.
    pub(super) embed_trees: BTreeMap<PathBuf, Option<Vec<DirStamp>>>,
    pub(super) budget: Budget,
}

impl PreWalk {
    pub(super) fn new(now_secs: i64) -> Self {
        Self {
            now_secs,
            files: BTreeMap::new(),
            dirs: BTreeMap::new(),
            embed_trees: BTreeMap::new(),
            budget: Budget::new(),
        }
    }

    pub(super) fn stamp_file(&mut self, path: PathBuf) -> Option<()> {
        if self.files.contains_key(&path) {
            return Some(());
        }
        self.budget.charge_path(&path, 160)?;
        let stamp = stamp_file_opt(&path, self.now_secs, None)?;
        self.files.insert(path, stamp);
        Some(())
    }

    pub(super) fn stamp_control(
        &mut self,
        gomod: Option<&Path>,
        gowork: Option<&Path>,
        go_env: &BTreeMap<String, String>,
    ) -> Option<()> {
        if let Some(goenv) = go_env
            .get("GOENV")
            .map(String::as_str)
            .filter(|v| !matches!(*v, "" | "off"))
        {
            self.stamp_file(PathBuf::from(goenv))?;
        }
        if let Some(gomod) = gomod {
            self.stamp_file(gomod.to_owned())?;
            if let Some(parent) = gomod.parent() {
                self.stamp_file(parent.join("go.sum"))?;
                self.stamp_vendor(parent)?;
            }
        }
        if let Some(work) = gowork {
            let mut sum = work.as_os_str().to_owned();
            sum.push(".sum");
            self.stamp_file(work.to_owned())?;
            self.stamp_file(PathBuf::from(sum))?;
            if let Some(parent) = work.parent() {
                self.stamp_vendor(parent)?;
            }
        }
        Some(())
    }

    fn stamp_vendor(&mut self, root: &Path) -> Option<()> {
        let vendor = root.join("vendor");
        self.stamp_file(vendor.join("modules.txt"))?;
        match std::fs::symlink_metadata(&vendor) {
            Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() => {
                self.walk_vendor_tree(&vendor)
            }
            Ok(_) => None,
            Err(why) if why.kind() == ErrorKind::NotFound => {
                self.budget.charge_path(&vendor, 96)?;
                self.dirs.insert(
                    vendor.clone(),
                    DirStamp {
                        path: vendor,
                        kind: DirKind::FolderOnly,
                        identity: None,
                        child_dirs: None,
                        files: Vec::new(),
                    },
                );
                Some(())
            }
            Err(_) => None,
        }
    }

    fn walk_vendor_tree(&mut self, dir: &Path) -> Option<()> {
        if self.dirs.contains_key(dir) {
            return Some(());
        }
        let (mut stamp, children, _, _) =
            read_dir_single_pass(dir, true, true, self.now_secs, &mut self.budget)?;
        stamp.kind = DirKind::Vendor;
        self.dirs.insert(dir.to_owned(), stamp);
        for child in children {
            self.walk_vendor_tree(&child)?;
        }
        Some(())
    }

    pub(super) fn stamp_single_dir(&mut self, dir: &Path) -> Option<()> {
        if self.dirs.contains_key(dir) {
            return Some(());
        }
        let (stamp, _, all_subdirs, all_tags) =
            read_dir_single_pass(dir, false, false, self.now_secs, &mut self.budget)?;
        let has_go = stamp.files.iter().any(|(name, _)| name.ends_with(".go"));
        let root_folder = has_go.then(|| DirStamp {
            path: dir.to_owned(),
            kind: DirKind::FolderOnly,
            identity: stamp.identity.clone(),
            child_dirs: Some(all_tags),
            files: Vec::new(),
        });
        self.dirs.insert(dir.to_owned(), stamp);
        if let Some(root_folder) = root_folder {
            let tree = self.collect_embed_tree(root_folder, &all_subdirs);
            self.embed_trees.insert(dir.to_owned(), tree);
        }
        Some(())
    }

    pub(super) fn walk_go_tree(&mut self, dir: &Path, is_root: bool) -> Option<()> {
        if self.dirs.contains_key(dir) {
            return Some(());
        }
        if !is_root && dir.join("go.mod").exists() {
            let (stamp, _, _, _) =
                read_dir_single_pass(dir, false, false, self.now_secs, &mut self.budget)?;
            let stamp = DirStamp {
                kind: DirKind::Search,
                child_dirs: None,
                files: stamp
                    .files
                    .into_iter()
                    .filter(|(name, _)| name.ends_with(".go") || name == "go.mod")
                    .collect(),
                ..stamp
            };
            self.dirs.insert(dir.to_owned(), stamp);
            return Some(());
        }
        let (stamp, go_children, all_subdirs, all_tags) =
            read_dir_single_pass(dir, true, false, self.now_secs, &mut self.budget)?;
        let has_go = stamp.files.iter().any(|(name, _)| name.ends_with(".go"));
        let root_folder = has_go.then(|| DirStamp {
            path: dir.to_owned(),
            kind: DirKind::FolderOnly,
            identity: stamp.identity.clone(),
            child_dirs: Some(all_tags),
            files: Vec::new(),
        });
        let dir_stamp = if has_go {
            stamp
        } else {
            DirStamp {
                kind: DirKind::Search,
                files: stamp
                    .files
                    .into_iter()
                    .filter(|(name, _)| name.ends_with(".go") || name == "go.mod")
                    .collect(),
                ..stamp
            }
        };
        self.dirs.insert(dir.to_owned(), dir_stamp);
        if let Some(root_folder) = root_folder {
            let tree = self.collect_embed_tree(root_folder, &all_subdirs);
            self.embed_trees.insert(dir.to_owned(), tree);
        }
        for child in go_children {
            self.walk_go_tree(&child, false)?;
        }
        Some(())
    }

    /// Walks every subdirectory under a package directory to cover `//go:embed` (including
    /// `testdata`, newly created folders in the package dir itself, and initially-empty
    /// subdirectories). Returns `None` if a symlink directory or the budget prevents complete
    /// coverage; only packages with embed fields require `Some`.
    fn collect_embed_tree(
        &self,
        root_folder: DirStamp,
        roots: &[PathBuf],
    ) -> Option<Vec<DirStamp>> {
        let mut out = vec![root_folder];
        let mut stack: Vec<PathBuf> = roots.iter().rev().cloned().collect();
        let mut seen = BTreeSet::new();
        let mut embed_budget = self.budget;
        while let Some(dir) = stack.pop() {
            if !seen.insert(dir.clone()) {
                continue;
            }
            let meta = std::fs::symlink_metadata(&dir).ok()?;
            if !meta.is_dir() || meta.file_type().is_symlink() {
                return None;
            }
            embed_budget.charge_path(&dir, 96)?;
            let identity = Some(Identity::from_path(&dir, &meta).ok()?);
            let mut tags = Vec::new();
            let mut nested_mod = false;
            let mut subdirs = Vec::new();
            for entry in std::fs::read_dir(&dir).ok()? {
                let entry = entry.ok()?;
                let name = entry.file_name().into_string().ok()?;
                embed_budget.charge(1, name.len().saturating_add(24))?;
                if name == "go.mod" {
                    nested_mod = true;
                }
                let entry_path = entry.path();
                let entry_meta = std::fs::symlink_metadata(&entry_path).ok()?;
                let tag = folder_tag(&entry_meta, &entry_path, &name)?;
                if !entry_meta.file_type().is_symlink() && entry_meta.is_dir() && name != ".git" {
                    subdirs.push(entry_path);
                }
                tags.push(tag);
            }
            tags.sort();
            out.push(DirStamp {
                path: dir,
                kind: DirKind::FolderOnly,
                identity,
                child_dirs: Some(tags),
                files: Vec::new(),
            });
            if !nested_mod {
                subdirs.sort();
                for sub in subdirs.into_iter().rev() {
                    stack.push(sub);
                }
            }
        }
        Some(out)
    }
}

type DirScan = (DirStamp, Vec<PathBuf>, Vec<PathBuf>, Vec<String>);

/// Reads `dir` in a single `read_dir` pass, returning its `DirStamp`, Go-walkable child dirs,
/// all non-`.git` child dirs (for embed-subtree coverage), and all direct typed entry tags.
fn read_dir_single_pass(
    dir: &Path,
    track_go_children: bool,
    include_vendor_children: bool,
    now_secs: i64,
    budget: &mut Budget,
) -> Option<DirScan> {
    let meta = std::fs::symlink_metadata(dir).ok()?;
    if !meta.is_dir() || meta.file_type().is_symlink() {
        return None;
    }
    budget.charge_path(dir, 128)?;
    let identity = Some(Identity::from_path(dir, &meta).ok()?);
    let mut child_names = track_go_children.then(Vec::new);
    let mut go_children = Vec::new();
    let mut all_subdirs = Vec::new();
    let mut all_tags = Vec::new();
    let mut files = Vec::new();
    for entry in std::fs::read_dir(dir).ok()? {
        let entry = entry.ok()?;
        let name = entry.file_name().into_string().ok()?;
        let entry_path = entry.path();
        let entry_meta = std::fs::symlink_metadata(&entry_path).ok()?;
        let tag = folder_tag(&entry_meta, &entry_path, &name)?;
        all_tags.push(tag);
        if entry_meta.is_dir() && !entry_meta.file_type().is_symlink() {
            if name != ".git" {
                all_subdirs.push(entry_path.clone());
            }
            let keep_child = include_vendor_children || !skip_go_dir(&name);
            if keep_child {
                budget.charge(1, name.len().saturating_add(24))?;
                if let Some(names) = &mut child_names {
                    names.push(name);
                }
                if track_go_children {
                    go_children.push(entry_path);
                }
            }
            continue;
        }
        budget.charge(1, name.len().saturating_add(160))?;
        files.push((name, stamp_entry(&entry_path, &entry_meta, now_secs, None)?));
    }
    if let Some(names) = &mut child_names {
        names.sort();
    }
    go_children.sort();
    all_subdirs.sort();
    all_tags.sort();
    files.sort_by(|a, b| a.0.cmp(&b.0));
    let stamp = DirStamp {
        path: dir.to_owned(),
        kind: DirKind::Package,
        identity,
        child_dirs: child_names,
        files,
    };
    Some((stamp, go_children, all_subdirs, all_tags))
}
