//! Discovering first-party packages and capturing each file's identity before Cargo starts.

use super::inputs::walk::{Listed, in_output, list_git_files};
use super::record::steady::PathWalk;
use crate::cargo_files;
use crate::metadata::runner::Dependency;
use fastgate_base::fs::file::is_absent;
use fastgate_base::fs::inspect::Identity;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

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

pub(super) type Snapshot = HashMap<PathBuf, PreCallEntry>;

/// What a run's snapshot covers: its invocation, workspace, package folders and output folders.
type Covered = (String, PathBuf, BTreeSet<PathBuf>, Vec<PathBuf>);

static RUN_SNAPSHOT: Mutex<Option<(Covered, Arc<Snapshot>)>> = Mutex::new(None);

/// The first-party packages of a workspace.
#[derive(Default)]
pub(super) struct FirstParty {
    pub roots: BTreeSet<PathBuf>,
    /// The folder and the name of each package that the metadata lists, by its ID.
    pub packages: HashMap<String, (PathBuf, String)>,
    /// What each package depends on, by its folder: the name its code uses, and the package.
    uses: HashMap<PathBuf, Vec<(String, String)>>,
    /// The folder and the name of each package with `links`, whose build script others can read.
    linked: HashMap<PathBuf, String>,
    /// The listed packages that use a package by its folder, and whether only their tests do.
    users: HashMap<PathBuf, Vec<(PathBuf, bool)>>,
}

/// One package as the metadata lists it.
pub(super) struct Member<'a> {
    pub id: &'a str,
    pub name: &'a str,
    pub manifest: &'a Path,
    pub links: bool,
    pub dependencies: &'a [Dependency],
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
    real(p)
}

pub(super) fn real(path: &Path) -> PathBuf {
    fastgate_base::path::canonical(path).unwrap_or_else(|_| path.to_path_buf())
}

impl FirstParty {
    /// Every first-party package root: the packages that the metadata lists, all external path
    /// dependencies below them, and the workspace's `[patch]` path overrides.
    pub(super) fn of<'a>(raw_ws: &Path, listed: impl Iterator<Item = Member<'a>>) -> Self {
        let ws_canon = real(raw_ws);
        let mut found = Self::default();
        let mut visited = HashSet::new();
        let mut pending = patch_paths(&ws_canon);
        for member in listed {
            if let Some(dir) = member.manifest.parent() {
                let dir = canonical_member(raw_ws, &ws_canon, dir);
                let package = (dir.clone(), member.name.to_owned());
                found.packages.insert(member.id.to_owned(), package);
                found.roots.insert(dir.clone());
                if member.links {
                    found.linked.insert(dir.clone(), member.name.to_owned());
                }
                let uses = member.dependencies.iter().map(|dep| {
                    let name = dep.rename.as_ref().unwrap_or(&dep.name);
                    (name.replace('-', "_"), dep.name.clone())
                });
                found.uses.insert(dir.clone(), uses.collect());
                for dep in member.dependencies {
                    let Some(path) = &dep.path else { continue };
                    let used = canonical_member(raw_ws, &ws_canon, path);
                    let tests_only = dep.kind.as_deref() == Some("dev");
                    let users = found.users.entry(used.clone()).or_default();
                    users.push((dir.clone(), tests_only));
                    pending.push(used);
                }
                visited.insert(dir);
            }
        }
        while let Some(dir) = pending.pop() {
            found.roots.insert(dir.clone());
            if !visited.insert(dir.clone()) {
                continue;
            }
            let Ok(Some(doc)) = crate::inputs::document(&dir.join("Cargo.toml")) else {
                continue;
            };
            let package = |field| doc.get("package")?.get(field)?.as_str();
            if let (Some(name), Some(_)) = (package("name"), package("links")) {
                found.linked.insert(dir.clone(), name.to_owned());
            }
            let uses = found.uses.entry(dir.clone()).or_default();
            for (name, entry) in cargo_files::dependencies(&doc) {
                let field = |field| entry.get(field).and_then(toml::Value::as_str);
                pending.extend(field("path").map(|path| real(&dir.join(path))));
                let package = field("package").unwrap_or(name);
                uses.push((name.replace('-', "_"), package.to_owned()));
            }
        }
        found
    }

    /// The package at `root`, when the build scripts of its dependents can read what its own
    /// script printed.
    pub(super) fn linked(&self, root: &Path) -> Option<&String> {
        self.linked.get(root)
    }

    /// The folders of the listed packages that Cargo compiles again after an edit of the one at
    /// `root`: those that use it, directly or through others. What only tests use goes no further.
    pub(super) fn users(&self, root: &Path) -> BTreeSet<PathBuf> {
        let mut users = BTreeSet::new();
        let mut seen = HashSet::from([root]);
        let mut pending = vec![root];
        while let Some(used) = pending.pop() {
            for (user, tests_only) in self.users.get(used).into_iter().flatten() {
                users.insert(user.clone());
                if !tests_only && seen.insert(user) {
                    pending.push(user);
                }
            }
        }
        users.remove(root);
        users
    }

    /// Whether the package at `dependent` uses one of `packages`, under the name `name` if given.
    pub(super) fn uses(
        &self,
        dependent: &Path,
        name: Option<&str>,
        packages: &BTreeSet<String>,
    ) -> bool {
        let uses = self.uses.get(dependent).into_iter().flatten();
        let mut named = uses.filter(|(used, _)| name.is_none_or(|name| name == used));
        named.any(|(_, package)| packages.contains(package))
    }
}

/// The folders that the workspace's `[patch]` tables put in place of a dependency.
pub(super) fn patch_paths(workspace: &Path) -> Vec<PathBuf> {
    let Ok(Some(doc)) = crate::inputs::document(&workspace.join("Cargo.toml")) else {
        return Vec::new();
    };
    cargo_files::patches(&doc)
        .filter_map(|(_, entry)| entry.get("path")?.as_str())
        .map(|path| real(&workspace.join(path)))
        .collect()
}

/// Takes the identity (device, inode, size, change time, mode) of every non-ignored file
/// and every enclosing directory in the first-party package roots before Cargo runs.
///
/// When `invocation` is non-empty, shares the snapshot once per run across every Cargo call in
/// the same process so multi-target runs walk the tree once rather than once per target. A
/// shared snapshot can predate what an earlier target of the run changed, so it only shows what
/// moved since; it never vouches that a file Cargo called fresh still holds a unit's inputs.
pub(super) fn snapshot_first_party(
    invocation: &str,
    build_dir: &Path,
    workspace_root: &Path,
    roots: &BTreeSet<PathBuf>,
    excluded_dirs: &[PathBuf],
) -> Arc<Snapshot> {
    let taken = || RUN_SNAPSHOT.lock().unwrap_or_else(PoisonError::into_inner);
    let covered = (
        invocation.to_owned(),
        workspace_root.to_path_buf(),
        roots.clone(),
        excluded_dirs.to_vec(),
    );
    if !invocation.is_empty()
        && let Some((other, entries)) = taken().as_ref()
        && *other == covered
    {
        return Arc::clone(entries);
    }
    let entries = build_snapshot(build_dir, workspace_root, roots, excluded_dirs);
    let entries = Arc::new(entries);
    if !invocation.is_empty() {
        *taken() = Some((covered, Arc::clone(&entries)));
    }
    entries
}

fn build_snapshot(
    build_dir: &Path,
    workspace_root: &Path,
    roots: &BTreeSet<PathBuf>,
    excluded_dirs: &[PathBuf],
) -> Snapshot {
    let mut out = HashMap::with_capacity(roots.len() * 32);
    // With no rules the walk only looks at each name on the way.
    let mut on_the_way = PathWalk::default();
    for extra in super::state::load_extra_inputs(build_dir, workspace_root) {
        on_the_way.steady(&extra);
        let entry = probe_pre_call(&extra);
        out.insert(extra, entry);
    }
    out.extend(on_the_way.into_entries());
    for name in ["Cargo.toml", "clippy.toml", ".clippy.toml"] {
        look_up(&workspace_root.join(name), &mut out);
    }
    if let Some(top) = find_git_top(workspace_root) {
        look_up(&top.join(".git/HEAD"), &mut out);
    }

    let mut git_roots: HashMap<PathBuf, Vec<&Path>> = HashMap::new();
    for root in roots {
        look_up(root, &mut out);
        match find_git_top(root) {
            Some(top) => git_roots.entry(top).or_default().push(root),
            None => snapshot_tree(root, excluded_dirs, &mut out),
        }
    }
    for (top, packages) in git_roots {
        let Ok(files) = list_git_files(&top) else {
            for root in packages {
                snapshot_tree(root, excluded_dirs, &mut out);
            }
            continue;
        };
        let packages: HashSet<&Path> = packages.into_iter().collect();
        for Listed { path, meta, .. } in files {
            let ours = path.starts_with(workspace_root)
                || path.ancestors().skip(1).any(|dir| packages.contains(dir));
            if !ours || in_output(&path, excluded_dirs) {
                continue;
            }
            if let Some(folder) = path.parent() {
                look_up(folder, &mut out);
            }
            if let Some(meta) = meta {
                let entry = probe_with(&path, &meta);
                out.insert(path, entry);
            }
        }
    }
    out
}

/// Finds the nearest enclosing Git worktree root without spawning a `git` subprocess.
fn find_git_top(start: &Path) -> Option<PathBuf> {
    start
        .ancestors()
        .find(|dir| fs::symlink_metadata(dir.join(".git")).is_ok())
        .map(real)
}

/// Looks at `path` and at each folder above it, up to the first that was looked at before.
fn look_up(path: &Path, out: &mut Snapshot) {
    for path in path.ancestors() {
        if out.contains_key(path) {
            break;
        }
        if let Ok(meta) = fs::symlink_metadata(path) {
            out.insert(path.to_path_buf(), probe_with(path, &meta));
        }
    }
}

fn snapshot_tree(root: &Path, excluded_dirs: &[PathBuf], out: &mut Snapshot) {
    let below = |dir: &&PathBuf| dir.starts_with(root) && *dir != root;
    let excluded: Vec<&PathBuf> = excluded_dirs.iter().filter(below).collect();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if entry.file_name() == ".git" || excluded.iter().any(|dir| path.starts_with(dir)) {
                continue;
            }
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.is_dir() {
                stack.push(path.clone());
            }
            let entry = probe_with(&path, &meta);
            out.insert(path, entry);
        }
    }
}

pub(super) fn probe_pre_call(path: &Path) -> PreCallEntry {
    match fs::symlink_metadata(path) {
        Ok(meta) => probe_with(path, &meta),
        Err(why) if is_absent(&why) => PreCallEntry::Absent,
        Err(_) => PreCallEntry::Unreadable,
    }
}

/// `meta` is of `path` itself, a link not followed.
fn probe_with(path: &Path, meta: &fs::Metadata) -> PreCallEntry {
    let Ok(id) = Identity::from_path(path, meta) else {
        return PreCallEntry::Unreadable;
    };
    if meta.is_dir() {
        return PreCallEntry::Dir(id);
    }
    if meta.is_file() {
        return PreCallEntry::File {
            link: None,
            stat: id,
        };
    }
    if !meta.is_symlink() {
        return PreCallEntry::Other(id);
    }
    let Ok(target) = fs::read_link(path) else {
        return PreCallEntry::Unreadable;
    };
    let target = target.to_string_lossy().into_owned();
    match fs::metadata(path) {
        Ok(file) if file.is_file() => match Identity::from_path(path, &file) {
            Ok(stat) => PreCallEntry::File {
                link: Some((id, target)),
                stat,
            },
            Err(_) => PreCallEntry::Unreadable,
        },
        _ => PreCallEntry::Link {
            link_id: id,
            target,
        },
    }
}
