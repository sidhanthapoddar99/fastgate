//! Pre-run `go list -deps -test -json=...` answers shared from a coordinator to its workers.
//!
//! Each entry is keyed by the store's HMAC over the query and effective environment, the resolved
//! `go` executable identity, the counted `go version` and `go env -json` answers, every module,
//! workspace and vendor control file, every mutable package folder and every direct file inside it
//! (including Git-ignored files edited in place), any embedded files and their folders, and every
//! directory walked by a recursive `...` pattern. Any mismatch or unreadable path refuses reuse.

use super::{ToolIdentity, key_digest, resolve_tool};
use crate::language::{Settles, ToolQuery};
use fastgate_base::fs::inspect::Identity;
use fastgate_store::CaseKeys;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

/// Cap on stamped files and directories in one shared Go entry so a huge tree refuses cleanly.
const MAX_STAMPS: usize = 50_000;

type FileStamps = Vec<(PathBuf, Option<FileStamp>)>;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SharedGoEntry {
    key_digest: String,
    tool: ToolIdentity,
    settlers: Vec<SettlerStamp>,
    files: FileStamps,
    dirs: Vec<DirStamp>,
    answer: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SettlerStamp {
    program: String,
    args: Vec<String>,
    cwd: PathBuf,
    digest: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
enum FileStamp {
    Plain(Identity),
    Symlink {
        link: Identity,
        target: PathBuf,
        target_id: Identity,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum DirKind {
    /// A mutable package folder: every direct non-directory entry (including ignored files).
    Package,
    /// A non-package folder walked by a `...` pattern: child directories and direct `.go`/`go.mod`.
    Search,
    /// An embed ancestor or `vendor` folder checked for entry additions or removals.
    FolderOnly,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DirStamp {
    path: PathBuf,
    kind: DirKind,
    identity: Option<Identity>,
    child_dirs: Option<Vec<String>>,
    files: Vec<(String, FileStamp)>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "PascalCase", default)]
struct GoPackageView {
    dir: PathBuf,
    standard: bool,
    module: Option<GoModuleView>,
    embed_files: Vec<String>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "PascalCase", default)]
struct GoModuleView {
    go_mod: PathBuf,
}

pub(super) fn is_go_list(query: &ToolQuery) -> bool {
    let go = Path::new(&query.program)
        .file_stem()
        .and_then(|s| s.to_str())
        .is_some_and(|stem| stem.eq_ignore_ascii_case("go"));
    go && parse_patterns(&query.args).is_some()
}

pub(super) fn prepare(
    keys: &CaseKeys,
    query: &ToolQuery,
    (effective, launched): (&[(OsString, OsString)], &BTreeMap<String, String>),
    settled_by: &[Settles],
    ask_settler: &dyn Fn(&ToolQuery) -> Option<String>,
    answer: &str,
) -> Option<SharedGoEntry> {
    let patterns = parse_patterns(&query.args)?;
    let tool = resolve_tool(query, launched)?;
    let (settlers, go_env) = collect_settlers(keys, settled_by, ask_settler)?;
    let gomod = go_mod_path(&go_env);
    let gowork = go_work_path(&go_env);
    if (gomod.is_none() && gowork.is_none()) || has_external_goflags(&go_env) {
        return None;
    }
    let packages: Vec<GoPackageView> = serde_json::Deserializer::from_str(answer)
        .into_iter::<GoPackageView>()
        .collect::<Result<_, _>>()
        .ok()?;
    let modcache = canonical_non_empty(go_env.get("GOMODCACHE").map(String::as_str));
    let mut plan = StampPlan::default();
    plan.collect_control(gomod.as_deref(), gowork.as_deref(), &packages);
    plan.collect_packages(&packages, modcache.as_deref())?;
    if plan.package_dirs.is_empty() {
        return None;
    }
    for pattern in patterns {
        if let Some(root) = recursive_root(&query.cwd, pattern)? {
            plan.walk_recursive(&root, true)?;
        }
    }
    let (files, dirs) = plan.freeze()?;
    Some(SharedGoEntry {
        key_digest: key_digest(keys, query, effective),
        tool,
        settlers,
        files,
        dirs,
        answer: answer.to_owned(),
    })
}

pub(super) fn verify(
    keys: &CaseKeys,
    entry: &SharedGoEntry,
    query: &ToolQuery,
    launched: &BTreeMap<String, String>,
    settled_by: &[Settles],
    ask_settler: &dyn Fn(&ToolQuery) -> Option<String>,
) -> bool {
    if resolve_tool(query, launched).as_ref() != Some(&entry.tool) {
        return false;
    }
    if !verify_settlers(keys, &entry.settlers, settled_by, ask_settler) {
        return false;
    }
    entry
        .files
        .iter()
        .all(|(path, expected)| stamp_file_opt(path) == Some(expected.clone()))
        && entry.dirs.iter().all(verify_dir)
}

impl SharedGoEntry {
    pub(super) fn key_digest(&self) -> &str {
        &self.key_digest
    }

    pub(super) fn answer(&self) -> &str {
        &self.answer
    }
}

fn parse_patterns(args: &[String]) -> Option<Vec<&str>> {
    if args.first().map(String::as_str) != Some("list") {
        return None;
    }
    let mut has_json = false;
    let mut patterns = Vec::new();
    let mut after_sep = false;
    for arg in &args[1..] {
        if !after_sep && arg == "--" {
            after_sep = true;
            continue;
        }
        if !after_sep && arg.starts_with('-') {
            if arg == "-deps" || arg == "-test" {
                continue;
            }
            if arg.starts_with("-json=") {
                has_json = true;
                continue;
            }
            return None;
        }
        patterns.push(arg.as_str());
    }
    if !has_json {
        return None;
    }
    if patterns.is_empty() {
        patterns.push(".");
    }
    Some(patterns)
}

fn settler_digest(keys: &CaseKeys, counted: &str) -> String {
    let raw: [u8; 32] = Sha256::digest(counted.as_bytes()).into();
    fastgate_base::hex::encode(keys.for_result(&raw))
}

fn collect_settlers(
    keys: &CaseKeys,
    settled_by: &[Settles],
    ask_settler: &dyn Fn(&ToolQuery) -> Option<String>,
) -> Option<(Vec<SettlerStamp>, BTreeMap<String, String>)> {
    if settled_by.is_empty() {
        return None;
    }
    let mut settlers = Vec::with_capacity(settled_by.len());
    let mut go_env = None;
    for by in settled_by {
        let raw = ask_settler(&by.query)?;
        if by.query.args == ["env", "-json"] {
            go_env = Some(serde_json::from_str::<BTreeMap<String, String>>(&raw).ok()?);
        }
        settlers.push(SettlerStamp {
            program: by.query.program.clone(),
            args: by.query.args.clone(),
            cwd: by.query.cwd.clone(),
            digest: settler_digest(keys, &(by.counted)(&raw)),
        });
    }
    Some((settlers, go_env?))
}

fn verify_settlers(
    keys: &CaseKeys,
    expected: &[SettlerStamp],
    settled_by: &[Settles],
    ask_settler: &dyn Fn(&ToolQuery) -> Option<String>,
) -> bool {
    if expected.is_empty() || expected.len() != settled_by.len() {
        return false;
    }
    expected.iter().all(|stamp| {
        let Some(by) = settled_by.iter().find(|by| {
            by.query.program == stamp.program
                && by.query.args == stamp.args
                && by.query.cwd == stamp.cwd
        }) else {
            return false;
        };
        ask_settler(&by.query)
            .is_some_and(|raw| settler_digest(keys, &(by.counted)(&raw)) == stamp.digest)
    })
}

fn go_mod_path(go_env: &BTreeMap<String, String>) -> Option<PathBuf> {
    let raw = go_env.get("GOMOD").map(String::as_str).unwrap_or("");
    if raw.is_empty() || raw == "/dev/null" || raw.eq_ignore_ascii_case("NUL") {
        return None;
    }
    let path = PathBuf::from(raw);
    path.is_file().then_some(path)
}

fn go_work_path(go_env: &BTreeMap<String, String>) -> Option<PathBuf> {
    let raw = go_env.get("GOWORK").map(String::as_str).unwrap_or("");
    if raw.is_empty() || raw == "off" {
        return None;
    }
    let path = PathBuf::from(raw);
    path.is_file().then_some(path)
}

fn has_external_goflags(go_env: &BTreeMap<String, String>) -> bool {
    let flags = go_env.get("GOFLAGS").map(String::as_str).unwrap_or("");
    flags.contains("modfile") || flags.contains("overlay")
}

fn canonical_non_empty(path: Option<&str>) -> Option<PathBuf> {
    let raw = path.filter(|value| !value.is_empty())?;
    fastgate_base::path::canonical(raw).ok()
}

/// Returns `Ok(None)` for a non-recursive pattern, `Ok(Some(root))` for a safe relative recursive
/// pattern, or `None` (refuse) for a non-relative or parent-escaping recursive pattern.
fn recursive_root(cwd: &Path, pattern: &str) -> Option<Option<PathBuf>> {
    if !pattern.contains("...") {
        return Some(None);
    }
    if pattern == "..." || pattern == "./..." {
        return Some(Some(cwd.to_owned()));
    }
    let rest = pattern.strip_prefix("./")?;
    let mut prefix = cwd.to_owned();
    for part in rest.split('/') {
        if part.contains("...") {
            break;
        }
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            return None;
        }
        prefix.push(part);
    }
    Some(Some(prefix))
}

#[derive(Default)]
struct StampPlan {
    files: BTreeSet<PathBuf>,
    package_dirs: BTreeSet<PathBuf>,
    search_dirs: BTreeSet<PathBuf>,
    /// Directories whose child directory names must be checked (visited during a `...` walk).
    track_children: BTreeSet<PathBuf>,
    folder_only: BTreeSet<PathBuf>,
}

impl StampPlan {
    fn collect_control(
        &mut self,
        gomod: Option<&Path>,
        gowork: Option<&Path>,
        packages: &[GoPackageView],
    ) {
        if let Some(gomod) = gomod {
            self.add_module_files(gomod);
        }
        if let Some(work) = gowork {
            let mut sum = work.as_os_str().to_owned();
            sum.push(".sum");
            self.files.insert(work.to_owned());
            self.files.insert(PathBuf::from(sum));
            if let Some(parent) = work.parent() {
                self.add_vendor_files(parent);
            }
        }
        for pkg in packages {
            if let Some(module) = &pkg.module
                && !module.go_mod.as_os_str().is_empty()
            {
                self.add_module_files(&module.go_mod);
            }
        }
    }

    fn add_module_files(&mut self, gomod: &Path) {
        self.files.insert(gomod.to_owned());
        if let Some(parent) = gomod.parent() {
            self.files.insert(parent.join("go.sum"));
            self.add_vendor_files(parent);
        }
    }

    fn add_vendor_files(&mut self, root: &Path) {
        let vendor = root.join("vendor");
        self.files.insert(vendor.join("modules.txt"));
        self.folder_only.insert(vendor);
    }

    fn collect_packages(
        &mut self,
        packages: &[GoPackageView],
        modcache: Option<&Path>,
    ) -> Option<()> {
        for pkg in packages {
            if pkg.standard || pkg.dir.as_os_str().is_empty() {
                continue;
            }
            if let Some(cache) = modcache
                && let Ok(real) = fastgate_base::path::canonical(&pkg.dir)
                && real.starts_with(cache)
            {
                continue;
            }
            self.package_dirs.insert(pkg.dir.clone());
            for rel in &pkg.embed_files {
                let full = pkg.dir.join(rel);
                self.files.insert(full.clone());
                let mut cur = full.parent();
                while let Some(dir) = cur {
                    if dir == pkg.dir {
                        break;
                    }
                    self.folder_only.insert(dir.to_owned());
                    cur = dir.parent();
                }
            }
        }
        Some(())
    }

    fn walk_recursive(&mut self, dir: &Path, is_root: bool) -> Option<()> {
        let meta = std::fs::symlink_metadata(dir).ok()?;
        if !meta.is_dir() || meta.file_type().is_symlink() {
            return None;
        }
        if !is_root && dir.join("go.mod").exists() {
            self.search_dirs.insert(dir.to_owned());
            return Some(());
        }
        self.track_children.insert(dir.to_owned());
        if !self.package_dirs.contains(dir) {
            self.search_dirs.insert(dir.to_owned());
        }
        if self.package_dirs.len() + self.search_dirs.len() > MAX_STAMPS {
            return None;
        }
        let entries = std::fs::read_dir(dir).ok()?;
        let mut children = Vec::new();
        for entry in entries {
            let entry = entry.ok()?;
            let name = entry.file_name().into_string().ok()?;
            let path = entry.path();
            let meta = std::fs::symlink_metadata(&path).ok()?;
            if meta.file_type().is_symlink() {
                if std::fs::metadata(&path).is_ok_and(|target| target.is_dir()) {
                    return None;
                }
                continue;
            }
            if meta.is_dir() && !skip_go_dir(&name) {
                children.push(path);
            }
        }
        children.sort();
        for child in children {
            self.walk_recursive(&child, false)?;
        }
        Some(())
    }

    fn freeze(self) -> Option<(FileStamps, Vec<DirStamp>)> {
        let mut files = Vec::with_capacity(self.files.len());
        let mut count = 0usize;
        for path in self.files {
            files.push((path.clone(), stamp_file_opt(&path)?));
            count += 1;
            if count > MAX_STAMPS {
                return None;
            }
        }
        let mut all_dirs: BTreeMap<PathBuf, DirKind> = BTreeMap::new();
        for dir in self.folder_only {
            all_dirs.insert(dir, DirKind::FolderOnly);
        }
        for dir in self.search_dirs {
            all_dirs.insert(dir, DirKind::Search);
        }
        for dir in self.package_dirs {
            all_dirs.insert(dir, DirKind::Package);
        }
        let mut dirs = Vec::with_capacity(all_dirs.len());
        for (path, kind) in all_dirs {
            let track_kids = self.track_children.contains(&path);
            let stamp = snapshot_dir(&path, kind, track_kids)?;
            count += 1 + stamp.files.len();
            if count > MAX_STAMPS {
                return None;
            }
            dirs.push(stamp);
        }
        Some((files, dirs))
    }
}

fn skip_go_dir(name: &str) -> bool {
    name.starts_with('.') || name.starts_with('_') || name == "testdata" || name == "vendor"
}

fn stamp_file_opt(path: &Path) -> Option<Option<FileStamp>> {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(why) if why.kind() == ErrorKind::NotFound => return Some(None),
        Err(_) => return None,
    };
    Some(Some(stamp_entry(path, &meta)?))
}

fn stamp_entry(path: &Path, meta: &std::fs::Metadata) -> Option<FileStamp> {
    if meta.file_type().is_symlink() {
        let link = Identity::from_path(path, meta).ok()?;
        let target = fastgate_base::path::canonical(path).ok()?;
        let target_meta = std::fs::metadata(&target).ok()?;
        if !target_meta.is_file() {
            return None;
        }
        let target_id = Identity::from_path(&target, &target_meta).ok()?;
        Some(FileStamp::Symlink {
            link,
            target,
            target_id,
        })
    } else if meta.is_file() {
        Some(FileStamp::Plain(Identity::from_path(path, meta).ok()?))
    } else {
        None
    }
}

fn snapshot_dir(path: &Path, kind: DirKind, track_children: bool) -> Option<DirStamp> {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(why) if why.kind() == ErrorKind::NotFound && kind == DirKind::FolderOnly => {
            return Some(DirStamp {
                path: path.to_owned(),
                kind,
                identity: None,
                child_dirs: None,
                files: Vec::new(),
            });
        }
        Err(_) => return None,
    };
    if !meta.is_dir() || meta.file_type().is_symlink() {
        return None;
    }
    let identity = Some(Identity::from_path(path, &meta).ok()?);
    let mut child_dirs = (track_children || kind == DirKind::FolderOnly).then(Vec::new);
    let mut files = Vec::new();
    for entry in std::fs::read_dir(path).ok()? {
        let entry = entry.ok()?;
        let name = entry.file_name().into_string().ok()?;
        let entry_path = entry.path();
        let entry_meta = std::fs::symlink_metadata(&entry_path).ok()?;
        if kind == DirKind::FolderOnly {
            if let Some(names) = &mut child_dirs {
                names.push(name);
            }
            continue;
        }
        if entry_meta.is_dir() && !entry_meta.file_type().is_symlink() {
            if let Some(names) = &mut child_dirs
                && !skip_go_dir(&name)
            {
                names.push(name);
            }
            continue;
        }
        if entry_meta.file_type().is_symlink()
            && std::fs::metadata(&entry_path).is_ok_and(|target| target.is_dir())
        {
            return None;
        }
        let keep = match kind {
            DirKind::Package => true,
            DirKind::Search => name.ends_with(".go") || name == "go.mod",
            DirKind::FolderOnly => false,
        };
        if keep {
            files.push((name, stamp_entry(&entry_path, &entry_meta)?));
        }
    }
    if let Some(names) = &mut child_dirs {
        names.sort();
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));
    Some(DirStamp {
        path: path.to_owned(),
        kind,
        identity,
        child_dirs,
        files,
    })
}

fn verify_dir(expected: &DirStamp) -> bool {
    let track_children = expected.child_dirs.is_some();
    snapshot_dir(&expected.path, expected.kind, track_children).as_ref() == Some(expected)
}

#[cfg(test)]
#[path = "go_tests.rs"]
mod tests;
