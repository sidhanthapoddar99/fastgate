//! Rust stale-build guard: ask Cargo, then verify every first-party unit Cargo called fresh.
//!
//! A first-party unit that Cargo reports as fresh is trusted only when fastgate recorded what it
//! was compiled from, those exact contents (plus `invoked.timestamp` to the nanosecond, absolute
//! package root, and `rustc -vV`) match disk now, and every dependency in its fingerprint JSON
//! was also fresh in the same call. Any unit whose own inputs mismatch has its fingerprint hash
//! file emptied; any fresh dependent of a compiled unit simply runs Cargo again without emptying
//! (up to [`MAX_CALLS`] calls total).

mod deps;
mod discover;
mod inputs;
mod locate;
mod messages;
mod observed;
mod record;
mod scripts;
mod state;

use crate::metadata::lint::Metadata as LintMetadata;
use crate::metadata::runner::Metadata;
use crate::toolchain::CompilerStamp;
use discover::{FirstParty, Member, Snapshot};
use fastgate_reuse::compiled::CompiledInputs;
use inputs::{LiveCache, VerifyOutcome, walk::Outputs};
use locate::{Kind, UnitLocation};
use messages::{FirstPartyMessage, RustcInfoSnap};
use state::{InputRecord, Timestamp, UnitRecord};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub(crate) use deps::{MAX_CALLS, NextAction};
pub(crate) use messages::{output_dirs, output_dirs_for};
pub(crate) use observed::{ObservedInputs, other_members};
pub(crate) use state::{forget_gone, has_records, store_dir};

/// One guarded Cargo build: its first call, the retries, and the records of what it compiled.
#[derive(Default)]
pub(crate) struct Session {
    workspace_root: PathBuf,
    target_dir: PathBuf,
    build_dir: PathBuf,
    /// What `rustc -vV` answers and which wrappers stand before it. The caller sets it, because it
    /// can ask while the session begins.
    pub(crate) compiler: CompilerStamp,
    /// The config that Clippy takes for each package, for a build by Clippy.
    pub(crate) clippy_configs: crate::clippy::configs::Configs,
    /// Whether a crate was built here without its config, so its findings say nothing.
    pub(crate) without_config: bool,
    rustc_info_before: Option<RustcInfoSnap>,
    outputs: Outputs,
    usage: Option<messages::usage::Usage>,
    checkout_units: BTreeSet<PathBuf>,
    first_party: FirstParty,
    before: Arc<Snapshot>,
    max_prior_invoked: Option<Timestamp>,
    call_mark: Option<Timestamp>,
    /// The file system's time before the current Cargo call, and after the emptying before it.
    call_started: Option<Timestamp>,
    emptied: BTreeSet<PathBuf>,
    live: LiveCache,
    call_untrusted: BTreeMap<PathBuf, UnitLocation>,
    unlocatable: Vec<String>,
    call_trusted: BTreeMap<PathBuf, UnitLocation>,
    call_trusted_inputs: BTreeMap<PathBuf, (PathBuf, CompiledInputs)>,
    call_compiled: BTreeMap<PathBuf, UnitLocation>,
    /// Units in order now, which another build made after this call began.
    call_moved: Vec<UnitLocation>,
    all_compiled: BTreeMap<PathBuf, UnitLocation>,
    peer_compiled: BTreeSet<PathBuf>,
    compiled_invoked: BTreeMap<PathBuf, Timestamp>,
    recorded: BTreeMap<PathBuf, Timestamp>,
    /// The newest start of a compiler was raised, and the disk may not hold it yet.
    raised: bool,
    compiled_msgs: Vec<FirstPartyMessage>,
    pending_build_scripts: Vec<FirstPartyMessage>,
    /// The start of a line of Cargo's output whose end has not come yet.
    partial: Vec<u8>,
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
    why: record::why::Why,
    clock_rolled_back: bool,
    retried: bool,
}

impl Session {
    /// Path to the build folder's exclusive retry lock (never taken for the first call). Makes the
    /// folder it is in.
    pub(crate) fn retry_lock_path(&self) -> PathBuf {
        let path = state::retry_lock_path(&self.build_dir);
        if let Some(folder) = path.parent() {
            let _ = std::fs::create_dir_all(folder);
        }
        path
    }

    /// Takes the retry lock for a check, which has no target's clock to stop meanwhile. A check that
    /// cannot have it before `deadline` gets an error, because it must not wait for ever.
    pub(crate) fn take_retry_lock(
        &self,
        deadline: std::time::Instant,
    ) -> Result<Vec<fastgate_base::fs::flock::FileLock>, String> {
        deps::cargo_lock::acquire_all(&[self.retry_lock_path()], deadline)?.ok_or_else(|| {
            "another fastgate kept rebuilding stale units in this build folder past the time limit"
                .to_owned()
        })
    }

    /// Discovers first-party packages, snapshots their file and folder identities (shared
    /// once per run when `invocation` is non-empty), samples the output folder's clock mark, and
    /// reads this checkout's highest prior recorded timestamp.
    pub(crate) fn begin(
        metadata: &Metadata,
        (target_dir, build_dir): (&Path, &Path),
        invocation: &str,
        collect_observed: bool,
    ) -> Self {
        let listed = metadata.packages.iter().map(|p| Member {
            id: &p.id,
            name: &p.name,
            manifest: &p.manifest_path,
            links: p.links.is_some(),
            dependencies: &p.dependencies,
        });
        let root = &metadata.workspace_root;
        Self::over(
            root,
            listed,
            (target_dir, build_dir),
            invocation,
            collect_observed,
        )
    }

    /// [`Self::begin`] for Clippy, whose check units live in its own output folder.
    pub(crate) fn begin_for_clippy(metadata: &LintMetadata, target_dir: &Path) -> Self {
        let listed = metadata.packages.iter().map(|p| Member {
            id: &p.id,
            name: &p.name,
            manifest: &p.manifest_path,
            links: p.links.is_some(),
            dependencies: &p.dependencies,
        });
        let root = &metadata.workspace_root;
        Self::over(root, listed, (target_dir, target_dir), "", true)
    }

    fn over<'a>(
        raw_workspace_root: &Path,
        listed: impl Iterator<Item = Member<'a>>,
        (target_dir, build_dir): (&Path, &Path),
        invocation: &str,
        collect_observed: bool,
    ) -> Self {
        let first_party = FirstParty::of(raw_workspace_root, listed);
        let workspace_root = discover::real(raw_workspace_root);
        let outputs = Outputs::in_dirs([target_dir, build_dir]);
        // Sample the filesystem clock before the first look, so creating `build_dir` on a cold single-crate
        // checkout cannot mutate the package root's directory mtime after `before` records it.
        let call_mark = state::touch_marker(build_dir);
        let max_prior_invoked = state::load_max_invoked(build_dir, &workspace_root);
        let before = discover::snapshot_first_party(
            invocation,
            build_dir,
            &workspace_root,
            &first_party.roots,
            &outputs.dirs,
        );
        Self {
            max_prior_invoked,
            rustc_info_before: messages::read_rustc_info(build_dir, target_dir),
            live: LiveCache::default(),
            workspace_root,
            target_dir: target_dir.to_path_buf(),
            build_dir: build_dir.to_path_buf(),
            outputs,
            first_party,
            before,
            call_mark,
            call_started: call_mark,
            collect_observed,
            ..Self::default()
        }
    }

    /// Whether any unit in this call was untrusted, moved or unlocatable.
    fn has_untrusted(&self) -> bool {
        !self.call_untrusted.is_empty()
            || !self.call_moved.is_empty()
            || !self.unlocatable.is_empty()
    }

    /// Reads a piece of Cargo's JSON output as it arrives, so a crate is recorded while Cargo still
    /// builds the ones above it.
    pub(crate) fn observe_piece(&mut self, piece: &[u8]) {
        for part in piece.split_inclusive(|byte| *byte == b'\n') {
            self.partial.extend_from_slice(part);
            if part.ends_with(b"\n") {
                self.observe_partial();
            }
        }
    }

    /// Reads the line that has come so far, as Cargo ended it or as it ended itself.
    fn observe_partial(&mut self) {
        let line = std::mem::take(&mut self.partial);
        self.observe_line(&line);
    }

    fn observe_line(&mut self, line: &[u8]) {
        match self.parse_message(line) {
            Some(msg @ FirstPartyMessage::Artifact { fresh: true, .. }) => {
                self.observe_fresh_artifact(&msg);
            }
            Some(msg @ FirstPartyMessage::Artifact { .. }) => {
                self.compiled_msgs.push(msg);
                self.record_compiled_eagerly();
            }
            Some(msg) => self.pending_build_scripts.push(msg),
            None => self.why.outside(line),
        }
    }

    /// Completes per-call message resolution after Cargo exits.
    pub(super) fn finish_call_messages(&mut self) {
        self.observe_partial();
        self.flush_pending_build_scripts();
        self.drain_compiled_msgs();
    }

    fn observe_fresh_artifact(&mut self, msg: &FirstPartyMessage) {
        let units = match self.locate(msg).and_then(|loc| self.possible(loc)) {
            Ok(units) => units,
            Err(why) => {
                self.unlocatable.push(why.clone());
                self.flagged_files.insert(why);
                return;
            }
        };
        let keys: Vec<_> = units.iter().map(|unit| unit.unit_key.clone()).collect();
        for unit in units {
            let prior = self.load_prior(&unit);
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
    }

    /// The unit's record, whose start time is kept for the check of the clock.
    fn load_prior(&mut self, unit: &UnitLocation) -> Option<UnitRecord> {
        let prior = state::load_unit(&self.build_dir, &unit.unit_key)?;
        self.prior_invoked
            .insert(unit.unit_key.clone(), prior.invoked);
        Some(prior)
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
            unit.is_built()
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
            if self.rebuilt_after_emptying(&loc, invoked)
                && self.unit_inputs_unchanged_since_before(&mut loc)
            {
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

    /// Whether a unit that this session emptied was built again since.
    fn rebuilt_after_emptying(&self, loc: &UnitLocation, invoked: Timestamp) -> bool {
        self.call_started.is_some_and(|mark| invoked >= mark) && loc.is_built()
    }

    /// Whether a unit that Cargo calls fresh was built by another Cargo since this call began. Then
    /// its record says nothing of the build that Cargo judged, or ran, here. A time still to come
    /// is left from a clock that was set back, not from a build.
    fn moved_during_call(&self, invoked: Timestamp) -> bool {
        self.call_started.is_none_or(|start| invoked >= start)
            && state::touch_marker(&self.build_dir).is_none_or(|now| invoked <= now)
    }

    fn check_fresh_against_record(&mut self, mut loc: UnitLocation, prior: Option<&UnitRecord>) {
        let header = self.check_record_header(&loc, prior);
        let checked = header.map_err(|why| vec![why.to_owned()]).and_then(|rec| {
            self.verify_dep_set(&mut loc, rec)?;
            Ok((rec, self.verify_recorded_inputs(rec)?))
        });
        let (rec, updated) = match checked {
            Ok(checked) => checked,
            Err(reasons) => return self.mark_untrusted(loc, reasons),
        };
        if self.moved_during_call(rec.invoked) {
            self.flagged_files
                .insert("built by another run during the call".into());
            return self.call_moved.push(loc);
        }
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

    /// Cargo can report a test fresh after the final folder moved, leaving
    /// the previous absolute path in the test compiled with env!().
    fn helper_folder(&self, names: &BTreeSet<String>) -> Option<&Path> {
        names
            .iter()
            .any(|name| name.starts_with("CARGO_BIN_EXE_"))
            .then_some(&self.target_dir)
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
        if rec.helpers.as_deref() != self.helper_folder(&rec.env) {
            return Err("Cargo's test binary folder changed");
        }
        match &self.compiler.version {
            None => return Err("compiler version unknown"),
            Some(version) if *version != rec.compiler => return Err("compiler changed"),
            Some(_) => {}
        }
        match &self.compiler.wrappers {
            None => return Err("rustc wrapper found through a relative PATH entry"),
            Some(wrappers) if *wrappers != rec.wrappers => return Err("rustc wrapper changed"),
            Some(_) => {}
        }
        Ok(rec)
    }

    fn verify_dep_set(
        &mut self,
        loc: &mut UnitLocation,
        rec: &UnitRecord,
    ) -> Result<(), Vec<String>> {
        let is_folder = |v: &InputRecord| matches!(v, InputRecord::Dir | InputRecord::Link { .. });
        let dep_info = rec.dep_info.as_ref();
        if loc.kind != Kind::ScriptRun
            && !rec.inputs.values().any(is_folder)
            && dep_info.is_some_and(|(path, stat)| self.live.is_unchanged_file(path, stat))
        {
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
        self.flagged_files.extend(reasons);
        self.call_untrusted.insert(loc.unit_key.clone(), loc);
    }
}

#[cfg(test)]
mod tests;
