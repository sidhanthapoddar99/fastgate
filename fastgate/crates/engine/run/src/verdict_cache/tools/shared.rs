//! Pre-run tool probe answers shared from a coordinator to its workers inside one run.
//!
//! Each entry is keyed by an HMAC-SHA256 digest (using the store's private `case-key`) over the
//! query and effective environment, the executable path found on `PATH` and its canonical target
//! with their file identities, and every selector/state file the answer depends on (or its
//! absence). Only managers whose selector files are completely covered (`mise`, `rustup`) and
//! non-script binaries are shared or stamp-verified across phases, positive answers only, with
//! matching state captured on both sides of the probe.

mod state;

use crate::language::ToolQuery;
use fastgate_base::fs::inspect::Identity;
use fastgate_store::CaseKeys;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use state::{
    append_manager_state, metadata_manifests, mise_state_files, resolve_guarded, rust_state_files,
    stamp_optional,
};
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::io::Read;
use std::path::{Path, PathBuf};

/// Version managers whose selector state is completely covered and may be shared pre-run.
const SUPPORTED_MANAGERS: [&str; 2] = ["mise", "rustup"];

/// All known version managers; any `<manager> which` probe that cannot be stamped prevents
/// before-snapshot handoff so workers re-check manager selection fresh.
const ALL_MANAGERS: [&str; 9] = [
    "asdf", "goenv", "jenv", "mise", "nodenv", "pyenv", "rbenv", "rustup", "volta",
];

/// Serializable set of pre-run tool probe answers captured by one coordinator.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SharedMetadata {
    entries: Vec<SharedEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SharedEntry {
    key_digest: String,
    tool: ToolIdentity,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    target_tool: Option<ToolIdentity>,
    files: Vec<(PathBuf, Option<Identity>)>,
    answer: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ToolIdentity {
    found_path: PathBuf,
    found_identity: Identity,
    resolved_path: PathBuf,
    resolved_identity: Identity,
}

/// Selector and binary state captured immediately before running a stampable tool probe, compared
/// against the post-probe state so a switch during the probe never pairs an old answer with a new
/// stamp.
pub(super) struct PreProbeState {
    tool: ToolIdentity,
    files: Vec<(PathBuf, Option<Identity>)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProbeKind {
    CargoMetadata,
    ManagerWhich,
    RustVersion,
}

impl SharedMetadata {
    /// Whether this bundle carries no shared answers.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Returns a matching shared answer if the keyed query/environment digest, resolved executable
    /// path and identity, and every watched file state all still hold.
    #[cfg(test)]
    pub(super) fn lookup(
        &self,
        keys: &CaseKeys,
        query: &ToolQuery,
        effective: &[(OsString, OsString)],
        launched: &BTreeMap<String, String>,
    ) -> Option<Result<String, String>> {
        self.lookup_entry(keys, query, effective, launched)
            .map(|(outcome, _)| outcome)
    }

    /// Like [`Self::lookup`], also returning the verified entry so a later phase in the same
    /// process can re-verify its binary and state stamps without spawning the tool again.
    pub(super) fn lookup_entry(
        &self,
        keys: &CaseKeys,
        query: &ToolQuery,
        effective: &[(OsString, OsString)],
        launched: &BTreeMap<String, String>,
    ) -> Option<(Result<String, String>, SharedEntry)> {
        classify_probe(query)?;
        let digest = key_digest(keys, query, effective);
        let entry = self.entries.iter().find(|e| e.key_digest == digest)?;
        verify_entry(entry, query, launched).then(|| (Ok(entry.answer.clone()), entry.clone()))
    }

    /// Like [`Self::lookup_entry`], applying the post-run eligibility rule ([`verify_tool_entry`],
    /// excluding `cargo metadata`) so workers with imported before-snapshots refresh workspace
    /// graphs after tests run just like local runs do.
    pub(super) fn lookup_post_run_entry(
        &self,
        keys: &CaseKeys,
        query: &ToolQuery,
        effective: &[(OsString, OsString)],
        launched: &BTreeMap<String, String>,
    ) -> Option<(Result<String, String>, SharedEntry)> {
        let digest = key_digest(keys, query, effective);
        let entry = self.entries.iter().find(|e| e.key_digest == digest)?;
        let outcome = verify_tool_entry(entry, query, launched)?;
        Some((outcome, entry.clone()))
    }

    /// Records a pre-run tool probe outcome when its executable and state files can be identified
    /// cleanly. Script wrappers, unsupported managers, Go probes, and negative answers are never
    /// recorded.
    #[cfg(test)]
    pub(super) fn record(
        &mut self,
        keys: &CaseKeys,
        query: &ToolQuery,
        effective: &[(OsString, OsString)],
        launched: &BTreeMap<String, String>,
        result: &Result<String, String>,
    ) {
        let pre = capture_pre_state(query, launched);
        if let Some(entry) = capture_entry(keys, query, effective, launched, result, pre.as_ref()) {
            self.push(entry);
        }
    }

    /// Stores a previously captured entry if its digest is not already present.
    pub(super) fn push(&mut self, entry: SharedEntry) {
        if self
            .entries
            .iter()
            .any(|e| e.key_digest == entry.key_digest)
        {
            return;
        }
        self.entries.push(entry);
    }
}

/// Whether failing to stamp `query` means a coordinator's before-snapshot cannot safely be handed
/// to workers (for example, a script wrapper around `rustc`/a manager, an unsupported manager such
/// as `rbenv`, Go version/env probes that depend on parent `go.work`, or a container daemon).
pub(super) fn blocks_before_handoff(query: &ToolQuery) -> bool {
    if matches!(
        classify_probe(query),
        Some(ProbeKind::RustVersion | ProbeKind::ManagerWhich)
    ) {
        return true;
    }
    let Some(stem) = Path::new(&query.program)
        .file_stem()
        .and_then(OsStr::to_str)
    else {
        return false;
    };
    if Path::new(&query.program).is_absolute()
        && query.args.len() == 2
        && query.args[0] == "which"
        && ALL_MANAGERS.iter().any(|m| stem.eq_ignore_ascii_case(m))
    {
        return true;
    }
    if stem.eq_ignore_ascii_case("go")
        && (query.args == ["version"]
            || (query.args.first().map(String::as_str) == Some("env")
                && query.args.iter().any(|a| a == "-json")))
    {
        return true;
    }
    matches!(stem.to_ascii_lowercase().as_str(), "docker" | "podman")
}

/// Captures binary and selector state immediately before running a stampable probe so
/// [`capture_entry`] can prove nothing shifted while the probe executed.
pub(super) fn capture_pre_state(
    query: &ToolQuery,
    launched: &BTreeMap<String, String>,
) -> Option<PreProbeState> {
    let kind = classify_probe(query)?;
    if kind == ProbeKind::CargoMetadata {
        return None;
    }
    let tool = resolve_tool(query, launched)?;
    if is_script(&tool.resolved_path) != Some(false) {
        return None;
    }
    let files = selector_state(kind, query, &tool, launched)?;
    Some(PreProbeState { tool, files })
}

/// Captures a stampable tool probe outcome (for coordinator sharing or post-run stamp
/// verification). Returns `None` for unsupported queries, script wrappers, negative answers,
/// mid-probe selector changes, or any path that is forbidden or cannot be cleanly identified.
pub(super) fn capture_entry(
    keys: &CaseKeys,
    query: &ToolQuery,
    effective: &[(OsString, OsString)],
    launched: &BTreeMap<String, String>,
    result: &Result<String, String>,
    pre: Option<&PreProbeState>,
) -> Option<SharedEntry> {
    let kind = classify_probe(query)?;
    let Ok(answer) = result else {
        return None;
    };
    let tool = resolve_tool(query, launched)?;
    if matches!(kind, ProbeKind::RustVersion | ProbeKind::ManagerWhich)
        && is_script(&tool.resolved_path) != Some(false)
    {
        return None;
    }
    let captured = capture_state(kind, query, &tool, launched, answer, pre)?;
    let key_digest = key_digest(keys, query, effective);
    Some(SharedEntry {
        key_digest,
        tool,
        target_tool: captured.target_tool,
        files: captured.files,
        answer: answer.clone(),
    })
}

/// Re-verifies a tool-probe stamp across phases in the same process. `cargo metadata` is excluded
/// because its graph depends on workspace files rather than only tool identity and settings.
pub(super) fn verify_tool_entry(
    entry: &SharedEntry,
    query: &ToolQuery,
    launched: &BTreeMap<String, String>,
) -> Option<Result<String, String>> {
    let kind = classify_probe(query)?;
    if kind == ProbeKind::CargoMetadata {
        return None;
    }
    verify_entry(entry, query, launched).then(|| Ok(entry.answer.clone()))
}

struct CapturedState {
    target_tool: Option<ToolIdentity>,
    files: Vec<(PathBuf, Option<Identity>)>,
}

fn selector_state(
    kind: ProbeKind,
    query: &ToolQuery,
    tool: &ToolIdentity,
    launched: &BTreeMap<String, String>,
) -> Option<Vec<(PathBuf, Option<Identity>)>> {
    let is_mise = Path::new(&tool.resolved_path)
        .file_stem()
        .and_then(OsStr::to_str)
        .is_some_and(|s| s.eq_ignore_ascii_case("mise"));
    match kind {
        ProbeKind::ManagerWhich => {
            let mut files = Vec::new();
            append_manager_state(&query.program, &query.cwd, launched, &mut files)?;
            Some(files)
        }
        ProbeKind::RustVersion => {
            let mut files = rust_state_files(&query.cwd, launched)?;
            if is_mise {
                files.extend(mise_state_files(&query.cwd, launched)?);
            }
            Some(files)
        }
        ProbeKind::CargoMetadata => Some(Vec::new()),
    }
}

fn capture_state(
    kind: ProbeKind,
    query: &ToolQuery,
    tool: &ToolIdentity,
    launched: &BTreeMap<String, String>,
    answer: &str,
    pre: Option<&PreProbeState>,
) -> Option<CapturedState> {
    match kind {
        ProbeKind::CargoMetadata => {
            let manifests = metadata_manifests(query, answer)?;
            if manifests.is_empty() {
                return None;
            }
            Some(CapturedState {
                target_tool: None,
                files: manifests,
            })
        }
        ProbeKind::ManagerWhich => {
            let pre = pre?;
            let chosen = PathBuf::from(answer.trim());
            if !chosen.is_absolute() {
                return None;
            }
            let target = resolve_path(chosen)?;
            let files = selector_state(kind, query, tool, launched)?;
            if pre.tool != *tool || pre.files != files {
                return None;
            }
            Some(CapturedState {
                target_tool: Some(target),
                files,
            })
        }
        ProbeKind::RustVersion => {
            let pre = pre?;
            let files = selector_state(kind, query, tool, launched)?;
            if pre.tool != *tool || pre.files != files {
                return None;
            }
            Some(CapturedState {
                target_tool: None,
                files,
            })
        }
    }
}

fn verify_entry(
    entry: &SharedEntry,
    query: &ToolQuery,
    launched: &BTreeMap<String, String>,
) -> bool {
    let Some(tool) = resolve_tool(query, launched) else {
        return false;
    };
    if tool != entry.tool {
        return false;
    }
    if let Some(expected) = &entry.target_tool
        && resolve_path(expected.found_path.clone()).as_ref() != Some(expected)
    {
        return false;
    }
    entry.files.iter().all(|(path, expected)| {
        stamp_optional(path).is_some_and(|(_, current)| current == *expected)
    })
}

fn classify_probe(query: &ToolQuery) -> Option<ProbeKind> {
    let stem = Path::new(&query.program)
        .file_stem()
        .and_then(OsStr::to_str)?;
    if stem.eq_ignore_ascii_case("cargo")
        && query.args.first().map(String::as_str) == Some("metadata")
    {
        return Some(ProbeKind::CargoMetadata);
    }
    if Path::new(&query.program).is_absolute()
        && query.args.len() == 2
        && query.args[0] == "which"
        && SUPPORTED_MANAGERS
            .iter()
            .any(|m| stem.eq_ignore_ascii_case(m))
    {
        return Some(ProbeKind::ManagerWhich);
    }
    if (stem.eq_ignore_ascii_case("cargo") || stem.eq_ignore_ascii_case("rustc"))
        && query.args == ["-vV"]
    {
        return Some(ProbeKind::RustVersion);
    }
    None
}

fn key_digest(keys: &CaseKeys, query: &ToolQuery, effective: &[(OsString, OsString)]) -> String {
    let mut hasher = Sha256::new();
    hash_bytes(&mut hasher, query.program.as_bytes());
    hash_bytes(&mut hasher, query.cwd.as_os_str().as_encoded_bytes());
    hash_len(&mut hasher, query.args.len());
    for arg in &query.args {
        hash_bytes(&mut hasher, arg.as_bytes());
    }
    hash_len(&mut hasher, effective.len());
    for (name, value) in effective {
        hash_bytes(&mut hasher, name.as_encoded_bytes());
        hash_bytes(&mut hasher, value.as_encoded_bytes());
    }
    let raw: [u8; 32] = hasher.finalize().into();
    fastgate_base::hex::encode(keys.for_result(&raw))
}

fn hash_len(hasher: &mut Sha256, len: usize) {
    hasher.update((len as u64).to_le_bytes());
}

fn hash_bytes(hasher: &mut Sha256, bytes: &[u8]) {
    hash_len(hasher, bytes.len());
    hasher.update(bytes);
}

fn resolve_tool(query: &ToolQuery, launched: &BTreeMap<String, String>) -> Option<ToolIdentity> {
    let path = launched.get("PATH").map(OsStr::new).unwrap_or_default();
    for candidate in fastgate_base::executable::candidates(&query.cwd, path, &query.program) {
        // Decline sharing without stating if any earlier candidate on PATH is forbidden or passes
        // through a forbidden symlink target.
        let resolved = resolve_guarded(&candidate)?;
        if fastgate_base::executable::is_executable(&resolved) {
            return resolve_path_with(candidate, resolved);
        }
    }
    None
}

fn resolve_path(found_path: PathBuf) -> Option<ToolIdentity> {
    let resolved_path = resolve_guarded(&found_path)?;
    resolve_path_with(found_path, resolved_path)
}

fn resolve_path_with(found_path: PathBuf, resolved_path: PathBuf) -> Option<ToolIdentity> {
    if fastgate_base::forbidden(&found_path) || fastgate_base::forbidden(&resolved_path) {
        return None;
    }
    let found_meta = std::fs::symlink_metadata(&found_path).ok()?;
    let found_identity = Identity::from_path(&found_path, &found_meta).ok()?;
    let resolved_meta = std::fs::metadata(&resolved_path).ok()?;
    if !resolved_meta.is_file() {
        return None;
    }
    let resolved_identity = Identity::from_path(&resolved_path, &resolved_meta).ok()?;
    Some(ToolIdentity {
        found_path,
        found_identity,
        resolved_path,
        resolved_identity,
    })
}

/// Whether `path` is a text/batch script rather than a compiled binary. Returns `None` if the
/// path is forbidden or cannot be read.
fn is_script(path: &Path) -> Option<bool> {
    let resolved = resolve_guarded(path)?;
    if let Some(ext) = resolved.extension().and_then(OsStr::to_str)
        && ["bat", "cmd", "ps1", "sh"]
            .iter()
            .any(|s| ext.eq_ignore_ascii_case(s))
    {
        return Some(true);
    }
    let mut file = std::fs::File::open(&resolved).ok()?;
    let mut head = [0u8; 2];
    let n = file.read(&mut head).ok()?;
    Some(n == 2 && head == *b"#!")
}

#[cfg(test)]
mod tests;
