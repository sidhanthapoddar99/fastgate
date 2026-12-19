//! Pre-run `cargo metadata` and `go list` answers shared from a coordinator to its workers
//! inside one run.
//!
//! Compiler and version probes (`rustc -vV`, `cargo -vV`, `go version`, `go env -json`) are never
//! shared: shims or proxies can keep their file identity when the selected toolchain changes, so
//! every worker asks those for itself.
//!
//! Each entry is keyed by an HMAC-SHA256 digest (using the store's private `case-key`) over the
//! query and effective environment, the executable path found on `PATH` and its canonical target
//! with their file identities, and every input file or folder the answer depends on. A worker
//! that cannot verify every part asks the tool itself.

mod go;

use crate::language::{Settles, ToolQuery};
use fastgate_base::fs::inspect::Identity;
use fastgate_store::CaseKeys;
pub(super) use go::{PreStamp as GoPreStamp, SharedGoEntry};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Serializable set of pre-run tool metadata answers captured by one coordinator.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SharedMetadata {
    entries: Vec<SharedEntry>,
    #[serde(default)]
    go_entries: Vec<SharedGoEntry>,
    #[serde(skip)]
    approx_bytes: usize,
}

/// One prepared shared entry, built outside the `recorded` mutex so settling queries never nest
/// under it.
pub(super) struct PreparedEntry(PreparedKind);

enum PreparedKind {
    Cargo(Box<SharedEntry>),
    Go(Arc<SharedGoEntry>),
}

/// Result of a matching `SharedMetadata::lookup`: the answer plus the verified Go proof when the
/// entry came from a `go list` handoff so local runner reuse can re-verify it.
pub(super) struct SharedHit {
    pub(super) answer: String,
    pub(super) go_proof: Option<Arc<SharedGoEntry>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SharedEntry {
    key_digest: String,
    cargo: ToolIdentity,
    manifests: Vec<(PathBuf, Identity)>,
    answer: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ToolIdentity {
    found_path: PathBuf,
    found_identity: Identity,
    resolved_path: PathBuf,
    resolved_identity: Identity,
}

impl SharedMetadata {
    /// Whether this bundle carries no shared metadata answers.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty() && self.go_entries.is_empty()
    }

    /// Returns a matching shared answer if the keyed query/environment digest, resolved tool
    /// identity, settling questions and every input stamp all still hold.
    pub(super) fn lookup(
        &self,
        keys: &CaseKeys,
        query: &ToolQuery,
        (effective, launched): (&[(OsString, OsString)], &BTreeMap<String, String>),
        settled_by: &[Settles],
        ask_settler: &dyn Fn(&ToolQuery) -> Option<String>,
    ) -> Option<SharedHit> {
        if is_cargo_metadata(query) {
            let digest = key_digest(keys, query, effective);
            let entry = self.entries.iter().find(|e| e.key_digest == digest)?;
            return verify_entry(entry, query, launched).then(|| SharedHit {
                answer: entry.answer.clone(),
                go_proof: None,
            });
        }
        if go::is_go_list(query) {
            let digest = key_digest(keys, query, effective);
            let entry = self.go_entries.iter().find(|e| e.key_digest() == digest)?;
            return go::verify(keys, entry, query, launched, settled_by, ask_settler).then(|| {
                SharedHit {
                    answer: entry.answer().to_owned(),
                    go_proof: Some(Arc::new(entry.clone())),
                }
            });
        }
        None
    }

    /// Captures a pre-run Go filesystem snapshot before `go list` runs.
    pub(super) fn pre_stamp_go(
        keys: &CaseKeys,
        query: &ToolQuery,
        (effective, launched): (&[(OsString, OsString)], &BTreeMap<String, String>),
        settled_by: &[Settles],
        ask_settler: &dyn Fn(&ToolQuery) -> Option<String>,
    ) -> Option<GoPreStamp> {
        go::is_go_list(query)
            .then(|| go::pre_stamp(keys, query, (effective, launched), settled_by, ask_settler))
            .flatten()
    }

    /// Finishes and post-verifies a Go proof after `go list` returns.
    pub(super) fn finish_go_proof(
        pre: GoPreStamp,
        query: &ToolQuery,
        launched: &BTreeMap<String, String>,
        answer: &str,
    ) -> Option<Arc<SharedGoEntry>> {
        go::finish_proof(pre, query, launched, answer).map(Arc::new)
    }

    pub(super) fn is_go_list(query: &ToolQuery) -> bool {
        go::is_go_list(query)
    }

    /// Prepares a shareable Cargo entry without holding any lock.
    pub(super) fn prepare_cargo(
        keys: &CaseKeys,
        query: &ToolQuery,
        (effective, launched): (&[(OsString, OsString)], &BTreeMap<String, String>),
        answer: &str,
    ) -> Option<PreparedEntry> {
        if !is_cargo_metadata(query) {
            return None;
        }
        let cargo = resolve_tool(query, launched)?;
        let manifests = metadata_manifests(query, answer)?;
        if manifests.is_empty() {
            return None;
        }
        Some(PreparedEntry(PreparedKind::Cargo(Box::new(SharedEntry {
            key_digest: key_digest(keys, query, effective),
            cargo,
            manifests,
            answer: answer.to_owned(),
        }))))
    }

    pub(super) fn wrap_go(proof: Arc<SharedGoEntry>) -> PreparedEntry {
        PreparedEntry(PreparedKind::Go(proof))
    }

    pub(super) fn insert(&mut self, entry: PreparedEntry) {
        let added = match &entry.0 {
            PreparedKind::Cargo(entry) => entry
                .answer
                .len()
                .saturating_add(entry.manifests.len().saturating_mul(160)),
            PreparedKind::Go(entry) => entry.estimated_bytes(),
        };
        // Bound cumulative bundle size well below the worker's 32 MiB read cap.
        if self.approx_bytes.saturating_add(added) > go::MAX_BUNDLE_BYTES {
            return;
        }
        match entry.0 {
            PreparedKind::Cargo(entry) => {
                if !self
                    .entries
                    .iter()
                    .any(|e| e.key_digest == entry.key_digest)
                {
                    self.approx_bytes = self.approx_bytes.saturating_add(added);
                    self.entries.push(*entry);
                }
            }
            PreparedKind::Go(entry) => {
                if !self
                    .go_entries
                    .iter()
                    .any(|e| e.key_digest() == entry.key_digest())
                {
                    self.approx_bytes = self.approx_bytes.saturating_add(added);
                    self.go_entries.push((*entry).clone());
                }
            }
        }
    }

    #[cfg(test)]
    fn lookup_cargo(
        &self,
        keys: &CaseKeys,
        query: &ToolQuery,
        effective: &[(OsString, OsString)],
        launched: &BTreeMap<String, String>,
    ) -> Option<String> {
        self.lookup(keys, query, (effective, launched), &[], &|_| None)
            .map(|hit| hit.answer)
    }

    /// Records a successful Cargo metadata answer directly (used by unit tests).
    #[cfg(test)]
    pub(super) fn record(
        &mut self,
        keys: &CaseKeys,
        query: &ToolQuery,
        effective: &[(OsString, OsString)],
        launched: &BTreeMap<String, String>,
        answer: &str,
    ) {
        if let Some(entry) = Self::prepare_cargo(keys, query, (effective, launched), answer) {
            self.insert(entry);
        }
    }
}

fn verify_entry(
    entry: &SharedEntry,
    query: &ToolQuery,
    launched: &BTreeMap<String, String>,
) -> bool {
    let Some(cargo) = resolve_tool(query, launched) else {
        return false;
    };
    if cargo != entry.cargo {
        return false;
    }
    !entry.manifests.is_empty()
        && entry
            .manifests
            .iter()
            .all(|(path, expected)| Identity::of_plain_file(path).as_ref() == Some(expected))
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

pub(super) fn resolve_tool(
    query: &ToolQuery,
    launched: &BTreeMap<String, String>,
) -> Option<ToolIdentity> {
    let path = launched.get("PATH").map(OsStr::new).unwrap_or_default();
    let found_path = fastgate_base::executable::which(&query.cwd, path, &query.program)?;
    let found_meta = std::fs::symlink_metadata(&found_path).ok()?;
    let found_identity = Identity::from_path(&found_path, &found_meta).ok()?;
    let resolved_path = fastgate_base::path::canonical(&found_path).ok()?;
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

fn is_cargo_metadata(query: &ToolQuery) -> bool {
    let cargo = Path::new(&query.program)
        .file_stem()
        .and_then(OsStr::to_str)
        .is_some_and(|stem| stem.eq_ignore_ascii_case("cargo"));
    cargo && query.args.first().map(String::as_str) == Some("metadata")
}

fn metadata_manifests(query: &ToolQuery, answer: &str) -> Option<Vec<(PathBuf, Identity)>> {
    #[derive(Deserialize)]
    struct MetadataView {
        workspace_root: PathBuf,
        packages: Vec<PackageView>,
    }
    #[derive(Deserialize)]
    struct PackageView {
        manifest_path: PathBuf,
    }
    let view: MetadataView = serde_json::from_str(answer).ok()?;
    let mut paths = BTreeSet::new();
    paths.insert(view.workspace_root.join("Cargo.toml"));
    for package in view.packages {
        paths.insert(package.manifest_path);
    }
    for pair in query.args.windows(2) {
        if pair[0] == "--manifest-path" {
            paths.insert(PathBuf::from(&pair[1]));
        }
    }
    paths
        .into_iter()
        .map(|path| Identity::of_plain_file(&path).map(|id| (path, id)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_store::Home;
    use std::fs;

    fn make_executable(path: &Path, body: &str) {
        fs::write(path, body).unwrap();
        // The running test is executable, so its permissions work on every platform.
        let running = fs::metadata(std::env::current_exe().unwrap()).unwrap();
        fs::set_permissions(path, running.permissions()).unwrap();
    }

    fn effective(env: &BTreeMap<String, String>) -> Vec<(OsString, OsString)> {
        env.iter()
            .map(|(k, v)| (OsString::from(k), OsString::from(v)))
            .collect()
    }

    fn test_keys(dir: &Path) -> CaseKeys {
        Home::fixture(dir).case_keys().unwrap()
    }

    fn metadata_fixture(dir: &Path) -> (PathBuf, PathBuf, String) {
        let root_manifest = dir.join("Cargo.toml");
        let pkg_dir = dir.join("pkg");
        fs::create_dir(&pkg_dir).unwrap();
        let pkg_manifest = pkg_dir.join("Cargo.toml");
        fs::write(&root_manifest, "[workspace]\nmembers = ['pkg']\n").unwrap();
        fs::write(
            &pkg_manifest,
            "[package]\nname = 'pkg'\nversion = '0.1.0'\n",
        )
        .unwrap();
        let answer = serde_json::json!({
            "workspace_root": dir,
            "packages": [{ "manifest_path": pkg_manifest }]
        })
        .to_string();
        (root_manifest, pkg_manifest, answer)
    }

    #[test]
    fn non_metadata_probes_are_never_recorded_or_shared() {
        let dir = tempfile::tempdir().unwrap();
        let keys = test_keys(&dir.path().join("home"));
        let bin = dir.path().join("bin");
        fs::create_dir(&bin).unwrap();
        make_executable(&bin.join("rustc"), "#!/bin/sh\necho 1\n");
        make_executable(&bin.join("cargo"), "#!/bin/sh\necho 1\n");

        let mut env = BTreeMap::new();
        env.insert("PATH".into(), bin.to_string_lossy().into_owned());
        let mut shared = SharedMetadata::default();
        for program in ["rustc", "cargo"] {
            let query = ToolQuery {
                program: program.into(),
                args: vec!["-vV".into()],
                cwd: dir.path().to_owned(),
            };
            shared.record(&keys, &query, &effective(&env), &env, "version 1.100.1\n");
            assert_eq!(
                shared.lookup_cargo(&keys, &query, &effective(&env), &env),
                None
            );
        }
        assert!(shared.is_empty());
    }

    #[test]
    fn shared_metadata_uses_keyed_digest_omits_secrets_and_misses_on_changes() {
        let dir = tempfile::tempdir().unwrap();
        let keys_a = test_keys(&dir.path().join("home-a"));
        let keys_b = test_keys(&dir.path().join("home-b"));
        let bin = dir.path().join("bin");
        fs::create_dir(&bin).unwrap();
        let cargo = bin.join("cargo");
        make_executable(&cargo, "#!/bin/sh\nexit 0\n");

        let (root_manifest, pkg_manifest, answer) = metadata_fixture(dir.path());
        let mut env = BTreeMap::new();
        env.insert("PATH".into(), bin.to_string_lossy().into_owned());
        env.insert("API_SECRET".into(), "top-secret-token-value".into());
        let query = ToolQuery {
            program: "cargo".into(),
            args: vec![
                "metadata".into(),
                "--no-deps".into(),
                "--manifest-path".into(),
                root_manifest.to_string_lossy().into_owned(),
            ],
            cwd: dir.path().to_owned(),
        };

        let mut shared = SharedMetadata::default();
        shared.record(&keys_a, &query, &effective(&env), &env, &answer);
        let json = serde_json::to_string(&shared).unwrap();
        assert!(!json.contains("top-secret-token-value"), "{json}");

        let decoded: SharedMetadata = serde_json::from_str(&json).unwrap();
        assert_eq!(
            decoded
                .lookup_cargo(&keys_a, &query, &effective(&env), &env)
                .as_deref(),
            Some(answer.as_str())
        );
        // Another home's key cannot match the keyed digest.
        assert_eq!(
            decoded.lookup_cargo(&keys_b, &query, &effective(&env), &env),
            None
        );

        let mut different = env.clone();
        different.insert("RUSTFLAGS".into(), "-C debuginfo=0".into());
        assert_eq!(
            decoded.lookup_cargo(&keys_a, &query, &effective(&different), &different),
            None
        );

        // Editing a member manifest invalidates the shared metadata answer.
        fs::write(
            &pkg_manifest,
            "[package]\nname = 'pkg'\nversion = '0.1.0'\n# edited\n",
        )
        .unwrap();
        assert_eq!(
            decoded.lookup_cargo(&keys_a, &query, &effective(&env), &env),
            None
        );
    }

    #[test]
    fn shared_metadata_misses_when_cargo_symlink_or_path_order_changes() {
        let dir = tempfile::tempdir().unwrap();
        let keys = test_keys(&dir.path().join("home"));
        let bin_a = dir.path().join("bin_a");
        let bin_b = dir.path().join("bin_b");
        fs::create_dir(&bin_a).unwrap();
        fs::create_dir(&bin_b).unwrap();
        let target1 = dir.path().join("cargo-v1");
        let target2 = dir.path().join("cargo-v2");
        make_executable(&target1, "#!/bin/sh\necho v1\n");
        make_executable(&target2, "#!/bin/sh\necho v2-longer\n");
        let link = bin_a.join("cargo");
        fastgate_base::fs::link::symlink(&target1, &link).unwrap();

        let (root_manifest, _, answer) = metadata_fixture(dir.path());
        let mut env = BTreeMap::new();
        let joined = std::env::join_paths([&bin_b, &bin_a]).unwrap();
        env.insert("PATH".into(), joined.to_string_lossy().into_owned());
        let query = ToolQuery {
            program: "cargo".into(),
            args: vec![
                "metadata".into(),
                "--no-deps".into(),
                "--manifest-path".into(),
                root_manifest.to_string_lossy().into_owned(),
            ],
            cwd: dir.path().to_owned(),
        };
        let mut shared = SharedMetadata::default();
        shared.record(&keys, &query, &effective(&env), &env, &answer);
        assert_eq!(
            shared
                .lookup_cargo(&keys, &query, &effective(&env), &env)
                .as_deref(),
            Some(answer.as_str())
        );

        // Putting another binary earlier on PATH invalidates the shared answer.
        make_executable(&bin_b.join("cargo"), "#!/bin/sh\necho shadow\n");
        assert_eq!(
            shared.lookup_cargo(&keys, &query, &effective(&env), &env),
            None
        );
        fs::remove_file(bin_b.join("cargo")).unwrap();
        assert!(
            shared
                .lookup_cargo(&keys, &query, &effective(&env), &env)
                .is_some()
        );

        // Retargeting the symlink invalidates the shared answer.
        fs::remove_file(&link).unwrap();
        fastgate_base::fs::link::symlink(&target2, &link).unwrap();
        assert_eq!(
            shared.lookup_cargo(&keys, &query, &effective(&env), &env),
            None
        );
    }

    /// Only a run that hands its answers to workers records them, and only before its commands.
    #[cfg(all(test, unix))]
    mod recording {
        use super::*;
        use crate::verdict_cache::tools::Answers;

        /// A Cargo that prints the fixture's answer to `cargo metadata` in a folder.
        struct FakeCargo {
            query: ToolQuery,
            env: BTreeMap<String, String>,
            answer: String,
            member: PathBuf,
        }

        impl FakeCargo {
            fn new(dir: &Path) -> Self {
                let (_, member, answer) = metadata_fixture(dir);
                assert!(!answer.contains('\''), "the script quotes {answer}");
                let script = dir.join("cargo-script");
                make_executable(&script, &format!("#!/bin/sh\nprintf '%s' '{answer}'\n"));
                let bin = dir.join("bin");
                fs::create_dir(&bin).unwrap();
                // `cp` writes the program, not this process: a child that another test starts
                // during the write would hold the file open, and starting it would fail with
                // "text file busy".
                let copied = std::process::Command::new("cp")
                    .arg(&script)
                    .arg(bin.join("cargo"))
                    .status()
                    .unwrap();
                assert!(copied.success(), "{copied}");
                let query = ToolQuery {
                    program: "cargo".into(),
                    args: vec!["metadata".into()],
                    cwd: dir.to_owned(),
                };
                let path = bin.to_string_lossy().into_owned();
                Self {
                    query,
                    env: BTreeMap::from([("PATH".to_owned(), path)]),
                    answer,
                    member,
                }
            }

            fn ask(&self, answers: &Answers) -> String {
                let asked = answers.ask(&self.query, &effective(&self.env), &self.env);
                asked.expect("the fake Cargo answers")
            }
        }

        #[test]
        fn the_shared_answer_names_the_cargo_that_ran_past_a_non_executable_file() {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            let mut cargo = FakeCargo::new(root);
            fs::write(root.join("cargo"), "not executable").unwrap();
            let bin = root.join("bin");
            let path = std::env::join_paths([root, &bin]).unwrap();
            cargo.env.insert("PATH".into(), path.into_string().unwrap());

            let mut coordinator = Answers::new(test_keys(&root.join("home")));
            coordinator.record_shared();
            assert_eq!(cargo.ask(&coordinator), cargo.answer);
            let shared = coordinator.export_shared();
            assert_eq!(shared.entries[0].cargo.found_path, bin.join("cargo"));
        }

        #[test]
        fn a_run_not_asked_to_share_records_nothing() {
            let dir = tempfile::tempdir().unwrap();
            let cargo = FakeCargo::new(dir.path());
            let answers = Answers::new(test_keys(&dir.path().join("home")));
            assert_eq!(cargo.ask(&answers), cargo.answer);
            assert_eq!(answers.calls(), 1);
            assert!(answers.export_shared().is_empty());
        }

        #[test]
        fn the_after_phase_records_nothing() {
            let dir = tempfile::tempdir().unwrap();
            let cargo = FakeCargo::new(dir.path());
            let mut answers = Answers::new(test_keys(&dir.path().join("home")));
            answers.record_shared();
            assert_eq!(cargo.ask(&answers), cargo.answer);
            assert!(!answers.export_shared().is_empty());
            // The commands ran, so Cargo is asked again, and that answer is never shared.
            answers.next_phase();
            assert_eq!(cargo.ask(&answers), cargo.answer);
            assert_eq!(answers.calls(), 2);
            assert!(answers.export_shared().is_empty());
        }

        #[test]
        fn workers_still_receive_and_verify_shared_answers() {
            let dir = tempfile::tempdir().unwrap();
            let home = dir.path().join("home");
            let cargo = FakeCargo::new(dir.path());
            let mut coordinator = Answers::new(test_keys(&home));
            coordinator.record_shared();
            assert_eq!(cargo.ask(&coordinator), cargo.answer);
            let shared = coordinator.export_shared();
            assert!(!shared.is_empty());

            // The worker takes the coordinator's answer without asking Cargo.
            let mut worker = Answers::new(test_keys(&home));
            worker.install_shared(shared.clone());
            assert_eq!(cargo.ask(&worker), cargo.answer);
            assert_eq!(worker.calls(), 0);

            // A member manifest edited after the coordinator asked makes the worker ask Cargo.
            fs::write(
                &cargo.member,
                "[package]\nname = 'pkg'\nversion = '0.1.0'\n# edited\n",
            )
            .unwrap();
            let mut later = Answers::new(test_keys(&home));
            later.install_shared(shared);
            assert_eq!(cargo.ask(&later), cargo.answer);
            assert_eq!(later.calls(), 1);
        }
    }
}
