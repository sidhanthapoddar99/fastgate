//! Pre-run tool probe answers shared from a coordinator to its workers inside one run.
//!
//! Each entry is keyed by an HMAC-SHA256 digest (using the store's private `case-key`) over the
//! query and effective environment, the executable path found on `PATH` and its canonical target
//! with their file identities, and every selector/state file the answer depends on (or its
//! absence). Version managers (`<manager> which`, and tools delegated through managers such as
//! `mise`), Go probes, scripts, and negative answers are never shared or stamp-verified across
//! phases; they are deduplicated only within a single phase and asked again in every new phase,
//! but a version manager is not asked again where a second look confirms the first.

mod state;

use crate::language::ToolQuery;
use fastgate_base::fs::inspect::Identity;
use fastgate_base::path::resolve_guarded;
use fastgate_store::CaseKeys;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use state::{metadata_manifests, rust_state_files, stamp_optional};
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::io::Read;
use std::path::{Path, PathBuf};

/// Known version managers; `<manager> which` answers are never exported in `SharedMetadata` or
/// stamped here. Instead, a coordinator records a keyed [`ManagerCheck`] in `BeforeHandoff` so each
/// worker asks its matching manager probes again before accepting the handed-off checkout look, and
/// blocks handoff only when a manager probe errors or conflicts.
const ALL_MANAGERS: [&str; 9] = [
    "asdf", "goenv", "jenv", "mise", "nodenv", "pyenv", "rbenv", "rustup", "volta",
];

/// Version managers whose delegation cannot be stamped for `rustc`/`cargo -vV` (prefix resolution,
/// lockfiles, or external tool state outside rustup's override files).
const UNSTAMPABLE_DELEGATORS: [&str; 8] = [
    "asdf", "goenv", "jenv", "mise", "nodenv", "pyenv", "rbenv", "volta",
];

/// Serializable set of pre-run tool probe answers captured by one coordinator.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SharedMetadata {
    entries: Vec<SharedEntry>,
    /// The digests of the questions whose tool the coordinator already started once, so that no
    /// worker starts it again for its key.
    pub(super) started: Vec<String>,
    /// The variables that a `wrap` gives another value at each start.
    pub(super) moved: super::under::Moved,
    /// Keyed digests of `mise env --json` outputs captured by the coordinator before commands ran.
    /// Raw variable values are never written here.
    #[serde(default)]
    pub(super) mise_env: BTreeMap<String, Option<String>>,
}

/// Keyed verification record for a version-manager `which` probe captured by a coordinator.
/// Workers importing a before-snapshot re-run each matching query fresh and reject the handoff
/// unless the manager still selects the same answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::verdict_cache) struct ManagerCheck {
    pub(in crate::verdict_cache) program: String,
    pub(in crate::verdict_cache) args: Vec<String>,
    pub(in crate::verdict_cache) cwd: PathBuf,
    pub(in crate::verdict_cache) env_digest: String,
    pub(in crate::verdict_cache) answer_digest: String,
}

impl ManagerCheck {
    pub(in crate::verdict_cache) fn query(&self) -> ToolQuery {
        ToolQuery {
            program: self.program.clone(),
            args: self.args.clone(),
            cwd: self.cwd.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SharedEntry {
    key_digest: String,
    tool: ToolIdentity,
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
    RustVersion,
}

impl SharedMetadata {
    /// Maximum encoded size for `.shared-metadata.json`, enforced on both writer and reader.
    pub const MAX_BYTES: usize = 32 << 20;

    /// Whether this bundle carries no shared answers.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
            && self.started.is_empty()
            && self.moved.is_empty()
            && self.mise_env.is_empty()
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

/// Whether `query` is a `<manager> which <tool>` probe for a known version manager.
pub(in crate::verdict_cache) fn is_manager_which(query: &ToolQuery) -> bool {
    let Some(stem) = Path::new(&query.program)
        .file_stem()
        .and_then(OsStr::to_str)
    else {
        return false;
    };
    Path::new(&query.program).is_absolute()
        && query.args.len() == 2
        && query.args[0] == "which"
        && ALL_MANAGERS.iter().any(|m| stem.eq_ignore_ascii_case(m))
}

/// Whether `query` asks a version manager what it starts: for one program, or for mise's folders or
/// config files.
pub(super) fn asks_manager(query: &ToolQuery) -> bool {
    let folders = |query: &ToolQuery| {
        query.args == ["bin-paths"]
            && fastgate_cache::declared::lists_folders(Path::new(&query.program))
    };
    is_manager_which(query) || folders(query) || super::mise::lists_configs(query)
}

/// Keyed HMAC-SHA256 digest of an effective environment for matching [`ManagerCheck`] records.
pub(in crate::verdict_cache) fn env_digest(
    keys: &CaseKeys,
    effective: &[(OsString, OsString)],
) -> String {
    let mut hasher = Sha256::new();
    hash_len(&mut hasher, effective.len());
    for (name, value) in effective {
        hash_bytes(&mut hasher, name.as_encoded_bytes());
        hash_bytes(&mut hasher, value.as_encoded_bytes());
    }
    let raw: [u8; 32] = hasher.finalize().into();
    fastgate_base::hex::encode(keys.for_result(&raw))
}

/// Keyed HMAC-SHA256 digest of a manager `which` probe's outcome (`Ok(path)` or `NO_ANSWER`),
/// returning `None` for unexpected errors such as timeouts.
pub(in crate::verdict_cache) fn manager_answer_digest(
    keys: &CaseKeys,
    result: &Result<String, String>,
) -> Option<String> {
    let mut hasher = Sha256::new();
    match result {
        Ok(answer) => {
            hasher.update([1u8]);
            hash_bytes(&mut hasher, answer.as_bytes());
        }
        Err(why) if why.ends_with(super::NO_ANSWER) => {
            hasher.update([0u8]);
        }
        Err(_) => return None,
    }
    let raw: [u8; 32] = hasher.finalize().into();
    Some(fastgate_base::hex::encode(keys.for_result(&raw)))
}

/// Whether failing to stamp `query` (other than a `<manager> which` probe handled via a keyed
/// [`ManagerCheck`] on `BeforeHandoff`) means a coordinator's before-snapshot cannot safely be
/// handed to workers: a script or mise-delegated `rustc`, a container daemon, or Go. Go's answers
/// rest on files outside the checkout that nothing stamps, such as a `go.work` in a folder above
/// and Go's own settings file. One that changed and was put back between the coordinator's look
/// and the worker's next one would go unseen.
///
/// What a target's `wrap` changes is no such question: a worker takes the coordinator's answer, which
/// was given just before the first workers start. The worker asks again only after its commands ran,
/// and stores no pass when the answer is another one then.
pub(super) fn blocks_before_handoff(query: &ToolQuery) -> bool {
    if matches!(classify_probe(query), Some(ProbeKind::RustVersion)) {
        return true;
    }
    let Some(stem) = Path::new(&query.program)
        .file_stem()
        .and_then(OsStr::to_str)
    else {
        return false;
    };
    if is_manager_which(query) {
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
    if is_script(&tool.resolved_path) != Some(false)
        || is_unstampable_delegator(&tool.resolved_path)
    {
        return None;
    }
    let files = rust_state_files(&query.cwd, launched)?;
    Some(PreProbeState { tool, files })
}

/// Captures a stampable tool probe outcome (for coordinator sharing or post-run stamp
/// verification). Returns `None` for unsupported queries, script wrappers, manager shims, negative
/// answers, mid-probe selector changes, or any path that is forbidden or cannot be cleanly
/// identified.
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
    if kind == ProbeKind::RustVersion
        && (is_script(&tool.resolved_path) != Some(false)
            || is_unstampable_delegator(&tool.resolved_path))
    {
        return None;
    }
    let files = capture_state(kind, query, &tool, launched, answer, pre)?;
    let key_digest = key_digest(keys, query, effective);
    Some(SharedEntry {
        key_digest,
        tool,
        files,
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

/// Re-verifies a sound local stamp during warm-hit confirmation (before any commands run), when
/// the checkout look is unchanged. Go probes, scripts, and mise-delegated compilers never produce
/// stamps, so they are asked again on confirmation.
pub(super) fn verify_confirm_entry(
    entry: &SharedEntry,
    query: &ToolQuery,
    launched: &BTreeMap<String, String>,
) -> Option<Result<String, String>> {
    classify_probe(query)?;
    verify_entry(entry, query, launched).then(|| Ok(entry.answer.clone()))
}

fn is_unstampable_delegator(resolved: &Path) -> bool {
    resolved
        .file_stem()
        .and_then(OsStr::to_str)
        .is_some_and(|stem| {
            UNSTAMPABLE_DELEGATORS
                .iter()
                .any(|m| stem.eq_ignore_ascii_case(m))
        })
}

fn capture_state(
    kind: ProbeKind,
    query: &ToolQuery,
    tool: &ToolIdentity,
    launched: &BTreeMap<String, String>,
    answer: &str,
    pre: Option<&PreProbeState>,
) -> Option<Vec<(PathBuf, Option<Identity>)>> {
    match kind {
        ProbeKind::CargoMetadata => {
            let manifests = metadata_manifests(query, answer)?;
            if manifests.is_empty() {
                return None;
            }
            Some(manifests)
        }
        ProbeKind::RustVersion => {
            let pre = pre?;
            let files = rust_state_files(&query.cwd, launched)?;
            if pre.tool != *tool || pre.files != files {
                return None;
            }
            Some(files)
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
    entry.files.iter().all(|(path, expected)| {
        stamp_optional(path).is_some_and(|(_, current)| current == *expected)
    })
}

/// Whether `query` is a `rustc -vV` or `cargo -vV` probe whose resolved binary is a compiled
/// non-shim executable reachable independently of the working directory, so folders sharing the
/// same rustup toolchain configuration can share one answer.
pub(super) fn is_foldable_rust_version(
    query: &ToolQuery,
    launched: &BTreeMap<String, String>,
) -> bool {
    if !matches!(classify_probe(query), Some(ProbeKind::RustVersion)) {
        return false;
    }
    let program = Path::new(&query.program);
    if !program.is_absolute() {
        if query.program.contains(std::path::is_separator) {
            return false;
        }
        let path = launched.get("PATH").map(OsStr::new).unwrap_or_default();
        if std::env::split_paths(path)
            .any(|entry| !entry.as_os_str().is_empty() && !entry.is_absolute())
        {
            return false;
        }
    }
    let Some(tool) = resolve_tool(query, launched) else {
        return false;
    };
    is_script(&tool.resolved_path) == Some(false) && !is_unstampable_delegator(&tool.resolved_path)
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
    if (stem.eq_ignore_ascii_case("cargo") || stem.eq_ignore_ascii_case("rustc"))
        && query.args == ["-vV"]
    {
        return Some(ProbeKind::RustVersion);
    }
    None
}

pub(super) fn key_digest(
    keys: &CaseKeys,
    query: &ToolQuery,
    effective: &[(OsString, OsString)],
) -> String {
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
    use fastgate_base::path::{GuardedPath, inspect_guarded};

    let path = launched.get("PATH").map(OsStr::new).unwrap_or_default();
    for candidate in fastgate_base::executable::candidates(&query.cwd, path, &query.program) {
        // Decline sharing when an earlier candidate on PATH is a program behind a name fastgate
        // never opens; a folder without the program, or one nobody may search, is a proven miss.
        match inspect_guarded(&candidate) {
            GuardedPath::Safe(resolved) => {
                if fastgate_base::executable::is_executable(&resolved) {
                    return resolve_path_with(candidate, resolved);
                }
            }
            GuardedPath::Unsearchable => continue,
            GuardedPath::Blocked if fastgate_base::executable::passed_by(&candidate) => continue,
            GuardedPath::Blocked => return None,
        }
    }
    None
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
