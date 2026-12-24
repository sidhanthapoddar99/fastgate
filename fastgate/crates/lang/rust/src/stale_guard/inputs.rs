//! Unit input collection (`.d` files, `rerun-if-changed`, or git-non-ignored package files) and
//! per-call live stat-memo + SHA-256 verification.

mod include;
pub(super) mod walk;

use super::discover::{PreCallEntry, Snapshot, probe_pre_call, real};
use super::locate::{Kind, UnitLocation};
use super::state::{InputRecord, Timestamp};
use fastgate_base::fs::{file, inspect::Identity};
use fastgate_base::{hex, time::unix};
use fastgate_workspace::git::Repo;
use serde_json::Value;
use std::collections::hash_map::Entry;
use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use walk::{Listed, Outputs, list_git_files, walk_dir_entries};

/// A file's stat memo vouches for its bytes only once both its change and modification times are
/// older than this window and not in the future.
pub(super) const QUIET_WINDOW_SECS: i64 = file::QUIET.as_secs().cast_signed();

pub(super) enum VerifyOutcome {
    Clean,
    ContentMatched(InputRecord),
    Mismatch,
}

/// Per-call cache of file probes and SHA-256 content hashes so shared inputs are stat'd and hashed
/// at most once across all units in one Cargo call.
pub(super) struct LiveCache {
    now: Timestamp,
    entries: Snapshot,
    hashes: HashMap<PathBuf, Option<String>>,
    /// Cached git-non-ignored file lists keyed by canonical git repo root.
    git_lists: HashMap<PathBuf, Vec<Listed>>,
}

impl Default for LiveCache {
    fn default() -> Self {
        Self {
            now: unix(SystemTime::now()).unwrap_or_default(),
            entries: HashMap::with_capacity(256),
            hashes: HashMap::new(),
            git_lists: HashMap::new(),
        }
    }
}

impl LiveCache {
    pub(super) fn entry(&mut self, path: &Path) -> &PreCallEntry {
        self.entries
            .entry(path.to_path_buf())
            .or_insert_with(|| probe_pre_call(path))
    }

    fn sha256(&mut self, path: &Path) -> Option<String> {
        if let Some(found) = self.hashes.get(path) {
            return found.clone();
        }
        let digest = super::locate::uplifted::hash_file_bytes(path)
            .ok()
            .map(hex::encode);
        self.hashes.insert(path.to_path_buf(), digest.clone());
        digest
    }

    /// Returns true when `path` is still a regular file with the exact recorded `Identity` and is
    /// strictly older than the quiet window (and not in the future). Used to skip re-reading an
    /// unchanged `.d` dep-info file on the hot path.
    pub(super) fn is_unchanged_file(&mut self, path: &Path, expected: &Identity) -> bool {
        let now = self.now;
        let entry = self.entry(path);
        matches!(entry, PreCallEntry::File { link: None, stat } if stat == expected && is_quiet(stat, now))
    }

    /// Verifies `path` against a recorded `InputRecord`. Uses the stat memo only when the file's
    /// identity matches and both change and modification times are older than the quiet window and
    /// not in the future; otherwise verifies the SHA-256 content bytes.
    ///
    /// Only a look made in this call vouches, never the look the run took before its first Cargo
    /// call: a target that ran since can have copied an edit in with its old time, which Cargo
    /// still calls fresh, while the later target's key already holds the edit.
    pub(super) fn verify(&mut self, path: &Path, expected: &InputRecord) -> VerifyOutcome {
        use VerifyOutcome::{Clean, ContentMatched, Mismatch};
        let now = self.now;
        let entry = self.entry(path).clone();
        if is_recorded(expected, &entry, now) {
            return Clean;
        }
        match (expected, entry) {
            (InputRecord::Unreadable, PreCallEntry::Other(_) | PreCallEntry::Unreadable) => Clean,
            (InputRecord::Unreadable, PreCallEntry::File { .. }) => match self.sha256(path) {
                None => Clean,
                Some(_) => Mismatch,
            },
            (
                InputRecord::File {
                    link_target,
                    stat: recorded,
                    sha256,
                },
                PreCallEntry::File { link, stat },
            ) if link_target.as_ref() == link.as_ref().map(|(_, target)| target)
                && recorded.size() == stat.size()
                && self.sha256(path).as_ref() == Some(sha256) =>
            {
                if *recorded == stat {
                    return Clean;
                }
                ContentMatched(InputRecord::File {
                    link_target: link_target.clone(),
                    stat,
                    sha256: sha256.clone(),
                })
            }
            _ => Mismatch,
        }
    }

    /// What a record holds for `path` now, with the hash of a file's bytes. `None` means the file
    /// changed while it was read.
    pub(super) fn capture_record(&mut self, path: &Path) -> Option<InputRecord> {
        let entry = self.entry(path).clone();
        let (link, stat) = match &entry {
            PreCallEntry::Absent => return Some(InputRecord::Absent),
            PreCallEntry::Dir(_) => return Some(InputRecord::Dir),
            PreCallEntry::Link { target, .. } => {
                let target = target.clone();
                return Some(InputRecord::Link { target });
            }
            PreCallEntry::Other(_) | PreCallEntry::Unreadable => {
                return Some(InputRecord::Unreadable);
            }
            PreCallEntry::File { link, stat } => (link, stat),
        };
        let sha256 = self.sha256(path);
        if probe_pre_call(path) != entry {
            return None;
        }
        let link_target = link.as_ref().map(|(_, target)| target.clone());
        Some(
            sha256.map_or(InputRecord::Unreadable, |sha256| InputRecord::File {
                link_target,
                stat: stat.clone(),
                sha256,
            }),
        )
    }

    /// The files Cargo watches for a build script that names none. Cargo takes the package's files
    /// from Git when the package's manifest is in the index, and follows a link to a folder on the
    /// disk, where Git ignores nothing. A package with any other manifest, or with an `include`
    /// list, is listed from the disk. Git's list is read once per repository.
    fn watched_by_default(
        &mut self,
        package_root: &Path,
        outputs: &Outputs,
    ) -> Result<BTreeSet<PathBuf>, String> {
        let package = real(package_root);
        let listed = match Repo::open(&package) {
            Ok(repo) => self.git_list(repo.top)?,
            Err(_) => &[],
        };
        let ours: Vec<&Listed> = listed
            .iter()
            .filter(|file| file.path.starts_with(&package) && !outputs.hold(&file.path))
            .collect();
        let manifest = package.join("Cargo.toml");
        let by_git = ours
            .iter()
            .any(|file| file.tracked && file.path == manifest);
        let include = include::patterns(&package);
        let mut files = BTreeSet::new();
        if !by_git || !include.is_empty() {
            walk_dir_entries(&package, outputs, &mut files);
        }
        if !include.is_empty() {
            files.retain(|path| {
                let below = path.strip_prefix(&package).unwrap_or(path);
                !path.is_dir() && include::names(&include, below)
            });
        }
        for Listed { path, meta, .. } in ours {
            if meta.as_ref().is_some_and(|meta| !meta.is_file()) && path.is_dir() {
                walk_dir_entries(path, outputs, &mut files);
            }
            files.insert(path.clone());
        }
        Ok(files)
    }

    fn git_list(&mut self, top: PathBuf) -> Result<&[Listed], String> {
        Ok(match self.git_lists.entry(real(&top)) {
            Entry::Occupied(listed) => listed.into_mut(),
            Entry::Vacant(slot) => {
                let listed = list_git_files(slot.key())?;
                slot.insert(listed)
            }
        })
    }
}

/// Whether `entry` alone shows that `path` is as it was recorded, with no byte read.
fn is_recorded(expected: &InputRecord, entry: &PreCallEntry, now: Timestamp) -> bool {
    match (expected, entry) {
        (InputRecord::Absent, PreCallEntry::Absent) | (InputRecord::Dir, PreCallEntry::Dir(_)) => {
            true
        }
        (InputRecord::Link { target: recorded }, PreCallEntry::Link { target, .. }) => {
            recorded == target
        }
        (
            InputRecord::File {
                link_target,
                stat: recorded,
                ..
            },
            PreCallEntry::File { link, stat },
        ) => {
            link_target.as_ref() == link.as_ref().map(|(_, target)| target)
                && recorded == stat
                && is_quiet(stat, now)
        }
        _ => false,
    }
}

/// What one unit read: its paths, and the environment variables it named.
#[derive(Default)]
pub(super) struct UnitInputs {
    pub paths: BTreeSet<PathBuf>,
    pub env: BTreeSet<String>,
    /// Whether something named the paths: the compiler, or a build script's own lines. Otherwise
    /// Cargo watches the whole package.
    pub named: bool,
}

impl UnitInputs {
    /// Adds a path Cargo was told of, and all that a folder there holds.
    fn add(&mut self, path: PathBuf, outputs: &Outputs) {
        if outputs.made(&path) {
            return;
        }
        if path.is_dir() {
            walk_dir_entries(&path, outputs, &mut self.paths);
        }
        self.paths.insert(path);
    }
}

/// Collects the complete set of inputs for one unit according to the guard's rules.
pub(super) fn unit_inputs(
    loc: &UnitLocation,
    workspace_root: &Path,
    outputs: &Outputs,
    cache: &mut LiveCache,
) -> Result<UnitInputs, String> {
    let failed = |what: &str| format!("{what} for `{}`", loc.label);
    if loc.kind == Kind::ScriptRun {
        return build_script_inputs(loc, outputs, cache, &failed);
    }
    let dep_path = loc.dep_info.as_deref();
    let dep_path = dep_path.ok_or_else(|| failed("missing dep-info path"))?;
    let text = fs::read_to_string(dep_path).map_err(|_| failed("could not read dep-info"))?;
    let parsed = fastgate_base::dep_info::parse(&text, workspace_root)
        .ok_or_else(|| failed("could not parse dep-info"))?;
    let mut read = UnitInputs {
        env: fastgate_base::dep_info::env_names(&text),
        named: true,
        ..UnitInputs::default()
    };
    for path in parsed {
        read.add(path, outputs);
    }
    Ok(read)
}

/// The name in one `rerun-if-env-changed` entry of a build script's fingerprint.
fn rerun_env_name(item: &Value) -> Option<&str> {
    let entry = item.get("RerunIfEnvChanged")?;
    entry.get("var").or_else(|| entry.get(0))?.as_str()
}

fn build_script_inputs(
    loc: &UnitLocation,
    outputs: &Outputs,
    cache: &mut LiveCache,
    failed: &dyn Fn(&str) -> String,
) -> Result<UnitInputs, String> {
    let fp_json = loc.fp_json.as_deref();
    let fp_json = fp_json.ok_or_else(|| failed("missing build-script fingerprint path"))?;
    let bytes = fs::read(fp_json).map_err(|_| failed("could not read build-script fingerprint"))?;
    let doc: Value =
        serde_json::from_slice(&bytes).map_err(|_| failed("invalid build-script fingerprint"))?;
    let local = doc.get("local").and_then(Value::as_array);
    let local = local.ok_or_else(|| failed("build-script fingerprint missing `local`"))?;
    let has = |kind: &str| local.iter().any(|item| item.get(kind).is_some());
    let mut read = UnitInputs {
        named: true,
        ..UnitInputs::default()
    };
    let names = local.iter().filter_map(rerun_env_name);
    read.env.extend(names.map(str::to_owned));
    let watched = local
        .iter()
        .filter_map(|item| item.get("RerunIfChanged")?.get("paths")?.as_array())
        .flatten()
        .filter_map(Value::as_str);
    for path in watched {
        read.add(loc.package_root.join(path), outputs);
    }
    if !has("RerunIfChanged") && (has("Precalculated") || !has("RerunIfEnvChanged")) {
        let files = cache.watched_by_default(&loc.package_root, outputs)?;
        read.paths.extend(files);
        read.named = false;
    }
    Ok(read)
}

fn is_quiet(stat: &Identity, now: Timestamp) -> bool {
    let Some(changed) = stat.changed() else {
        return false;
    };
    let boundary = (now.0.saturating_sub(QUIET_WINDOW_SECS), now.1);
    changed < boundary && stat.modified() < boundary && changed <= now && stat.modified() <= now
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_shapes_of_a_watched_variable_are_read() {
        let local = serde_json::json!([
            {"RerunIfEnvChanged": {"var": "OLDPWD", "val": "/home/user"}},
            {"RerunIfEnvChanged": {"var": "FG_BUILD_VAL", "val": null}},
            {"RerunIfEnvChanged": ["LEGACY_VAR", "1"]},
            {"RerunIfChanged": {"output": "out", "paths": ["proto"]}}
        ]);
        let names: Vec<_> = local
            .as_array()
            .unwrap()
            .iter()
            .filter_map(rerun_env_name)
            .collect();
        assert_eq!(names, ["OLDPWD", "FG_BUILD_VAL", "LEGACY_VAR"]);
    }
}
