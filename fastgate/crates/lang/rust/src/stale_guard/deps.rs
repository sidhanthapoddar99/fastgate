//! Multi-call dependency verification and minimal hash-file invalidation.
//!
//! A fresh unit is trusted only when every dependency in its Cargo fingerprint JSON was also
//! fresh in the same call. Any compiled unit with a fresh dependent triggers another Cargo call
//! without emptying the dependent's hash file, because Cargo sees the dependency's newer output
//! on the next call and rebuilds the dependent itself. Only a unit whose own inputs did not match
//! has its fingerprint hash file emptied. At most three Cargo calls run before failing with the
//! remaining units named.

pub(super) mod cargo_lock;

use super::inputs::{self, LiveCache};
use super::locate::UnitLocation;
use super::{Session, state};
use cargo_lock::{empty_hash_file, remove_fingerprint};
use serde::Deserialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

const MAX_FINGERPRINT_JSON_BYTES: usize = 8 * 1024 * 1024;
pub(crate) const MAX_CALLS: usize = 4;

/// Decision returned at the end of each Cargo call in the guard loop.
pub(crate) enum NextAction {
    /// Every fresh unit and its dependencies were verified cleanly; record what was compiled.
    Done,
    /// Caller must acquire the build folder's exclusive retry lock, then call
    /// [`Session::prepare_retry`] with `reset_units` before running Cargo again.
    Retry { reset_units: bool },
    /// Guard could not verify or converge within [`MAX_CALLS`] calls; stop the target with exit 3.
    Failed(String),
}

#[derive(Deserialize)]
struct FingerprintDeps {
    #[serde(default)]
    deps: Vec<Value>,
}

/// Returns whether a fingerprint hash file exists and has non-zero length.
pub(super) fn hash_file_non_empty(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.is_file() && meta.len() > 0)
}

struct DepInfo {
    own_hashes: Option<[u64; 2]>,
    deps: Vec<(String, u64)>,
}

struct DirtySeeds {
    hashes: BTreeSet<u64>,
    lib_crates: BTreeSet<String>,
    build_script_pkgs: BTreeSet<PathBuf>,
    custom_build_pkgs: BTreeSet<PathBuf>,
    fallback_all: bool,
}

impl DirtySeeds {
    fn from_units<'a>(units: impl Iterator<Item = &'a mut UnitLocation>) -> Self {
        let mut seeds = Self {
            hashes: BTreeSet::new(),
            lib_crates: BTreeSet::new(),
            build_script_pkgs: BTreeSet::new(),
            custom_build_pkgs: BTreeSet::new(),
            fallback_all: false,
        };
        for loc in units {
            seeds.add_unit(loc);
        }
        seeds
    }

    fn add_unit(&mut self, loc: &mut UnitLocation) {
        let _ = loc.ensure_resolved();
        if loc.is_build_script {
            self.build_script_pkgs.insert(loc.package_root.clone());
        } else if loc.label.ends_with("(custom-build)") {
            // Every package's `build.rs` binary shares the crate name `build_script_build`, so
            // scope it strictly to its own package's `run-build-script` unit.
            self.custom_build_pkgs.insert(loc.package_root.clone());
            return;
        }
        if let Some(pair) = loc.hash_file.as_deref().and_then(read_unit_hashes) {
            self.hashes.extend(pair);
        }
        // Only libraries and proc-macros (never tests, binaries, examples, or benches) may fall
        // back to matching by crate name when a dependency's fingerprint hash changed during
        // compilation; exact fingerprint hashes above still match artifact dependencies.
        if loc.can_be_dep && !loc.is_build_script {
            if !loc.crate_name.is_empty() {
                self.lib_crates.insert(loc.crate_name.clone());
            } else if self.hashes.is_empty() {
                self.fallback_all = true;
            }
        }
    }

    fn matches(
        &self,
        loc: &UnitLocation,
        deps: &[(String, u64)],
        trusted_hashes: &HashSet<u64>,
    ) -> bool {
        if self.fallback_all {
            return true;
        }
        if loc.is_build_script {
            return self.custom_build_pkgs.contains(&loc.package_root)
                || deps.iter().any(|(_, hash)| self.hashes.contains(hash));
        }
        if !loc.label.ends_with("(custom-build)")
            && self.build_script_pkgs.contains(&loc.package_root)
        {
            return true;
        }
        deps.iter().any(|(name, hash)| {
            self.hashes.contains(hash)
                || (name != "build_script_build"
                    && self.lib_crates.contains(name)
                    && !trusted_hashes.contains(hash))
        })
    }
}

/// Trusted units not yet known to depend on a dirty one, with what their fingerprints name.
struct Spread {
    seeds: DirtySeeds,
    trusted: BTreeMap<PathBuf, (UnitLocation, DepInfo)>,
    trusted_hashes: HashSet<u64>,
}

impl Spread {
    fn new(seeds: DirtySeeds, units: &BTreeMap<PathBuf, UnitLocation>) -> Self {
        let mut trusted = BTreeMap::new();
        let mut trusted_hashes = HashSet::with_capacity(units.len() * 2);
        for (key, loc) in units {
            let mut loc = loc.clone();
            let _ = loc.ensure_resolved();
            let own_hashes = loc.hash_file.as_deref().and_then(read_unit_hashes);
            trusted_hashes.extend(own_hashes.into_iter().flatten());
            let deps = loc.fp_json.as_deref().map(read_deps).unwrap_or_default();
            trusted.insert(key.clone(), (loc, DepInfo { own_hashes, deps }));
        }
        Self {
            seeds,
            trusted,
            trusted_hashes,
        }
    }

    /// Takes out every unit that depends on a dirty one, directly or through another it takes out.
    fn dependents(&mut self) -> Vec<UnitLocation> {
        let mut found = Vec::new();
        loop {
            let hit: Vec<PathBuf> = self
                .trusted
                .iter()
                .filter(|(_, (loc, info))| {
                    self.seeds.matches(loc, &info.deps, &self.trusted_hashes)
                })
                .map(|(key, _)| key.clone())
                .collect();
            if hit.is_empty() {
                return found;
            }
            for key in hit {
                let Some((mut loc, info)) = self.trusted.remove(&key) else {
                    continue;
                };
                for hash in info.own_hashes.into_iter().flatten() {
                    self.trusted_hashes.remove(&hash);
                    self.seeds.hashes.insert(hash);
                }
                self.seeds.add_unit(&mut loc);
                found.push(loc);
            }
        }
    }
}

/// Moves out of `trusted` every unit that directly or transitively depends on any unit in
/// `compiled` or `untrusted` according to Cargo's fingerprint JSON `deps`. Zero fingerprint files
/// are read when both are empty (the hot path for unchanged runs).
pub(super) fn find_stale_dependents(
    compiled: &mut BTreeMap<PathBuf, UnitLocation>,
    untrusted: &mut BTreeMap<PathBuf, UnitLocation>,
    trusted: &mut BTreeMap<PathBuf, UnitLocation>,
) -> Vec<UnitLocation> {
    if compiled.is_empty() && untrusted.is_empty() {
        return Vec::new();
    }
    let seeds = DirtySeeds::from_units(compiled.values_mut().chain(untrusted.values_mut()));
    let stale = Spread::new(seeds, trusted).dependents();
    for loc in &stale {
        trusted.remove(&loc.unit_key);
    }
    stale
}

/// Checks whether a fresh test binary transitively depends on any unit that compiled in this call.
/// Returns `false` immediately without disk I/O when nothing has compiled yet.
pub(super) fn has_compiled_dependency(
    target: &Path,
    compiled: &mut BTreeMap<PathBuf, UnitLocation>,
    trusted: &BTreeMap<PathBuf, UnitLocation>,
) -> bool {
    if compiled.is_empty() {
        return false;
    }
    let seeds = DirtySeeds::from_units(compiled.values_mut());
    let stale = Spread::new(seeds, trusted).dependents();
    stale.iter().any(|loc| loc.unit_key == target)
}

fn read_unit_hashes(hash_file: &Path) -> Option<[u64; 2]> {
    let bytes = fastgate_base::fs::regular::read(hash_file, 128).ok()??;
    let text = std::str::from_utf8(&bytes).ok()?.trim();
    if text.len() != 16 {
        return None;
    }
    let mut raw = [0u8; 8];
    for (i, slot) in raw.iter_mut().enumerate() {
        *slot = u8::from_str_radix(&text[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some([u64::from_le_bytes(raw), u64::from_be_bytes(raw)])
}

fn read_deps(fingerprint_json: &Path) -> Vec<(String, u64)> {
    let Ok(Some(bytes)) =
        fastgate_base::fs::regular::read(fingerprint_json, MAX_FINGERPRINT_JSON_BYTES)
    else {
        return Vec::new();
    };
    let Ok(parsed) = serde_json::from_slice::<FingerprintDeps>(&bytes) else {
        return Vec::new();
    };
    parsed
        .deps
        .iter()
        .filter_map(|entry| {
            let arr = entry.as_array()?;
            let name = arr.get(1)?.as_str()?.to_owned();
            let hash = arr.last()?.as_u64()?;
            Some((name, hash))
        })
        .collect()
}

impl Session {
    /// Finishes inspection of Cargo call `call_number` (1-based) and decides whether the build
    /// is verified, needs another Cargo call (emptying only units whose own inputs mismatched,
    /// never dependents), or failed to converge after [`MAX_CALLS`].
    pub(crate) fn end_call(&mut self, call_number: usize) -> NextAction {
        self.finish_call_messages();
        if let Some(first) = self.unlocatable.first() {
            return NextAction::Failed(format!("stale-build guard could not verify unit: {first}"));
        }

        let stale_dependents = find_stale_dependents(
            &mut self.call_compiled,
            &mut self.call_untrusted,
            &mut self.call_trusted,
        );
        for (key, loc) in &self.call_compiled {
            if let Some(invoked) = state::read_mtime(&loc.invoked_path) {
                self.compiled_invoked.insert(key.clone(), invoked);
            }
            self.all_compiled.insert(key.clone(), loc.clone());
        }
        for (key, read) in std::mem::take(&mut self.call_trusted_inputs) {
            if self.call_trusted.contains_key(&key) {
                self.observed.insert(key, read);
            }
        }

        if self.call_untrusted.is_empty() && stale_dependents.is_empty() {
            return NextAction::Done;
        }

        for loc in &stale_dependents {
            self.flagged_units.insert(loc.label.clone());
        }
        if self.flagged_files.is_empty() && !stale_dependents.is_empty() {
            self.flagged_files
                .insert("fresh dependent of compiled unit".into());
        }

        if call_number >= MAX_CALLS {
            let names: Vec<String> = self
                .call_untrusted
                .values()
                .chain(stale_dependents.iter())
                .map(|loc| loc.label.clone())
                .collect();
            return NextAction::Failed(format!(
                "stale-build guard: units remained stale after {MAX_CALLS} calls: {}",
                names.join(", ")
            ));
        }

        // Remember stale dependents for the reset, if the next calls do not converge.
        self.pending_reset_units = self
            .call_untrusted
            .values()
            .chain(stale_dependents.iter())
            .cloned()
            .collect();
        NextAction::Retry {
            reset_units: call_number + 1 == MAX_CALLS,
        }
    }

    /// Runs under the build folder's exclusive retry lock before launching the retry Cargo call.
    /// For calls 2–3, empties ONLY units whose own inputs failed verification; for the final
    /// fallback call (call 4), acquires Cargo's own exclusive build lock(s), removes the named
    /// units' fingerprint folders and `.rec` files, and releases Cargo's lock before returning.
    /// If Cargo's lock cannot be had before `deadline`, skips the removal and returns a note.
    pub(crate) fn prepare_retry(
        &mut self,
        reset_units: bool,
        deadline: std::time::Instant,
    ) -> Result<Option<String>, String> {
        let mut emptied = BTreeSet::new();
        let mut to_reset = std::mem::take(&mut self.pending_reset_units);
        if !reset_units {
            to_reset.clear();
            for (key, loc) in &mut self.call_untrusted {
                let resolved = loc.ensure_resolved().is_ok();
                let Some(hash_file) = loc.hash_file.as_deref().filter(|_| resolved) else {
                    // A Cargo that was stopped halfway left this unit without all its files, and
                    // still calls it fresh. Without its fingerprint Cargo builds it again.
                    to_reset.push(loc.clone());
                    continue;
                };
                empty_hash_file(&self.build_dir, hash_file).map_err(|why| {
                    format!(
                        "stale-build guard could not invalidate `{}`: {why}",
                        loc.label
                    )
                })?;
                emptied.insert(key.clone());
            }
        }
        let skip_note = self.reset(to_reset, &mut emptied, deadline)?;
        self.emptied = emptied;
        if !self.emptied.is_empty() {
            self.emptied_at = state::touch_marker(&self.build_dir);
        } else {
            self.emptied_at = None;
        }
        self.retried = true;
        self.call_compiled.clear();
        self.call_trusted.clear();
        self.call_untrusted.clear();
        self.compiled_msgs.clear();
        self.pending_build_scripts.clear();
        self.live = LiveCache::new();
        Ok(skip_note)
    }

    /// Removes the fingerprints of `units` under Cargo's own lock and adds them to `emptied`.
    /// Returns a note when the lock stayed busy until `deadline`, and then nothing is removed.
    fn reset(
        &mut self,
        mut units: Vec<UnitLocation>,
        emptied: &mut BTreeSet<PathBuf>,
        deadline: std::time::Instant,
    ) -> Result<Option<String>, String> {
        let mut folders = Vec::new();
        for loc in &mut units {
            let _ = loc.ensure_resolved();
            folders.extend(loc.fingerprint_dir());
        }
        let Some(cargo_guard) =
            cargo_lock::acquire_for_folders(&self.build_dir, &folders, deadline)?
        else {
            let note = "stale-build guard skipped removing Cargo fingerprints because Cargo's build lock could not be acquired before the deadline".to_owned();
            self.flagged_files.insert(note.clone());
            return Ok(Some(note));
        };
        for loc in units {
            if let Some(folder) = loc.fingerprint_dir() {
                remove_fingerprint(&self.build_dir, &folder).map_err(|why| {
                    format!("stale-build guard could not reset `{}`: {why}", loc.label)
                })?;
            }
            state::remove_unit_record(&self.build_dir, &loc.unit_key);
            self.compiled_invoked.remove(&loc.unit_key);
            self.recorded.remove(&loc.unit_key);
            emptied.insert(loc.unit_key);
        }
        drop(cargo_guard);
        Ok(None)
    }

    /// Feeds the complete stdout of a retry call into this session before
    /// calling [`Self::end_call`].
    pub(crate) fn observe_retry_output(&mut self, stdout: &[u8]) {
        for line in stdout.split(|&b| b == b'\n').filter(|l| !l.is_empty()) {
            self.observe_line(line);
        }
    }

    pub(super) fn unit_inputs_unchanged_since_before(&mut self, loc: &mut UnitLocation) -> bool {
        if loc.ensure_resolved().is_err() {
            return false;
        }
        let Ok(read) =
            inputs::unit_inputs(loc, &self.workspace_root, &self.outputs, &mut self.live)
        else {
            return false;
        };
        self.first_moved(&read.paths, None).is_none()
    }
}
