//! Multi-call dependency verification and minimal hash-file invalidation.
//!
//! A fresh unit is trusted only when every dependency in its Cargo fingerprint JSON was also
//! fresh in the same call. Any compiled unit with a fresh dependent triggers another Cargo call
//! without emptying the dependent's hash file, because Cargo sees the dependency's newer output
//! on the next call and rebuilds the dependent itself. So does a unit that another build made since
//! the call began. Only a unit whose own inputs did not match has its fingerprint hash file emptied.
//! After [`MAX_CALLS`] the guard fails with the remaining units named.

pub(super) mod cargo_lock;

use super::discover::FirstParty;
use super::inputs::{self, LiveCache};
use super::locate::{Kind, UnitLocation};
use super::{Session, state};
use cargo_lock::{empty_hash_file, remove_fingerprint};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::time::Instant;

const MAX_FINGERPRINT_JSON_BYTES: usize = 8 * 1024 * 1024;
pub(crate) const MAX_CALLS: usize = 4;

/// Decision returned at the end of each Cargo call in the guard loop.
pub(crate) enum NextAction {
    /// Every fresh unit and its dependencies were verified cleanly; record what was compiled.
    Done,
    /// [`Session::next_call`] must prepare the stale units under the retry lock.
    Retry { reset_units: bool },
}

/// What names a dirty unit in the fingerprints of the units that depend on it.
#[derive(Default)]
struct DirtySeeds {
    hashes: BTreeSet<u64>,
    lib_crates: BTreeSet<String>,
    lib_packages: BTreeSet<String>,
    build_script_pkgs: BTreeSet<PathBuf>,
    linked_packages: BTreeSet<String>,
    custom_build_pkgs: BTreeSet<PathBuf>,
}

impl DirtySeeds {
    fn add_unit(&mut self, loc: &mut UnitLocation, first_party: &FirstParty) {
        let _ = loc.ensure_resolved();
        match &loc.kind {
            Kind::ScriptRun => {
                self.build_script_pkgs.insert(loc.package_root.clone());
                let linked = first_party.linked(&loc.package_root);
                self.linked_packages.extend(linked.cloned());
            }
            // Every package's `build.rs` binary shares the crate name `build_script_build`, so
            // scope it strictly to its own package's `run-build-script` unit.
            Kind::Script => {
                self.custom_build_pkgs.insert(loc.package_root.clone());
                return;
            }
            // Only a library may match by name too, its own or a dependent's for it, when its
            // fingerprint hash changed during compilation. Exact hashes still match artifact
            // dependencies.
            Kind::Library { package, name } => {
                self.lib_crates.insert(name.clone());
                self.lib_packages.insert(package.clone());
            }
            Kind::Other => {}
        }
        self.hashes.extend(read_unit_hash(loc));
    }

    fn matches(
        &self,
        loc: &UnitLocation,
        deps: &[(String, u64)],
        trusted_hashes: &HashSet<u64>,
        first_party: &FirstParty,
    ) -> bool {
        let by_package = match loc.kind {
            Kind::ScriptRun => self.custom_build_pkgs.contains(&loc.package_root),
            Kind::Script => false,
            _ => self.build_script_pkgs.contains(&loc.package_root),
        };
        // All build scripts have one name, so a script is tied to the one it reads by its package.
        let by_name = |name: &String| match loc.kind {
            Kind::ScriptRun => first_party.uses(&loc.package_root, None, &self.linked_packages),
            _ => {
                self.lib_crates.contains(name)
                    || first_party.uses(&loc.package_root, Some(name), &self.lib_packages)
            }
        };
        by_package
            || deps.iter().any(|(name, hash)| {
                self.hashes.contains(hash) || (!trusted_hashes.contains(hash) && by_name(name))
            })
    }
}

/// Every trusted unit that depends on one of `dirty`, directly or through another trusted one,
/// according to Cargo's fingerprint JSON `deps`. With nothing dirty, as in an unchanged run, it
/// reads no file.
fn dependents<'a>(
    dirty: impl Iterator<Item = &'a mut UnitLocation>,
    trusted: &BTreeMap<PathBuf, UnitLocation>,
    first_party: &FirstParty,
) -> Vec<UnitLocation> {
    let mut found = Vec::new();
    let mut dirty = dirty.peekable();
    if dirty.peek().is_none() {
        return found;
    }
    let mut seeds = DirtySeeds::default();
    dirty.for_each(|loc| seeds.add_unit(loc, first_party));
    let named = trusted.values().cloned().map(|mut loc| {
        let _ = loc.ensure_resolved();
        let deps = loc.fp_json.as_deref().map(read_deps).unwrap_or_default();
        (read_unit_hash(&loc), deps, loc)
    });
    let mut left: Vec<_> = named.collect();
    loop {
        let trusted_hashes: HashSet<u64> = left.iter().filter_map(|(own, ..)| *own).collect();
        let hit;
        (hit, left) = left.into_iter().partition::<Vec<_>, _>(|(_, deps, loc)| {
            seeds.matches(loc, deps, &trusted_hashes, first_party)
        });
        if hit.is_empty() {
            return found;
        }
        for (_, _, mut loc) in hit {
            seeds.add_unit(&mut loc, first_party);
            found.push(loc);
        }
    }
}

/// Checks whether a fresh test binary transitively depends on any unit that compiled in this call.
pub(super) fn has_compiled_dependency(
    target: &Path,
    compiled: &mut BTreeMap<PathBuf, UnitLocation>,
    trusted: &BTreeMap<PathBuf, UnitLocation>,
    first_party: &FirstParty,
) -> bool {
    let stale = dependents(compiled.values_mut(), trusted, first_party);
    stale.iter().any(|loc| loc.unit_key == target)
}

/// The hash that other units name this one by. Cargo writes its bytes lowest first.
fn read_unit_hash(loc: &UnitLocation) -> Option<u64> {
    let bytes = fastgate_base::fs::regular::read(&loc.hash_file()?, 128).ok()??;
    let text = std::str::from_utf8(&bytes).ok()?.trim();
    if text.len() != 16 {
        return None;
    }
    u64::from_str_radix(text, 16).ok().map(u64::swap_bytes)
}

fn read_deps(fingerprint_json: &Path) -> Vec<(String, u64)> {
    let Ok(Some(bytes)) =
        fastgate_base::fs::regular::read(fingerprint_json, MAX_FINGERPRINT_JSON_BYTES)
    else {
        return Vec::new();
    };
    let parsed = serde_json::from_slice::<Value>(&bytes).unwrap_or_default();
    let deps = parsed.get("deps").and_then(Value::as_array);
    let named = deps.into_iter().flatten().filter_map(|entry| {
        let entry = entry.as_array()?;
        Some((entry.get(1)?.as_str()?.to_owned(), entry.last()?.as_u64()?))
    });
    named.collect()
}

impl Session {
    /// Finishes inspection of Cargo call `call_number` (1-based) and decides whether the build
    /// is verified or needs another Cargo call (emptying only units whose own inputs mismatched,
    /// never dependents). A build that cannot be verified, or did not converge after
    /// [`MAX_CALLS`], is an error, which stops the target with exit 3 once the rest is recorded.
    pub(crate) fn end_call(&mut self, call_number: usize) -> Result<NextAction, String> {
        self.judge_call(call_number).inspect_err(|_| self.record())
    }

    fn judge_call(&mut self, call_number: usize) -> Result<NextAction, String> {
        self.finish_call_messages();
        if let Some(first) = self.unlocatable.first() {
            return Err(format!("stale-build guard could not verify unit: {first}"));
        }

        let compiled = self.call_compiled.values_mut();
        let dirty = compiled.chain(self.call_untrusted.values_mut());
        let mut stale_dependents = dependents(dirty, &self.call_trusted, &self.first_party);
        stale_dependents.append(&mut self.call_moved);
        for loc in &stale_dependents {
            self.call_trusted.remove(&loc.unit_key);
        }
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
            return Ok(NextAction::Done);
        }

        for loc in &stale_dependents {
            self.flagged_units.insert(loc.label.clone());
        }
        if self.flagged_files.is_empty() && !stale_dependents.is_empty() {
            self.flagged_files
                .insert("fresh dependent of compiled unit".into());
        }

        let dirty = self.call_untrusted.values().chain(&stale_dependents);
        if call_number >= MAX_CALLS {
            let names: Vec<&str> = dirty.map(|loc| loc.label.as_str()).collect();
            return Err(format!(
                "stale-build guard: units remained stale after {MAX_CALLS} calls: {}",
                names.join(", ")
            ));
        }

        // Remember stale dependents for the reset, if the next calls do not converge.
        self.pending_reset_units = dirty.cloned().collect();
        Ok(NextAction::Retry {
            reset_units: call_number + 1 == MAX_CALLS,
        })
    }

    /// Returns true when another Cargo call is needed and its inputs are ready.
    /// The first call releases Cargo's lock before we take the retry lock. Keep that lock
    /// across all retries so concurrent builds cannot keep emptying each other's units.
    /// The lock order is `retry.lock`, then `folder.lock`, then `.cargo-lock`.
    pub(crate) fn next_call<L, E>(
        &mut self,
        call: usize,
        held: &mut Option<L>,
        take: impl FnOnce(&Self) -> Result<Option<L>, E>,
        deadline: impl FnOnce() -> Instant,
        fail: impl Fn(String) -> E,
        note: impl FnOnce(&str),
    ) -> Result<bool, E> {
        let NextAction::Retry { reset_units } = self.end_call(call).map_err(&fail)? else {
            return Ok(false);
        };
        if held.is_none() {
            *held = take(self)?;
        }
        if let Some(message) = self.prepare_retry(reset_units, deadline()).map_err(fail)? {
            note(&message);
        }
        Ok(true)
    }

    /// Runs under the build folder's exclusive retry lock before launching the retry Cargo call.
    /// For calls 2–3, empties ONLY units whose own inputs failed verification; for the final
    /// fallback call (call 4), acquires Cargo's own exclusive build lock(s), removes the named
    /// units' fingerprint folders and `.rec` files, and releases Cargo's lock before returning.
    /// If Cargo's lock cannot be had before `deadline`, skips the removal and returns a note.
    pub(super) fn prepare_retry(
        &mut self,
        reset_units: bool,
        deadline: Instant,
    ) -> Result<Option<String>, String> {
        let prepared = self.empty_units(reset_units, deadline);
        prepared.inspect_err(|_| self.record())
    }

    fn empty_units(
        &mut self,
        reset_units: bool,
        deadline: Instant,
    ) -> Result<Option<String>, String> {
        let mut emptied = BTreeSet::new();
        let mut to_reset = std::mem::take(&mut self.pending_reset_units);
        if !reset_units {
            to_reset.clear();
            for (key, loc) in &mut self.call_untrusted {
                let resolved = loc.ensure_resolved().is_ok();
                let Some(hash_file) = loc.hash_file().filter(|_| resolved) else {
                    // A Cargo that was stopped halfway left this unit without all its files, and
                    // still calls it fresh. Without its fingerprint Cargo builds it again.
                    to_reset.push(loc.clone());
                    continue;
                };
                empty_hash_file(&self.build_dir, &hash_file).map_err(|why| {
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
        self.call_started = state::touch_marker(&self.build_dir);
        self.retried = true;
        self.call_compiled.clear();
        self.call_trusted.clear();
        self.call_untrusted.clear();
        self.compiled_msgs.clear();
        self.pending_build_scripts.clear();
        self.live = LiveCache::default();
        Ok(skip_note)
    }

    /// Removes the fingerprints of `units` under Cargo's own lock and adds them to `emptied`.
    /// Returns a note when the lock stayed busy until `deadline`, and then nothing is removed.
    fn reset(
        &mut self,
        mut units: Vec<UnitLocation>,
        emptied: &mut BTreeSet<PathBuf>,
        deadline: Instant,
    ) -> Result<Option<String>, String> {
        let mut folders = Vec::new();
        for loc in &mut units {
            let _ = loc.ensure_resolved();
            folders.extend(loc.fingerprint_dir());
        }
        let locks = cargo_lock::cargo_lock_paths(&self.build_dir, &folders);
        let Some(cargo_guard) = cargo_lock::acquire_all(&locks, deadline)? else {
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

    /// Feeds stdout that was not followed line by line into this session before
    /// calling [`Self::end_call`].
    pub(crate) fn observe_output(&mut self, stdout: &[u8]) {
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
