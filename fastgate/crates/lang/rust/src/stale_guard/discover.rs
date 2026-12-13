//! Discovering first-party packages and capturing each file's identity before Cargo starts.

use super::inputs::walk::{Listed, in_output, list_git_files};
use super::record::steady::PathWalk;
use crate::metadata::lint::Metadata as LintMetadata;
use crate::metadata::runner::{Dependency, Metadata};
use fastgate_base::fs::file::is_absent;
use fastgate_base::fs::inspect::Identity;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

const DEPENDENCY_TABLES: [&str; 3] = ["dependencies", "dev-dependencies", "build-dependencies"];

/// Identity of one path as one look found it, before a Cargo call or after it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum PreCallEntry {
    Absent,
    Dir(Identity),
    Link {
        link_id: Identity,
        target: String,
    },
    File {
        link: Option<(Identity, String)>,
        stat: Identity,
    },
    /// A pipe, a socket or a device.
    Other(Identity),
    Unreadable,
}

struct CachedRunSnapshot {
    invocation: String,
    workspace_root: PathBuf,
    roots: BTreeSet<PathBuf>,
    excluded_dirs: Vec<PathBuf>,
    entries: Arc<HashMap<PathBuf, PreCallEntry>>,
}

static RUN_SNAPSHOT: Mutex<Option<CachedRunSnapshot>> = Mutex::new(None);

pub(super) type FirstPartyMap = (
    BTreeSet<PathBuf>,
    HashMap<String, PathBuf>,
    HashMap<String, String>,
);

/// Discovers every first-party package root: workspace members plus all transitive external path
/// dependencies and workspace `[patch]` path overrides.
pub(super) fn discover_first_party(metadata: &Metadata) -> FirstPartyMap {
    discover_from(
        &metadata.workspace_root,
        metadata.packages.iter().map(|p| {
            (
                p.id.as_str(),
                p.name.as_str(),
                p.manifest_path.as_path(),
                p.dependencies.as_slice(),
            )
        }),
    )
}

/// Same first-party discovery for Clippy's lint metadata view.
pub(super) fn discover_first_party_lint(metadata: &LintMetadata) -> FirstPartyMap {
    discover_from(
        &metadata.workspace_root,
        metadata.packages.iter().map(|p| {
            (
                p.id.as_str(),
                p.name.as_str(),
                p.manifest_path.as_path(),
                p.dependencies.as_slice(),
            )
        }),
    )
}

/// The real folder of a package, without asking the disk for one below the workspace root.
pub(super) fn canonical_member(raw_ws: &Path, ws_canon: &Path, p: &Path) -> PathBuf {
    if let Ok(rel) = p.strip_prefix(raw_ws)
        && !rel
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return ws_canon.join(rel);
    }
    fastgate_base::path::canonical(p).unwrap_or_else(|_| p.to_path_buf())
}

fn discover_from<'a>(
    raw_ws: &Path,
    packages: impl Iterator<Item = (&'a str, &'a str, &'a Path, &'a [Dependency])>,
) -> FirstPartyMap {
    let ws_canon = fastgate_base::path::canonical(raw_ws).unwrap_or_else(|_| raw_ws.to_path_buf());

    let mut roots = BTreeSet::new();
    let mut by_id = HashMap::new();
    let mut names = HashMap::new();
    let mut visited_manifests = HashSet::new();
    let mut pending = Vec::new();

    for (id, name, manifest_path, dependencies) in packages {
        if let Some(dir) = manifest_path.parent() {
            let canon = canonical_member(raw_ws, &ws_canon, dir);
            by_id.insert(id.to_owned(), canon.clone());
            names.insert(id.to_owned(), name.to_owned());
            roots.insert(canon.clone());
            visited_manifests.insert(canon);
        }
        for dep in dependencies {
            if let Some(path) = &dep.path {
                let canon = canonical_member(raw_ws, &ws_canon, path);
                if roots.insert(canon.clone()) && !visited_manifests.contains(&canon) {
                    pending.push(canon);
                }
            }
        }
    }

    for path in patch_paths(&ws_canon) {
        if roots.insert(path.clone()) {
            pending.push(path);
        }
    }
    collect_external_dep_paths(&mut roots, &mut visited_manifests, &mut pending);

    (roots, by_id, names)
}

/// The folders that the workspace's `[patch]` tables put in place of a dependency.
pub(super) fn patch_paths(workspace: &Path) -> Vec<PathBuf> {
    let Ok(Some(doc)) = crate::inputs::document(&workspace.join("Cargo.toml")) else {
        return Vec::new();
    };
    let sources = doc.get("patch").and_then(toml::Value::as_table);
    sources
        .into_iter()
        .flat_map(|sources| sources.values())
        .filter_map(toml::Value::as_table)
        .flat_map(|source| source.values())
        .filter_map(|entry| entry.get("path")?.as_str())
        .map(|path| {
            let path = workspace.join(path);
            fastgate_base::path::canonical(&path).unwrap_or(path)
        })
        .collect()
}

fn collect_external_dep_paths(
    roots: &mut BTreeSet<PathBuf>,
    visited_manifests: &mut HashSet<PathBuf>,
    pending: &mut Vec<PathBuf>,
) {
    while let Some(dir) = pending.pop() {
        if !visited_manifests.insert(dir.clone()) {
            continue;
        }
        let Ok(Some(doc)) = crate::inputs::document(&dir.join("Cargo.toml")) else {
            continue;
        };
        let platforms = doc.get("target").and_then(toml::Value::as_table);
        let scopes = std::iter::once(&doc).chain(platforms.into_iter().flat_map(|t| t.values()));
        for scope in scopes {
            for table_name in DEPENDENCY_TABLES {
                let Some(table) = scope.get(table_name).and_then(toml::Value::as_table) else {
                    continue;
                };
                for rel in table
                    .values()
                    .filter_map(|entry| entry.get("path")?.as_str())
                {
                    let abs = dir.join(rel);
                    let canon = fastgate_base::path::canonical(&abs).unwrap_or(abs);
                    if roots.insert(canon.clone()) {
                        pending.push(canon);
                    }
                }
            }
        }
    }
}

/// Takes the identity (device, inode, size, change time, mode) of every non-ignored file
/// and every enclosing directory in the first-party package roots before Cargo runs.
///
/// When `invocation` is non-empty, shares the snapshot once per run across every Cargo call in
/// the same process so multi-target runs walk the tree once rather than once per target.
pub(super) fn snapshot_first_party(
    invocation: &str,
    build_dir: &Path,
    workspace_root: &Path,
    roots: &BTreeSet<PathBuf>,
    excluded_dirs: &[PathBuf],
) -> Arc<HashMap<PathBuf, PreCallEntry>> {
    if !invocation.is_empty()
        && let Ok(guard) = RUN_SNAPSHOT.lock()
        && let Some(cached) = guard.as_ref()
        && cached.invocation == invocation
        && cached.workspace_root == workspace_root
        && &cached.roots == roots
        && cached.excluded_dirs.as_slice() == excluded_dirs
    {
        return Arc::clone(&cached.entries);
    }

    let entries = Arc::new(build_snapshot(
        build_dir,
        workspace_root,
        roots,
        excluded_dirs,
    ));
    if !invocation.is_empty()
        && let Ok(mut guard) = RUN_SNAPSHOT.lock()
    {
        *guard = Some(CachedRunSnapshot {
            invocation: invocation.to_owned(),
            workspace_root: workspace_root.to_path_buf(),
            roots: roots.clone(),
            excluded_dirs: excluded_dirs.to_vec(),
            entries: Arc::clone(&entries),
        });
    }
    entries
}

fn snapshot_workspace_extras(
    build_dir: &Path,
    workspace_root: &Path,
    ws_git_top: Option<&Path>,
    out: &mut HashMap<PathBuf, PreCallEntry>,
) {
    for name in ["Cargo.toml", "clippy.toml", ".clippy.toml"] {
        let path = workspace_root.join(name);
        if let Ok(lmeta) = fs::symlink_metadata(&path) {
            out.insert(path.clone(), probe_pre_call_with_lmeta(&path, &lmeta));
        }
    }
    // With no rules the walk only looks at each name on the way.
    let mut on_the_way = PathWalk::default();
    for extra in super::state::load_extra_inputs(build_dir, workspace_root) {
        on_the_way.steady(&extra);
        out.insert(extra.clone(), probe_pre_call(&extra));
    }
    out.extend(on_the_way.into_entries());
    if let Some(git_top) = ws_git_top {
        let head = git_top.join(".git/HEAD");
        if let Ok(lmeta) = fs::symlink_metadata(&head) {
            out.insert(head.clone(), probe_pre_call_with_lmeta(&head, &lmeta));
            record_ancestor_dirs(&head, out);
        }
    }
}

fn build_snapshot(
    build_dir: &Path,
    workspace_root: &Path,
    roots: &BTreeSet<PathBuf>,
    excluded_dirs: &[PathBuf],
) -> HashMap<PathBuf, PreCallEntry> {
    let mut out = HashMap::with_capacity(roots.len() * 32);
    let ws_git_top = find_git_top(workspace_root);
    snapshot_workspace_extras(build_dir, workspace_root, ws_git_top.as_deref(), &mut out);
    let mut git_roots: HashMap<PathBuf, Vec<PathBuf>> = HashMap::new();
    let mut no_git_dirs: HashSet<PathBuf> = HashSet::new();

    for root in roots {
        record_dir_entry(root, &mut out);
        record_ancestor_dirs(root, &mut out);
        let repo_top = match &ws_git_top {
            Some(ws_top)
                if root.starts_with(ws_top)
                    && !has_nested_git_marker(root, ws_top, &mut no_git_dirs) =>
            {
                Some(ws_top.clone())
            }
            _ => find_git_top(root),
        };
        if let Some(repo_top) = repo_top {
            git_roots.entry(repo_top).or_default().push(root.clone());
        } else {
            snapshot_tree(root, excluded_dirs, &mut out);
        }
    }

    for (repo_top, pkg_roots) in git_roots {
        let Ok(files) = list_git_files(&repo_top) else {
            for root in &pkg_roots {
                snapshot_tree(root, excluded_dirs, &mut out);
            }
            continue;
        };
        let pkg_set: HashSet<&Path> = pkg_roots.iter().map(PathBuf::as_path).collect();
        for Listed { path, meta, .. } in files {
            let ours = path.starts_with(workspace_root)
                || path.ancestors().skip(1).any(|dir| pkg_set.contains(dir));
            if !ours || in_output(&path, excluded_dirs) {
                continue;
            }
            record_ancestor_dirs(&path, &mut out);
            if let Some(meta) = meta {
                out.insert(path.clone(), probe_pre_call_with_lmeta(&path, &meta));
            }
        }
    }
    out
}

fn has_nested_git_marker(root: &Path, ws_top: &Path, no_git: &mut HashSet<PathBuf>) -> bool {
    for dir in root.ancestors().take_while(|dir| *dir != ws_top) {
        if no_git.contains(dir) {
            return false;
        }
        if fs::symlink_metadata(dir.join(".git")).is_ok() {
            return true;
        }
        no_git.insert(dir.to_path_buf());
    }
    false
}

/// Finds the nearest enclosing Git worktree root without spawning a `git` subprocess.
fn find_git_top(start: &Path) -> Option<PathBuf> {
    start
        .ancestors()
        .find(|dir| fs::symlink_metadata(dir.join(".git")).is_ok())
        .map(|dir| fastgate_base::path::canonical(dir).unwrap_or_else(|_| dir.to_path_buf()))
}

fn record_dir_entry(dir: &Path, out: &mut HashMap<PathBuf, PreCallEntry>) {
    if !out.contains_key(dir)
        && let Ok(lmeta) = fs::symlink_metadata(dir)
    {
        out.insert(dir.to_path_buf(), probe_pre_call_with_lmeta(dir, &lmeta));
    }
}

fn record_ancestor_dirs(path: &Path, out: &mut HashMap<PathBuf, PreCallEntry>) {
    for dir in path.ancestors().skip(1) {
        if out.contains_key(dir) {
            break;
        }
        if let Ok(lmeta) = fs::symlink_metadata(dir) {
            out.insert(dir.to_path_buf(), probe_pre_call_with_lmeta(dir, &lmeta));
        }
    }
}

fn snapshot_tree(root: &Path, excluded_dirs: &[PathBuf], out: &mut HashMap<PathBuf, PreCallEntry>) {
    let relevant: Vec<&PathBuf> = excluded_dirs
        .iter()
        .filter(|dir| dir.starts_with(root) && *dir != root)
        .collect();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if entry.file_name() == ".git" {
                continue;
            }
            let path = entry.path();
            if !relevant.is_empty() && relevant.iter().any(|ex| path.starts_with(ex)) {
                continue;
            }
            let Ok(lmeta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if lmeta.is_dir() && !lmeta.file_type().is_symlink() {
                stack.push(path.clone());
            }
            if lmeta.file_type().is_symlink() || lmeta.is_dir() || lmeta.is_file() {
                let entry = probe_pre_call_with_lmeta(&path, &lmeta);
                out.insert(path, entry);
            }
        }
    }
}

pub(super) fn probe_pre_call(path: &Path) -> PreCallEntry {
    match fs::symlink_metadata(path) {
        Ok(lmeta) => probe_pre_call_with_lmeta(path, &lmeta),
        Err(why) if is_absent(&why) => PreCallEntry::Absent,
        Err(_) => PreCallEntry::Unreadable,
    }
}

fn probe_pre_call_with_lmeta(path: &Path, lmeta: &fs::Metadata) -> PreCallEntry {
    if lmeta.file_type().is_symlink() {
        let (Ok(link_id), Ok(target)) = (Identity::from_path(path, lmeta), fs::read_link(path))
        else {
            return PreCallEntry::Unreadable;
        };
        let target = target.to_string_lossy().into_owned();
        return match fs::metadata(path) {
            Ok(tm) if tm.is_file() => Identity::from_path(path, &tm)
                .map(|stat| PreCallEntry::File {
                    link: Some((link_id, target)),
                    stat,
                })
                .unwrap_or(PreCallEntry::Unreadable),
            _ => PreCallEntry::Link { link_id, target },
        };
    }
    if lmeta.is_dir() {
        return Identity::from_path(path, lmeta)
            .map(PreCallEntry::Dir)
            .unwrap_or(PreCallEntry::Unreadable);
    }
    if lmeta.is_file() {
        return Identity::from_path(path, lmeta)
            .map(|stat| PreCallEntry::File { link: None, stat })
            .unwrap_or(PreCallEntry::Unreadable);
    }
    Identity::from_path(path, lmeta)
        .map(PreCallEntry::Other)
        .unwrap_or(PreCallEntry::Unreadable)
}
