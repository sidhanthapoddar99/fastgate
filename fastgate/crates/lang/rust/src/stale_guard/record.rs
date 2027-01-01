//! Recording what each compiled unit was built from, with the clock-backwards check and the check
//! of the compiler that Cargo's `.rustc_info.json` names.

pub(super) mod steady;
pub(super) mod why;

use super::discover::PreCallEntry;
use super::locate::{self, Kind, UnitLocation};
use super::messages::{FirstPartyMessage, read_rustc_info};
use super::observed::unit_read;
use super::{Session, inputs, state};
use inputs::LiveCache;
use state::{Timestamp, UnitRecord};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use steady::{PathWalk, Rules};

impl Session {
    pub(super) fn locate(&mut self, msg: &FirstPartyMessage) -> Result<UnitLocation, String> {
        let packages = &self.first_party.packages;
        let unit = locate::locate_unit(msg, packages, &self.target_dir, &self.build_dir)?;
        if let FirstPartyMessage::Artifact { target, .. } = msg {
            for found in std::iter::once(&unit).chain(&unit.equal) {
                if found.unit_dir.is_none() {
                    continue;
                }
                if let Some(usage) = &mut self.usage {
                    usage.keep(&found.unit_key, &target.name);
                } else if crate::builds::old::CLEANS {
                    self.checkout_units.insert(found.unit_key.clone());
                }
            }
        }
        Ok(unit)
    }

    /// The unit that Cargo compiled in this call. Of several with equal files it is the one that
    /// Cargo started last, and an older one must not get the record of this build.
    fn locate_compiled(&mut self, msg: &FirstPartyMessage) -> Result<UnitLocation, String> {
        let mut loc = self.locate(msg)?;
        let several = !std::mem::take(&mut loc.equal).is_empty();
        let started = state::read_mtime(&loc.invoked_path);
        if several && (started.is_none() || started < self.call_mark) {
            return Err(format!("Cargo did not start `{}` in this call", loc.label));
        }
        Ok(loc)
    }

    pub(super) fn drain_compiled_msgs(&mut self) {
        let compiled_msgs = std::mem::take(&mut self.compiled_msgs);
        for msg in compiled_msgs {
            match self.locate_compiled(&msg) {
                Ok(loc) => {
                    self.note_prior(&loc);
                    self.call_compiled.insert(loc.unit_key.clone(), loc);
                }
                Err(why) => {
                    self.observed_refusal.get_or_insert(why);
                }
            }
        }
    }

    fn is_clock_back(&self, unit_key: &Path, invoked: Timestamp) -> bool {
        if self.peer_compiled.contains(unit_key) {
            return false;
        }
        self.max_prior_invoked.is_some_and(|prior| invoked < prior)
            || self
                .prior_invoked
                .get(unit_key)
                .is_some_and(|prior| invoked < *prior)
    }

    fn rollback_clock(&mut self) {
        self.clock_rolled_back = true;
        self.observed_refusal
            .get_or_insert_with(|| "the clock went back during the build".to_owned());
        state::forget_checkout(
            &self.build_dir,
            &self.workspace_root,
            &self.first_party.roots,
        );
    }

    /// Records the compiled units whose fingerprint has settled while Cargo still builds the crates
    /// above them, so another target that builds into the same output folder finds a shared
    /// dependency recorded on its first call.
    pub(super) fn record_compiled_eagerly(&mut self) {
        if self.clock_rolled_back || self.has_untrusted() || self.compiled_msgs.is_empty() {
            return;
        }
        let mut settled = Vec::new();
        for msg in std::mem::take(&mut self.compiled_msgs) {
            let Some(loc) = self.settled(&msg) else {
                self.compiled_msgs.push(msg);
                continue;
            };
            self.note_prior(&loc);
            self.call_compiled.insert(loc.unit_key.clone(), loc.clone());
            settled.push(loc);
        }
        self.record_units(settled);
    }

    /// The unit, when Cargo started it in this call and has written its fingerprint since.
    fn settled(&mut self, msg: &FirstPartyMessage) -> Option<UnitLocation> {
        let mut loc = self.locate_compiled(msg).ok()?;
        loc.ensure_resolved().ok()?;
        let started = state::read_mtime(&loc.invoked_path)? >= self.call_mark?;
        (started && loc.is_built()).then_some(loc)
    }

    fn note_prior(&mut self, loc: &UnitLocation) {
        if !self.prior_invoked.contains_key(&loc.unit_key) {
            self.load_prior(loc);
        }
    }

    /// Records the units of the Cargo call that just ended, before another call of the run
    /// builds into the folder.
    pub(crate) fn record_after_cargo_exit(&mut self) {
        self.finish_call_messages();
        self.take_back_records_of_another_compiler();
        if !self.clock_rolled_back && !self.has_untrusted() {
            self.record_units(self.call_compiled.values().cloned().collect());
        }
    }

    /// Takes back what was recorded while Cargo ran when another compiler built it. Cargo names its
    /// compiler in `.rustc_info.json` only as it ends, so no earlier look can tell.
    fn take_back_records_of_another_compiler(&mut self) {
        let recorded = |key: &&PathBuf| self.recorded.contains_key(*key);
        let early: Vec<_> = self
            .call_compiled
            .keys()
            .filter(recorded)
            .cloned()
            .collect();
        if early.is_empty() || self.compiler_matches_cargo_info() {
            return;
        }
        for key in early {
            state::remove_unit_record(&self.build_dir, &key);
            self.recorded.remove(&key);
            self.observed.remove(&key);
        }
    }

    /// Records each unit that has no record of its last compilation yet. A clock that went back
    /// forgets this checkout's records instead.
    fn record_units(&mut self, units: Vec<UnitLocation>) {
        let mut unrecorded = Vec::new();
        for loc in units {
            match state::read_mtime(&loc.invoked_path) {
                Some(invoked) if self.is_clock_back(&loc.unit_key, invoked) => {
                    return self.rollback_clock();
                }
                Some(invoked) if self.recorded.get(&loc.unit_key) == Some(&invoked) => {}
                Some(invoked) => unrecorded.push((loc, invoked)),
                None => {
                    let why = format!("`{}` has no start time", loc.label);
                    self.unit_not_recorded(loc.unit_key, loc.package_root, why);
                }
            }
        }
        if unrecorded.is_empty() {
            return;
        }
        let compiler_ok = self.compiler_matches_cargo_info();
        let mut after_cache = LiveCache::default();
        let mut newest: Option<Timestamp> = None;
        for (loc, invoked) in unrecorded {
            let key = loc.unit_key.clone();
            if self.record_one_unit(loc, invoked, compiler_ok, &mut after_cache) {
                self.recorded.insert(key, invoked);
                newest = newest.max(Some(invoked));
            }
        }
        if let Some(invoked) = newest {
            state::raise_max_invoked(&self.build_dir, &self.workspace_root, invoked);
            self.raised = true;
        }
    }

    /// Records `loc` and keeps what it read, or keeps why it could not. Returns whether it did.
    fn record_one_unit(
        &mut self,
        loc: UnitLocation,
        invoked: Timestamp,
        compiler_ok: bool,
        after_cache: &mut LiveCache,
    ) -> bool {
        let (key, package) = (loc.unit_key.clone(), loc.package_root.clone());
        let (label, kind) = (loc.label.clone(), loc.kind.clone());
        match self.unit_record(loc, invoked, compiler_ok, after_cache) {
            Ok(record) => {
                let prior = state::load_unit(&self.build_dir, &key);
                self.why.compiled(&kind, prior.as_ref(), &record);
                state::save_unit(&self.build_dir, &record);
                if self.collect_observed {
                    self.observed.insert(key, (package, unit_read(&record)));
                }
                true
            }
            Err(why) => {
                let why = format!("the build kept no record of what `{label}` read: {why}");
                self.unit_not_recorded(key, package, why);
                false
            }
        }
    }

    fn unit_record(
        &mut self,
        mut loc: UnitLocation,
        invoked: Timestamp,
        compiler_ok: bool,
        after_cache: &mut LiveCache,
    ) -> Result<UnitRecord, String> {
        loc.ensure_resolved()?;
        let (root, outputs) = (&self.workspace_root, &self.outputs);
        let read = inputs::unit_inputs(&loc, root, outputs, after_cache)?;
        // The compiler names the config that Clippy read, and never one that was away.
        let compiled = loc.kind != Kind::ScriptRun;
        if compiled && !self.clippy_configs.fit(&loc.package_root, &read.paths) {
            self.without_config = true;
            return Err("Clippy did not read the config of its package".into());
        }
        let unseen = read
            .paths
            .iter()
            .filter(|path| !self.before.contains_key(*path));
        self.new_extra_inputs.extend(unseen.cloned());
        let compiler = self.compiler.version.clone().filter(|_| compiler_ok);
        let compiler = compiler.ok_or("the compiler changed or is unknown")?;
        let wrappers = (self.compiler.wrappers.clone())
            .ok_or("the rustc wrapper is found through a relative PATH entry")?;
        let changed = |path: &Path| format!("{} changed during the build", path.display());
        let inputs = read
            .paths
            .iter()
            .map(|path| {
                let record = after_cache
                    .capture_record(path)
                    .ok_or_else(|| changed(path))?;
                // The compiler names only files it read.
                if record == state::InputRecord::Absent && loc.kind != Kind::ScriptRun {
                    return Err(format!("{} does not exist", path.display()));
                }
                Ok((path.clone(), record))
            })
            .collect::<Result<_, String>>()?;
        // Looked at after every input was hashed, so an edit to one while another was hashed is
        // seen.
        let scripted = self
            .ran_build_script_pkgs
            .contains(&loc.package_root)
            .then_some((loc.package_root.as_path(), invoked));
        if let Some(path) = self.first_moved(&read.paths, scripted) {
            return Err(changed(path));
        }
        let dep_info = loc
            .dep_info
            .and_then(|path| match after_cache.entry(&path) {
                PreCallEntry::File { link: None, stat } => Some((path, stat.clone())),
                _ => None,
            });
        Ok(UnitRecord {
            unit_key: loc.unit_key,
            invoked,
            package_root: loc.package_root,
            compiler,
            wrappers,
            dep_info,
            inputs,
            helpers: self.helper_folder(&read.env).map(Path::to_owned),
            env: read.env,
            named: read.named,
        })
    }

    /// The first of `paths` that may not have named one unchanged file since before Cargo started.
    /// `scripted` is the unit's package and start, when the package's build script ran.
    pub(super) fn first_moved<'p>(
        &self,
        paths: &'p BTreeSet<PathBuf>,
        scripted: Option<(&Path, Timestamp)>,
    ) -> Option<&'p Path> {
        let mut walk = PathWalk::under(Rules {
            before: &self.before,
            workspace_root: &self.workspace_root,
            started: self.call_mark,
            scripted,
        });
        paths
            .iter()
            .map(PathBuf::as_path)
            .find(|path| !walk.steady(path))
    }

    /// Records every unit compiled in this session that has no record yet, after a check that the
    /// clock did not go back, which forgets this checkout's records, and that Cargo asked the same
    /// compiler. A unit whose inputs moved during the build gets no record. Stat memos refreshed
    /// for other units are saved too, never over a unit compiled here.
    pub(crate) fn record(&mut self) {
        self.finish_call_messages();
        self.save_records();
        crate::builds::old::recent::remember(&self.build_dir, &self.checkout_units);
    }

    fn save_records(&mut self) {
        if self.clock_rolled_back {
            return;
        }
        for (key, loc) in &self.call_compiled {
            self.all_compiled.insert(key.clone(), loc.clone());
        }
        if self.all_compiled.is_empty() && self.memo_updates.is_empty() {
            return;
        }
        self.record_units(self.all_compiled.values().cloned().collect());
        if self.clock_rolled_back {
            return;
        }
        if std::mem::take(&mut self.raised) {
            state::keep_max_invoked(&self.build_dir, &self.workspace_root);
        }
        for (key, rec) in &self.memo_updates {
            if self.all_compiled.contains_key(key) {
                continue;
            }
            let paths: BTreeSet<PathBuf> = rec.inputs.keys().cloned().collect();
            if self.first_moved(&paths, None).is_none() {
                state::save_unit(&self.build_dir, rec);
            }
        }
        state::remember_extra_inputs(
            &self.build_dir,
            &self.workspace_root,
            &self.new_extra_inputs,
        );
    }

    /// Returns `false` if fastgate could not read `rustc -vV`, or if Cargo updated
    /// `.rustc_info.json` during this call with a `rustc -vV` answer that disagrees with
    /// fastgate's own `rustc -vV` answer (catching a `RUSTC` wrapper that swapped mid-run).
    fn compiler_matches_cargo_info(&self) -> bool {
        let Some(expected) = &self.compiler.version else {
            return false;
        };
        match read_rustc_info(&self.build_dir, &self.target_dir) {
            Some(after) if self.rustc_info_before.as_ref() != Some(&after) => after
                .version_stdout
                .is_none_or(|actual| actual == *expected),
            _ => true,
        }
    }
}
