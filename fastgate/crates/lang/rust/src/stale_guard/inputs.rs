//! Unit input collection (`.d` files, `rerun-if-changed`, or git-non-ignored package files) and
//! per-call live stat-memo + SHA-256 verification.

mod include;
pub(super) mod walk;

use super::discover::PreCallEntry;
use super::locate::UnitLocation;
use super::state::{InputRecord, Timestamp, now_timestamp};
use fastgate_base::fs::inspect::Identity;
use fastgate_base::hex;
use fastgate_workspace::git::Repo;
use serde_json::Value;
use std::collections::hash_map::Entry;
use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use walk::{Listed, Outputs, list_git_files, walk_dir_entries};

/// A file's stat memo vouches for its bytes only once both its change and modification times are
/// older than this window and not in the future (matching `fastgate-cache`).
pub(super) const QUIET_WINDOW_SECS: i64 = 2;

/// One path as it is now, looked at once per call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum LiveEntry {
    Absent,
    Dir,
    Link {
        target: String,
    },
    File {
        link_target: Option<String>,
        stat: Identity,
    },
    Unreadable,
}

pub(super) enum VerifyOutcome {
    Clean,
    ContentMatched(InputRecord),
    Mismatch,
}

/// Per-call cache of file probes and SHA-256 content hashes so shared inputs are stat'd and hashed
/// at most once across all units in one Cargo call.
pub(super) struct LiveCache {
    now: Timestamp,
    /// What the run saw before Cargo started, shared so that its entries are not looked at twice.
    before: Option<Arc<HashMap<PathBuf, PreCallEntry>>>,
    entries: HashMap<PathBuf, LiveEntry>,
    hashes: HashMap<PathBuf, Option<String>>,
    /// Cached git-non-ignored file lists keyed by canonical git repo root.
    git_lists: HashMap<PathBuf, Vec<Listed>>,
}

impl LiveCache {
    pub(super) fn new() -> Self {
        Self::with_before(None)
    }

    /// Starts from the look taken before Cargo started, so an unchanged run does not look at every
    /// first-party source file twice.
    pub(super) fn from_before(before: &Arc<HashMap<PathBuf, PreCallEntry>>) -> Self {
        Self::with_before(Some(Arc::clone(before)))
    }

    fn with_before(before: Option<Arc<HashMap<PathBuf, PreCallEntry>>>) -> Self {
        Self {
            now: now_timestamp(),
            before,
            entries: HashMap::with_capacity(256),
            hashes: HashMap::new(),
            git_lists: HashMap::new(),
        }
    }

    pub(super) fn entry_ref(&mut self, path: &Path) -> &LiveEntry {
        self.entries
            .entry(path.to_path_buf())
            .or_insert_with(|| probe_live(path))
    }

    pub(super) fn entry(&mut self, path: &Path) -> LiveEntry {
        if let Some(pre) = self.before.as_deref().and_then(|map| map.get(path)) {
            return live_from_pre(pre);
        }
        self.entry_ref(path).clone()
    }

    pub(super) fn sha256(&mut self, path: &Path) -> Option<String> {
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
        matches!(
            self.entry_ref(path),
            LiveEntry::File {
                link_target: None,
                stat,
            } if stat == expected && is_quiet(stat, now)
        )
    }

    /// Verifies `path` against a recorded `InputRecord`. Uses the stat memo only when the file's
    /// identity matches and both change and modification times are older than the quiet window and
    /// not in the future; otherwise verifies the SHA-256 content bytes.
    pub(super) fn verify(&mut self, path: &Path, expected: &InputRecord) -> VerifyOutcome {
        let now = self.now;
        if let Some(pre) = self.before.as_deref().and_then(|map| map.get(path)) {
            match (expected, pre) {
                (InputRecord::Absent, PreCallEntry::Absent)
                | (InputRecord::Dir, PreCallEntry::Dir(_)) => return VerifyOutcome::Clean,
                (InputRecord::Link { target: exp }, PreCallEntry::Link { target: got, .. })
                    if exp == got =>
                {
                    return VerifyOutcome::Clean;
                }
                (
                    InputRecord::File {
                        link_target: exp_link,
                        stat: exp_stat,
                        ..
                    },
                    PreCallEntry::File {
                        link: got_link,
                        stat: got_stat,
                    },
                ) if exp_link.as_deref() == got_link.as_ref().map(|(_, t)| t.as_str())
                    && exp_stat == got_stat
                    && is_quiet(got_stat, now) =>
                {
                    return VerifyOutcome::Clean;
                }
                _ => {}
            }
        }
        let (got_link, got_stat, exp_stat, exp_hash) = match (expected, self.entry_ref(path)) {
            (InputRecord::Absent, LiveEntry::Absent)
            | (InputRecord::Dir, LiveEntry::Dir)
            | (InputRecord::Unreadable, LiveEntry::Unreadable) => {
                return VerifyOutcome::Clean;
            }
            (InputRecord::Unreadable, LiveEntry::File { .. }) => {
                return match self.sha256(path) {
                    None => VerifyOutcome::Clean,
                    Some(_) => VerifyOutcome::Mismatch,
                };
            }
            (InputRecord::Link { target: exp }, LiveEntry::Link { target: got }) if exp == got => {
                return VerifyOutcome::Clean;
            }
            (
                InputRecord::File {
                    link_target: exp_link,
                    stat: exp_stat,
                    sha256: exp_hash,
                },
                LiveEntry::File {
                    link_target: got_link,
                    stat: got_stat,
                },
            ) => {
                if exp_link != got_link {
                    return VerifyOutcome::Mismatch;
                }
                if exp_stat == got_stat && is_quiet(got_stat, now) {
                    return VerifyOutcome::Clean;
                }
                if got_stat.size() != exp_stat.size() {
                    return VerifyOutcome::Mismatch;
                }
                (got_link.clone(), got_stat.clone(), exp_stat, exp_hash)
            }
            _ => return VerifyOutcome::Mismatch,
        };
        let Some(actual_hash) = self.sha256(path) else {
            return VerifyOutcome::Mismatch;
        };
        if actual_hash != *exp_hash {
            return VerifyOutcome::Mismatch;
        }
        if *exp_stat != got_stat {
            return VerifyOutcome::ContentMatched(InputRecord::File {
                link_target: got_link,
                stat: got_stat,
                sha256: actual_hash,
            });
        }
        VerifyOutcome::Clean
    }

    /// What a record holds for `path` now, with the hash of a file's bytes. `None` means the file
    /// changed while it was read.
    pub(super) fn capture_record(&mut self, path: &Path) -> Option<InputRecord> {
        let entry = self.entry(path);
        Some(match &entry {
            LiveEntry::Absent => InputRecord::Absent,
            LiveEntry::Dir => InputRecord::Dir,
            LiveEntry::Link { target } => InputRecord::Link {
                target: target.clone(),
            },
            LiveEntry::File { link_target, stat } => {
                let sha256 = self.sha256(path);
                if probe_live(path) != entry {
                    return None;
                }
                match sha256 {
                    Some(sha256) => InputRecord::File {
                        link_target: link_target.clone(),
                        stat: stat.clone(),
                        sha256,
                    },
                    None => InputRecord::Unreadable,
                }
            }
            LiveEntry::Unreadable => InputRecord::Unreadable,
        })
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
        let package = fastgate_base::path::canonical(package_root)
            .unwrap_or_else(|_| package_root.to_path_buf());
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
        let top = fastgate_base::path::canonical(&top).unwrap_or(top);
        Ok(match self.git_lists.entry(top) {
            Entry::Occupied(listed) => listed.into_mut(),
            Entry::Vacant(slot) => {
                let listed = list_git_files(slot.key())?;
                slot.insert(listed)
            }
        })
    }
}

fn live_from_pre(pre: &PreCallEntry) -> LiveEntry {
    match pre {
        PreCallEntry::Absent => LiveEntry::Absent,
        PreCallEntry::Dir(_) => LiveEntry::Dir,
        PreCallEntry::Link { target, .. } => LiveEntry::Link {
            target: target.clone(),
        },
        PreCallEntry::File { link, stat } => LiveEntry::File {
            link_target: link.as_ref().map(|(_, t)| t.clone()),
            stat: stat.clone(),
        },
        PreCallEntry::Other(_) | PreCallEntry::Unreadable => LiveEntry::Unreadable,
    }
}

fn probe_live(path: &Path) -> LiveEntry {
    live_from_pre(&super::discover::probe_pre_call(path))
}

/// What one unit read: its paths, and the environment variables it named.
#[derive(Default)]
pub(super) struct UnitInputs {
    pub paths: BTreeSet<PathBuf>,
    pub env: BTreeSet<String>,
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
    if loc.is_build_script {
        return build_script_inputs(loc, outputs, cache);
    }
    let dep_path = loc
        .dep_info
        .as_deref()
        .ok_or_else(|| format!("missing dep-info path for `{}`", loc.label))?;
    let text = fs::read_to_string(dep_path)
        .map_err(|_| format!("could not read dep-info for `{}`", loc.label))?;
    let parsed = crate::dep_info::parse(&text, workspace_root)
        .ok_or_else(|| format!("could not parse dep-info for `{}`", loc.label))?;
    let mut read = UnitInputs {
        env: crate::dep_info::env_names(&text),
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
) -> Result<UnitInputs, String> {
    let fp_json = loc
        .fp_json
        .as_deref()
        .ok_or_else(|| format!("missing build-script fingerprint path for `{}`", loc.label))?;
    let bytes = fs::read(fp_json).map_err(|_| {
        format!(
            "could not read build-script fingerprint for `{}`",
            loc.label
        )
    })?;
    let doc: Value = serde_json::from_slice(&bytes)
        .map_err(|_| format!("invalid build-script fingerprint for `{}`", loc.label))?;
    let local = doc.get("local").and_then(Value::as_array).ok_or_else(|| {
        format!(
            "build-script fingerprint missing `local` for `{}`",
            loc.label
        )
    })?;
    let has = |kind: &str| local.iter().any(|item| item.get(kind).is_some());
    let mut read = UnitInputs::default();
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
