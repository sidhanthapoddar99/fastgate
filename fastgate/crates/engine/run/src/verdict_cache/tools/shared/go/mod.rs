//! Pre-run `go list -deps -test -json=...` proofs shared locally with `GoRunner` and from a
//! coordinator to its workers.
//!
//! Every proof is bracketed around the `go list` invocation: `pre_stamp` walks the candidate tree
//! in a single pass before `go list` starts, and `finish_proof` confirms after `go list` returns
//! that every mutable package, control file and embedded subdirectory was covered before the run
//! and still matches afterwards. Recently modified files include a SHA-256 content digest so even
//! a same-size in-place edit within one kernel timestamp tick invalidates the proof.

mod stamp;
mod walk;

use super::{ToolIdentity, key_digest, resolve_tool};
use crate::language::{Settles, ToolQuery};
use fastgate_store::CaseKeys;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use stamp::{DirKind, DirStamp, FileStamp, now_unix_secs, verify_dir, verify_file_opt};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use walk::{Budget, PreWalk};

/// Cap on cumulative serialized bytes across a whole `SharedMetadata` bundle (safely below the
/// worker's 32 MiB read cap).
pub(super) const MAX_BUNDLE_BYTES: usize = 24 << 20;

type FileStamps = Vec<(PathBuf, Option<FileStamp>)>;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::verdict_cache::tools) struct SharedGoEntry {
    key_digest: String,
    cwd_canonical: PathBuf,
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

#[derive(Deserialize, Default)]
#[serde(rename_all = "PascalCase", default)]
struct GoPackageView {
    dir: PathBuf,
    standard: bool,
    module: Option<GoModuleView>,
    embed_files: Vec<String>,
    test_embed_files: Vec<String>,
    xtest_embed_files: Vec<String>,
    embed_patterns: Vec<String>,
    test_embed_patterns: Vec<String>,
    xtest_embed_patterns: Vec<String>,
}

impl GoPackageView {
    fn has_embeds(&self) -> bool {
        !self.embed_files.is_empty()
            || !self.test_embed_files.is_empty()
            || !self.xtest_embed_files.is_empty()
            || !self.embed_patterns.is_empty()
            || !self.test_embed_patterns.is_empty()
            || !self.xtest_embed_patterns.is_empty()
    }
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "PascalCase", default)]
struct GoModuleView {
    go_mod: PathBuf,
}

/// Snapshot captured before `go list` spawns, in a single pass over the candidate directories.
pub(in crate::verdict_cache::tools) struct PreStamp {
    key_digest: String,
    cwd_canonical: PathBuf,
    tool: ToolIdentity,
    settlers: Vec<SettlerStamp>,
    modcache: Option<PathBuf>,
    files: BTreeMap<PathBuf, Option<FileStamp>>,
    dirs: BTreeMap<PathBuf, DirStamp>,
    embed_trees: BTreeMap<PathBuf, Option<Vec<DirStamp>>>,
    budget: Budget,
}

pub(super) fn is_go_list(query: &ToolQuery) -> bool {
    let go = Path::new(&query.program)
        .file_stem()
        .and_then(|s| s.to_str())
        .is_some_and(|stem| stem.eq_ignore_ascii_case("go"));
    go && parse_patterns(&query.args).is_some()
}

/// Takes a single-pass pre-run snapshot before `go list` executes.
pub(super) fn pre_stamp(
    keys: &CaseKeys,
    query: &ToolQuery,
    (effective, launched): (&[(OsString, OsString)], &BTreeMap<String, String>),
    settled_by: &[Settles],
    ask_settler: &dyn Fn(&ToolQuery) -> Option<String>,
) -> Option<PreStamp> {
    let patterns = parse_patterns(&query.args)?;
    let cwd_canonical = fastgate_base::path::canonical(&query.cwd).ok()?;
    let tool = resolve_tool(query, launched)?;
    let (settlers, go_env) = collect_settlers(keys, settled_by, ask_settler)?;
    let gomod = go_mod_path(&go_env);
    let gowork = go_work_path(&go_env);
    if (gomod.is_none() && gowork.is_none()) || has_external_goflags(&go_env) {
        return None;
    }
    let modcache = canonical_non_empty(go_env.get("GOMODCACHE").map(String::as_str));
    let mut walk = PreWalk::new(now_unix_secs());
    walk.stamp_control(gomod.as_deref(), gowork.as_deref(), &go_env)?;
    for pattern in patterns {
        match pattern_root(&cwd_canonical, pattern)? {
            PatternTarget::Recursive(root) => walk.walk_go_tree(&root, true)?,
            PatternTarget::Single(dir) => walk.stamp_single_dir(&dir)?,
        }
    }
    Some(PreStamp {
        key_digest: key_digest(keys, query, effective),
        cwd_canonical,
        tool,
        settlers,
        modcache,
        files: walk.files,
        dirs: walk.dirs,
        embed_trees: walk.embed_trees,
        budget: walk.budget,
    })
}

/// Validates `answer` against `pre` and re-verifies every kept stamp after `go list` completes.
/// Any file, directory or tool edit before or during `go list` refuses proof creation.
pub(super) fn finish_proof(
    mut pre: PreStamp,
    query: &ToolQuery,
    launched: &BTreeMap<String, String>,
    answer: &str,
) -> Option<SharedGoEntry> {
    pre.budget.charge(0, answer.len())?;
    let packages: Vec<GoPackageView> = serde_json::Deserializer::from_str(answer)
        .into_iter::<GoPackageView>()
        .collect::<Result<_, _>>()
        .ok()?;
    let mut has_mutable = false;
    let mut embed_dirs: BTreeMap<PathBuf, DirStamp> = BTreeMap::new();
    for pkg in &packages {
        if pkg.standard || pkg.dir.as_os_str().is_empty() {
            continue;
        }
        let real_dir = non_symlink_canonical(&pkg.dir)?;
        if pre
            .modcache
            .as_deref()
            .is_some_and(|cache| real_dir.starts_with(cache))
        {
            continue;
        }
        has_mutable = true;
        // Every mutable package and its go.mod must already have been stamped before `go list`.
        if !matches!(
            pre.dirs.get(&real_dir).map(|d| d.kind),
            Some(DirKind::Package | DirKind::Vendor)
        ) {
            return None;
        }
        if let Some(module) = &pkg.module
            && !module.go_mod.as_os_str().is_empty()
            && !has_stamped_file(&pre.files, &module.go_mod)
        {
            return None;
        }
        if pkg.has_embeds() {
            let subtree = pre.embed_trees.get(&real_dir)?.as_ref()?;
            for dir in subtree {
                if !embed_dirs.contains_key(&dir.path) {
                    pre.budget.charge_dir_stamp(dir)?;
                    embed_dirs.insert(dir.path.clone(), dir.clone());
                }
            }
        }
    }
    if !has_mutable {
        return None;
    }
    let mut dirs: Vec<DirStamp> = pre.dirs.into_values().collect();
    dirs.extend(embed_dirs.into_values());
    let entry = SharedGoEntry {
        key_digest: pre.key_digest,
        cwd_canonical: pre.cwd_canonical,
        tool: pre.tool,
        settlers: pre.settlers,
        files: pre.files.into_iter().collect(),
        dirs,
        answer: answer.to_owned(),
    };
    // Confirm nothing changed between `pre_stamp` and completion of `go list`.
    if !entry.verify_local(query, launched) {
        return None;
    }
    Some(entry)
}

pub(super) fn verify(
    keys: &CaseKeys,
    entry: &SharedGoEntry,
    query: &ToolQuery,
    launched: &BTreeMap<String, String>,
    settled_by: &[Settles],
    ask_settler: &dyn Fn(&ToolQuery) -> Option<String>,
) -> bool {
    if !verify_settlers(keys, &entry.settlers, settled_by, ask_settler) {
        return false;
    }
    entry.verify_local(query, launched)
}

impl SharedGoEntry {
    pub(super) fn key_digest(&self) -> &str {
        &self.key_digest
    }

    pub(super) fn answer(&self) -> &str {
        &self.answer
    }

    /// Re-verifies cwd, tool identity, control files and every stamped directory (including
    /// racy-file content hashes and embed subtrees) against the current filesystem.
    pub(in crate::verdict_cache::tools) fn verify_local(
        &self,
        query: &ToolQuery,
        launched: &BTreeMap<String, String>,
    ) -> bool {
        if fastgate_base::path::canonical(&query.cwd).ok().as_ref() != Some(&self.cwd_canonical) {
            return false;
        }
        if resolve_tool(query, launched).as_ref() != Some(&self.tool) {
            return false;
        }
        self.files
            .iter()
            .all(|(path, expected)| verify_file_opt(path, expected.as_ref()))
            && self.dirs.iter().all(verify_dir)
    }

    pub(super) fn estimated_bytes(&self) -> usize {
        self.answer.len()
            + self.files.len().saturating_mul(192)
            + self.dirs.iter().fold(0usize, |acc, dir| {
                acc.saturating_add(160)
                    .saturating_add(dir.files.len().saturating_mul(160))
                    .saturating_add(
                        dir.child_dirs
                            .as_ref()
                            .map_or(0, |kids| kids.len().saturating_mul(32)),
                    )
            })
    }
}

fn non_symlink_canonical(path: &Path) -> Option<PathBuf> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if meta.file_type().is_symlink() {
        return None;
    }
    fastgate_base::path::canonical(path).ok()
}

fn has_stamped_file(files: &BTreeMap<PathBuf, Option<FileStamp>>, path: &Path) -> bool {
    if files.contains_key(path) {
        return true;
    }
    canonical_parent_join(path).is_some_and(|norm| files.contains_key(&norm))
}

fn canonical_parent_join(path: &Path) -> Option<PathBuf> {
    let parent = fastgate_base::path::canonical(path.parent()?).ok()?;
    Some(parent.join(path.file_name()?))
}

enum PatternTarget {
    Recursive(PathBuf),
    Single(PathBuf),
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

fn pattern_root(cwd: &Path, pattern: &str) -> Option<PatternTarget> {
    if pattern == "..." || pattern == "./..." {
        return Some(PatternTarget::Recursive(cwd.to_owned()));
    }
    if pattern == "." {
        return Some(PatternTarget::Single(cwd.to_owned()));
    }
    let rest = pattern.strip_prefix("./")?;
    if pattern.contains("...") {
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
        return Some(PatternTarget::Recursive(prefix));
    }
    let mut dir = cwd.to_owned();
    for part in rest.split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            return None;
        }
        dir.push(part);
    }
    Some(PatternTarget::Single(dir))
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
    path.is_file()
        .then(|| canonical_parent_join(&path).unwrap_or(path))
}

fn go_work_path(go_env: &BTreeMap<String, String>) -> Option<PathBuf> {
    let raw = go_env.get("GOWORK").map(String::as_str).unwrap_or("");
    if raw.is_empty() || raw == "off" {
        return None;
    }
    let path = PathBuf::from(raw);
    path.is_file()
        .then(|| canonical_parent_join(&path).unwrap_or(path))
}

fn has_external_goflags(go_env: &BTreeMap<String, String>) -> bool {
    let flags = go_env.get("GOFLAGS").map(String::as_str).unwrap_or("");
    flags.contains("modfile") || flags.contains("overlay")
}

fn canonical_non_empty(path: Option<&str>) -> Option<PathBuf> {
    let raw = path.filter(|value| !value.is_empty())?;
    fastgate_base::path::canonical(raw).ok()
}

#[cfg(test)]
#[path = "../go_tests.rs"]
mod tests;
