//! Rust stale-build guard: ask Cargo, then verify every first-party unit Cargo called fresh.
//!
//! A first-party unit that Cargo reports as fresh is trusted only when fastgate recorded what it
//! was compiled from, those exact contents (plus `invoked.timestamp` to the nanosecond, absolute
//! package root, and `rustc -vV`) match disk now, and every dependency in its fingerprint JSON
//! was also fresh in the same call. Any unit whose own inputs mismatch has its fingerprint hash
//! file emptied; any fresh dependent of a compiled unit simply runs Cargo again without emptying
//! (up to three calls total).

mod deps;
mod discover;
mod inputs;
mod locate;
mod messages;
mod observed;
mod record;
mod state;

use crate::metadata::lint::Metadata as LintMetadata;
use crate::metadata::runner::Metadata;
use crate::toolchain::CompilerStamp;
use discover::PreCallEntry;
use fastgate_run::contract::CompiledInputs;
use inputs::{LiveCache, VerifyOutcome, walk::Outputs};
use locate::UnitLocation;
use messages::{FirstPartyMessage, RustcInfoSnap};
use state::{Timestamp, UnitRecord};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub(crate) use deps::{MAX_CALLS, NextAction};
pub(crate) use messages::output_dirs;
pub(crate) use observed::{ObservedInputs, other_members};
pub(crate) use state::forget_gone;

/// One guarded Cargo build: its first call, the retries, and the records of what it compiled.
pub(crate) struct Session {
    workspace_root: PathBuf,
    target_dir: PathBuf,
    build_dir: PathBuf,
    compiler: Option<String>,
    wrappers: String,
    rustc_info_before: Option<RustcInfoSnap>,
    outputs: Outputs,
    first_party_roots: BTreeSet<PathBuf>,
    package_roots: HashMap<String, PathBuf>,
    package_names: HashMap<String, String>,
    before: Arc<HashMap<PathBuf, PreCallEntry>>,
    max_prior_invoked: Option<Timestamp>,
    call_mark: Option<Timestamp>,
    emptied: BTreeSet<PathBuf>,
    emptied_at: Option<Timestamp>,
    live: LiveCache,
    call_untrusted: BTreeMap<PathBuf, UnitLocation>,
    unlocatable: Vec<String>,
    call_trusted: BTreeMap<PathBuf, UnitLocation>,
    call_trusted_inputs: BTreeMap<PathBuf, (PathBuf, CompiledInputs)>,
    call_compiled: BTreeMap<PathBuf, UnitLocation>,
    all_compiled: BTreeMap<PathBuf, UnitLocation>,
    peer_compiled: BTreeSet<PathBuf>,
    compiled_invoked: BTreeMap<PathBuf, Timestamp>,
    recorded: BTreeMap<PathBuf, Timestamp>,
    compiled_msgs: Vec<FirstPartyMessage>,
    pending_build_scripts: Vec<FirstPartyMessage>,
    pending_reset_units: Vec<UnitLocation>,
    ran_build_script_pkgs: BTreeSet<PathBuf>,
    new_extra_inputs: BTreeSet<PathBuf>,
    prior_invoked: BTreeMap<PathBuf, Timestamp>,
    memo_updates: BTreeMap<PathBuf, UnitRecord>,
    flagged_units: BTreeSet<String>,
    flagged_files: BTreeSet<String>,
    /// What each unit read, with its package's root, when a pass may rest on this build.
    observed: BTreeMap<PathBuf, (PathBuf, CompiledInputs)>,
    collect_observed: bool,
    observed_refusal: Option<String>,
    clock_rolled_back: bool,
    early_blocked: bool,
    retried: bool,
}

impl Session {
    /// Path to the build folder's exclusive retry lock (never taken for the first call).
    pub(crate) fn retry_lock_path(&self) -> PathBuf {
        state::retry_lock_path(&self.build_dir)
    }

    /// Takes the retry lock for a caller that has no build lanes to lend while it waits. A check
    /// that cannot have it before `deadline` gets an error, because it must not wait for ever.
    pub(crate) fn take_retry_lock(
        &self,
        deadline: std::time::Instant,
    ) -> Result<Vec<fastgate_base::fs::flock::FileLock>, String> {
        let path = self.retry_lock_path();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        deps::cargo_lock::acquire_all(&[path], deadline)?.ok_or_else(|| {
            "another fastgate kept rebuilding stale units in this build folder past the time limit"
                .to_owned()
        })
    }

    /// Discovers first-party packages, snapshots their file and folder identities (shared
    /// once per run when `invocation` is non-empty), samples the output folder's clock mark, and
    /// reads this checkout's highest prior recorded timestamp.
    pub(crate) fn begin(
        metadata: &Metadata,
        target_dir: PathBuf,
        build_dir: PathBuf,
        compiler: CompilerStamp,
        invocation: &str,
    ) -> Self {
        let mut sess =
            Self::begin_without_compiler(metadata, target_dir, build_dir, invocation, true);
        sess.set_compiler(compiler);
        sess
    }

    /// [`Self::begin`] without the compiler stamp yet, so callers can run `rustc -vV` concurrently with
    /// first-party discovery and snapshotting and then attach the stamp with [`Self::set_compiler`].
    pub(crate) fn begin_without_compiler(
        metadata: &Metadata,
        target_dir: PathBuf,
        build_dir: PathBuf,
        invocation: &str,
        collect_observed: bool,
    ) -> Self {
        let discovered = discover::discover_first_party(metadata);
        Self::from_parts(
            &metadata.workspace_root,
            discovered,
            target_dir,
            build_dir,
            CompilerStamp::default(),
            invocation,
            collect_observed,
        )
    }

    pub(crate) fn set_compiler(&mut self, compiler: CompilerStamp) {
        self.compiler = compiler.version;
        self.wrappers = compiler.wrappers;
    }

    /// [`Self::begin`] for a Clippy check invocation, whose check units live in Clippy's own output folder.
    pub(crate) fn begin_for_clippy(
        metadata: &LintMetadata,
        target_dir: PathBuf,
        compiler: CompilerStamp,
    ) -> Self {
        let discovered = discover::discover_first_party_lint(metadata);
        Self::from_parts(
            &metadata.workspace_root,
            discovered,
            target_dir.clone(),
            target_dir,
            compiler,
            "",
            false,
        )
    }

    fn from_parts(
        raw_workspace_root: &Path,
        (first_party_roots, package_roots, package_names): (
            BTreeSet<PathBuf>,
            HashMap<String, PathBuf>,
            HashMap<String, String>,
        ),
        target_dir: PathBuf,
        build_dir: PathBuf,
        compiler: CompilerStamp,
        invocation: &str,
        collect_observed: bool,
    ) -> Self {
        let workspace_root = fastgate_base::path::canonical(raw_workspace_root)
            .unwrap_or_else(|_| raw_workspace_root.to_path_buf());
        let outputs = Outputs::in_dirs([&target_dir, &build_dir]);
        // Sample the filesystem clock before the first look, so creating `build_dir` on a cold single-crate
        // checkout cannot mutate the package root's directory mtime after `before` records it.
        let call_mark = state::touch_marker(&build_dir);
        let max_prior_invoked = state::load_max_invoked(&build_dir, &workspace_root);
        let before = discover::snapshot_first_party(
            invocation,
            &build_dir,
            &workspace_root,
            &first_party_roots,
            &outputs.dirs,
        );
        let live = LiveCache::from_before(&before);
        let rustc_info_before = messages::read_rustc_info(&build_dir, &target_dir);
        Self {
            workspace_root,
            target_dir,
            build_dir,
            compiler: compiler.version,
            wrappers: compiler.wrappers,
            rustc_info_before,
            outputs,
            first_party_roots,
            package_roots,
            package_names,
            before,
            max_prior_invoked,
            call_mark,
            emptied: BTreeSet::new(),
            emptied_at: None,
            live,
            call_untrusted: BTreeMap::new(),
            unlocatable: Vec::new(),
            call_trusted: BTreeMap::new(),
            call_trusted_inputs: BTreeMap::new(),
            call_compiled: BTreeMap::new(),
            all_compiled: BTreeMap::new(),
            peer_compiled: BTreeSet::new(),
            compiled_invoked: BTreeMap::new(),
            recorded: BTreeMap::new(),
            compiled_msgs: Vec::new(),
            pending_build_scripts: Vec::new(),
            pending_reset_units: Vec::new(),
            ran_build_script_pkgs: BTreeSet::new(),
            new_extra_inputs: BTreeSet::new(),
            prior_invoked: BTreeMap::new(),
            memo_updates: BTreeMap::new(),
            flagged_units: BTreeSet::new(),
            flagged_files: BTreeSet::new(),
            observed: BTreeMap::new(),
            collect_observed,
            observed_refusal: None,
            clock_rolled_back: false,
            early_blocked: false,
            retried: false,
        }
    }

    /// Whether any unit in this call was untrusted or unlocatable, or early case forwarding was
    /// stopped because a fresh test binary had a compiled dependency.
    fn has_untrusted(&self) -> bool {
        !self.call_untrusted.is_empty() || !self.unlocatable.is_empty()
    }

    /// Inspects one Cargo JSON stdout line as it arrives and returns whether the first call may
    /// forward this line for early test-case streaming.
    ///
    /// A fresh test binary is forwarded only when it is trusted and every direct and indirect
    /// dependency was reported fresh in this call too.
    pub(crate) fn observe_line(&mut self, line: &[u8]) -> bool {
        self.outputs.scripts.extend(messages::script_outputs(line));
        let Some(msg) = messages::parse_message(line) else {
            return !self.early_blocked && !self.has_untrusted();
        };
        match &msg {
            FirstPartyMessage::Artifact {
                fresh: false,
                profile_test,
                ..
            } => {
                if *profile_test {
                    self.flush_pending_build_scripts();
                }
                self.compiled_msgs.push(msg);
                self.record_compiled_eagerly();
                !self.early_blocked && !self.has_untrusted()
            }
            FirstPartyMessage::BuildScript { .. } => {
                self.pending_build_scripts.push(msg);
                !self.early_blocked && !self.has_untrusted()
            }
            FirstPartyMessage::Artifact {
                fresh: true,
                profile_test,
                ..
            } => {
                if *profile_test {
                    self.flush_pending_build_scripts();
                }
                let unit_key = self.observe_fresh_artifact(&msg);
                if self.early_blocked || self.has_untrusted() {
                    self.early_blocked = true;
                    return false;
                }
                if *profile_test
                    && (!self.call_compiled.is_empty() || !self.compiled_msgs.is_empty())
                {
                    self.drain_compiled_msgs();
                    if let Some(key) = unit_key
                        && deps::has_compiled_dependency(
                            &key,
                            &mut self.call_compiled,
                            &self.call_trusted,
                        )
                    {
                        self.early_blocked = true;
                        return false;
                    }
                }
                true
            }
        }
    }

    /// Completes per-call message resolution after Cargo exits.
    pub(super) fn finish_call_messages(&mut self) {
        self.flush_pending_build_scripts();
        self.drain_compiled_msgs();
    }

    fn observe_fresh_artifact(&mut self, msg: &FirstPartyMessage) -> Option<PathBuf> {
        let units = match self.locate(msg).and_then(|loc| self.possible(loc)) {
            Ok(units) => units,
            Err(why) => {
                self.unlocatable.push(why.clone());
                self.flagged_files.insert(why);
                return None;
            }
        };
        let keys: Vec<_> = units.iter().map(|unit| unit.unit_key.clone()).collect();
        for unit in units {
            let prior = state::load_unit(&self.build_dir, &unit.unit_key);
            if let Some(rec) = &prior {
                let invoked = rec.invoked;
                self.prior_invoked.insert(unit.unit_key.clone(), invoked);
            }
            self.check_fresh_unit(unit, prior.as_ref());
        }
        // Cargo builds only the right unit again, so the others must not pass for it later.
        if keys.iter().any(|key| self.call_untrusted.contains_key(key)) {
            for key in &keys {
                self.call_trusted_inputs.remove(key);
                self.memo_updates.remove(key);
                let trusted = self.call_trusted.remove(key);
                if let Some(unit) = trusted.or_else(|| self.call_compiled.remove(key)) {
                    self.mark_untrusted(unit, Vec::new());
                }
            }
        }
        keys.into_iter().next()
    }

    /// Every unit that a file Cargo calls fresh may have come from. It is good only when each of
    /// them is, because equal bytes do not say that the units would be equal again after an edit.
    fn possible(&self, mut loc: UnitLocation) -> Result<Vec<UnitLocation>, String> {
        let mut units = std::mem::take(&mut loc.equal);
        if units.is_empty() {
            return Ok(vec![loc]);
        }
        let label = loc.label.clone();
        units.insert(0, loc);
        let ours = |unit: &UnitLocation| {
            let invoked = self.compiled_invoked.get(&unit.unit_key);
            invoked.is_some() && state::read_mtime(&unit.invoked_path).as_ref() == invoked
        };
        if let Some(at) = units.iter().position(ours) {
            return Ok(vec![units.swap_remove(at)]);
        }
        // Cargo never calls a unit fresh whose fingerprint was emptied.
        units.retain_mut(|unit| {
            let _ = unit.ensure_resolved();
            let hash = unit.hash_file.as_deref();
            hash.is_some_and(deps::hash_file_non_empty)
        });
        if units.is_empty() {
            return Err(format!("no built unit fits the file of `{label}`"));
        }
        Ok(units)
    }

    fn check_fresh_unit(&mut self, mut loc: UnitLocation, prior: Option<&UnitRecord>) {
        // On a retry call, a unit emptied right before this call is accepted as compiled only when
        // another Cargo compiled it strictly after emptying from inputs that have not changed since before the first call.
        if self.emptied.contains(&loc.unit_key) {
            let Some(invoked) = state::read_mtime(&loc.invoked_path) else {
                self.mark_untrusted(loc, vec!["missing invoked.timestamp after retry".into()]);
                return;
            };
            let _ = loc.ensure_resolved();
            let non_empty = loc
                .hash_file
                .as_deref()
                .is_some_and(deps::hash_file_non_empty);
            let rebuilt_by_peer = self.emptied_at.is_some_and(|mark| invoked >= mark) && non_empty;
            if rebuilt_by_peer && self.unit_inputs_unchanged_since_before(&mut loc) {
                self.peer_compiled.insert(loc.unit_key.clone());
                self.call_compiled.insert(loc.unit_key.clone(), loc);
            } else {
                self.mark_untrusted(loc, vec!["remained fresh after invalidation".into()]);
            }
            return;
        }
        // On a retry, a unit we already watched Cargo compile in an earlier call of this same
        // session is trusted for this call as long as its `invoked.timestamp` has not moved.
        // `record()` still checks its inputs against the first look before it saves anything.
        if let Some(&expected_invoked) = self.compiled_invoked.get(&loc.unit_key)
            && state::read_mtime(&loc.invoked_path) == Some(expected_invoked)
        {
            self.call_trusted.insert(loc.unit_key.clone(), loc);
            return;
        }
        self.check_fresh_against_record(loc, prior);
    }

    fn check_fresh_against_record(&mut self, mut loc: UnitLocation, prior: Option<&UnitRecord>) {
        let rec = match self.check_record_header(&loc, prior) {
            Ok(rec) => rec,
            Err(reason) => {
                self.mark_untrusted(loc, vec![reason.into()]);
                return;
            }
        };
        if let Err(reasons) = self.verify_dep_set(&mut loc, rec) {
            self.mark_untrusted(loc, reasons);
            return;
        }
        let updated = match self.verify_recorded_inputs(rec) {
            Ok(updated) => updated,
            Err(reasons) => {
                self.mark_untrusted(loc, reasons);
                return;
            }
        };
        let key = loc.unit_key.clone();
        if self.collect_observed {
            let read = (loc.package_root.clone(), observed::unit_read(rec));
            self.call_trusted_inputs.insert(key.clone(), read);
        }
        self.call_trusted.insert(key.clone(), loc);
        if let Some(refreshed) = updated {
            self.memo_updates.insert(key, refreshed);
        }
    }

    fn check_record_header<'a>(
        &self,
        loc: &UnitLocation,
        prior: Option<&'a UnitRecord>,
    ) -> Result<&'a UnitRecord, &'static str> {
        let invoked = state::read_mtime(&loc.invoked_path).ok_or("missing invoked.timestamp")?;
        let rec = prior.ok_or("unrecorded unit")?;
        if rec.invoked != invoked {
            return Err("invoked.timestamp mismatch");
        }
        if rec.package_root != loc.package_root {
            return Err("package root changed");
        }
        if self.compiler.as_deref() != Some(rec.compiler.as_str()) {
            return Err(if self.compiler.is_none() {
                "compiler version unknown"
            } else {
                "compiler changed"
            });
        }
        if self.wrappers != rec.wrappers {
            return Err("rustc wrapper changed");
        }
        Ok(rec)
    }

    fn verify_dep_set(
        &mut self,
        loc: &mut UnitLocation,
        rec: &UnitRecord,
    ) -> Result<(), Vec<String>> {
        let has_watched_dir = rec
            .inputs
            .values()
            .any(|v| matches!(v, state::InputRecord::Dir | state::InputRecord::Link { .. }));
        let skip = !loc.is_build_script
            && !has_watched_dir
            && rec
                .dep_info
                .as_ref()
                .is_some_and(|(p, stat)| self.live.is_unchanged_file(p, stat));
        if skip {
            return Ok(());
        }
        loc.ensure_resolved().map_err(|why| vec![why])?;
        let live_paths =
            inputs::unit_inputs(loc, &self.workspace_root, &self.outputs, &mut self.live)
                .map_err(|why| vec![why])?
                .paths;
        let mut mismatched: Vec<String> = live_paths
            .iter()
            .filter(|p| !rec.inputs.contains_key(*p))
            .chain(rec.inputs.keys().filter(|p| !live_paths.contains(*p)))
            .map(|p| p.display().to_string())
            .collect();
        mismatched.sort();
        mismatched.dedup();
        if mismatched.is_empty() {
            Ok(())
        } else {
            Err(mismatched)
        }
    }

    fn verify_recorded_inputs(
        &mut self,
        rec: &UnitRecord,
    ) -> Result<Option<UnitRecord>, Vec<String>> {
        let mut mismatched = Vec::new();
        let mut updated = None::<UnitRecord>;
        for (path, expected) in &rec.inputs {
            match self.live.verify(path, expected) {
                VerifyOutcome::Clean => {}
                VerifyOutcome::ContentMatched(fresh_rec) => {
                    updated
                        .get_or_insert_with(|| rec.clone())
                        .inputs
                        .insert(path.clone(), fresh_rec);
                }
                VerifyOutcome::Mismatch => mismatched.push(path.display().to_string()),
            }
        }
        if mismatched.is_empty() {
            Ok(updated)
        } else {
            Err(mismatched)
        }
    }

    fn mark_untrusted(&mut self, loc: UnitLocation, reasons: Vec<String>) {
        self.flagged_units.insert(loc.label.clone());
        for reason in reasons {
            self.flagged_files.insert(reason);
        }
        self.call_untrusted.insert(loc.unit_key.clone(), loc);
    }
}

#[cfg(test)]
mod tests;
