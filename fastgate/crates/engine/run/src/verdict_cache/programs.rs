//! Per-program pass wiring on the run graph: non-file settled key, group-counted files,
//! watch-stamped green staging, and lazy red recording for `--no-reuse` runs.

use super::decide::Decided;
use super::key::{Built, action, effective_environment, settings, written_environment};
use super::snapshot::Snapshot;
use super::{Pending, Run, decide};
use crate::contract::{ProgramGraph, ProgramReds, Programs};
use crate::session::TargetReport;
use fastgate_base::env::LEASE_ENV;
use fastgate_cache::Unkeyable;
use fastgate_cache::declared::{Outputs, Stamps};
use fastgate_cache::files::ignored::noise;
use fastgate_cache::graph::{Beside, Folder, Found, RunNumbers};
use fastgate_cache::ordinary::{KeyedRun, Results};
use fastgate_reuse::program::Mode;
use fastgate_store::{Home, ProjectId, run_graphs::Place};
use fastgate_workspace::config::{RunKind, SuiteTool, keys::global::RunGraph, run_graph};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

impl Run<'_> {
    /// Whether `target` uses per-program passes on the run graph (CMake today).
    fn uses_programs(&self, target: &str) -> bool {
        self.loaded.config.runs.get(target).is_some_and(|run| {
            matches!(
                &run.kind,
                RunKind::Suite(suite) if matches!(suite.tool, SuiteTool::Cmake { .. })
            )
        })
    }

    /// What a runner may do with the test programs of `target`. Returns `None` for targets that do
    /// not use per-program passes, during read audits, or when the run graph is turned off.
    pub(crate) fn programs(&self, target: &str) -> Option<Programs> {
        if self.audit || !self.uses_programs(target) {
            return None;
        }
        let beside = self.graph_beside()?.clone();
        let reds = ProgramReds::open(beside.clone(), self.store.clone(), target.to_owned());
        if self.filters.on(target).is_some() {
            return Some(Programs::reds_only(reds));
        }
        let Some(settled) = self.settled.get(target).cloned() else {
            return Some(Programs::reds_only(reds));
        };
        let pending = self.pending.get(target);
        let watched = pending.map_or_else(Vec::new, |p| p.watch.planned().to_vec());
        let mut settled = settled;
        for entry in &watched {
            let own = entry.strip_prefix(&self.place.repo.top).unwrap_or(entry);
            // An editor's swap file comes and goes with each file that a person opens.
            if !own.to_str().is_some_and(|name| noise(name, false)) {
                settled.push_str(&format!("\n{own:?}"));
            }
        }
        let counted = pending
            .and_then(|p| p.before.inputs().counted_files())
            .map(Arc::new);
        let marks = pending
            .and_then(|p| p.choice.marks_in(self.graph_era()))
            .or_else(|| self.fallback_marks(target));
        let graph = marks.map(|marks| ProgramGraph {
            beside,
            store: self.store.clone(),
            read: Arc::clone(&self.graph.read),
            stamps: Arc::new(Stamps::default()),
            root: self.graph_root().to_path_buf(),
            target: target.to_owned(),
            run_id: self.invocation.to_owned(),
            marks,
            max_age: None,
        });
        // A run that checks the target's own kept pass runs every test, so no kept test answers.
        let checking = pending.is_some_and(|p| p.choice.sampled.is_some());
        let mode = if checking || counted.is_none() || graph.is_none() {
            Mode::Off
        } else if self.shadow.is_some() {
            Mode::Shadow
        } else {
            Mode::On
        };
        let before_inputs = pending.map(|p| p.before.inputs_arc());
        Some(Programs::new(
            mode,
            settled,
            counted,
            before_inputs,
            graph,
            reds,
            decide::first_rate(),
        ))
    }

    fn fallback_marks(&self, target: &str) -> Option<u64> {
        let era = self.graph_era()?;
        let taken = self.store.taken_back(target);
        let key = self.store.verdict_key(
            self.scope(),
            target,
            KeyedRun {
                action: &[],
                settings: &[],
                environment: &[],
                configs: &[],
                inputs: &[],
                whole: None,
                facts: &[],
            },
        );
        key.marks_in(Some(era), taken.as_deref())
    }

    /// Stashes the green program rows, their [`DataReads`] snapshot, and `fastgate why` notes.
    /// The rows are checked against `after` and watch results before queuing for `Beside::finish`.
    pub(crate) fn keep_programs(&mut self, target: &TargetReport, programs: Programs) {
        let told = programs.told();
        let rows = programs.take_rows();
        let reads = programs.take_data_reads();
        let kept_observed = programs.take_kept_observed();
        if !kept_observed.is_empty()
            && let Some(pending) = self.pending.get_mut(&target.name)
        {
            for stamp in kept_observed {
                if !pending
                    .kept_program_observed
                    .iter()
                    .any(|existing| existing.key() == stamp.key())
                {
                    pending.kept_program_observed.push(stamp);
                }
            }
        }
        if !rows.is_empty() {
            self.program_rows.insert(target.name.clone(), (rows, reads));
        }
        if !told.is_empty()
            && let Some((_, note)) = self.decisions.get_mut(&target.name)
        {
            note.programs = told;
        }
    }

    /// Whether `target` has green per-program rows waiting for watch conclusion.
    pub(super) fn has_program_rows(&self, target: &str) -> bool {
        self.program_rows
            .get(target)
            .is_some_and(|(rows, _)| !rows.is_empty())
    }

    /// Verifies `after` and every applicable `publish` guard before queuing `target`'s staged
    /// program rows for `Beside::finish`. No `after` snapshot means no rows.
    pub(super) fn check_program_rows(
        &mut self,
        target: &str,
        pending: &Pending,
        after: Result<&Snapshot, &Unkeyable>,
    ) {
        if !self.has_program_rows(target) {
            return;
        }
        let after = match after {
            Ok(after) => after,
            Err(why) => {
                self.publish_program_rows(target, None, Some(&why.0));
                return;
            }
        };
        let reads = self
            .program_rows
            .get(target)
            .and_then(|(_, reads)| reads.as_ref());
        if let Err(why) = pending.before.verify_programs_unchanged(after, reads) {
            self.publish_program_rows(target, None, Some(&why));
            return;
        }
        let mut outputs = Outputs::default();
        let visible = |path: &Path| self.visible_ignored(path);
        if let Err(why) =
            pending
                .start()
                .inputs()
                .verify_outputs_kept(after.inputs(), &mut outputs, &visible)
        {
            self.publish_program_rows(target, None, Some(&why.0));
            return;
        }
        if let Some(why) = self.moves_each_run(target, &pending.before) {
            self.publish_program_rows(target, None, Some(&why.0));
            return;
        }
        if self.borrows(target) {
            self.publish_program_rows(
                target,
                None,
                Some("the target borrowed a shared service that has not ended yet"),
            );
            return;
        }
        self.publish_program_rows(target, Some(pending), None);
    }

    /// Attaches observed uncovered files to `target`'s staged program rows and queues them for
    /// `Beside::finish`, or discards them with a note if the watch or run withheld storage.
    pub(super) fn publish_program_rows(
        &mut self,
        target: &str,
        pending: Option<&Pending>,
        withheld: Option<&str>,
    ) {
        let Some((rows, _)) = self.program_rows.remove(target) else {
            return;
        };
        if rows.is_empty() {
            return;
        }
        let why = withheld.or_else(|| pending.and_then(|p| p.program_withheld.as_deref()));
        if let Some(why) = why {
            if let Some((_, note)) = self.decisions.get_mut(target) {
                note.programs.push(format!(
                    "the tests that ran kept no passes of their own: {why}"
                ));
            }
            return;
        }
        let root = self.graph_root().to_path_buf();
        let observed = pending.map_or(&[][..], |p| p.observed.as_slice());
        for row in rows {
            self.graph.rows.push(row.rests_on(&root, [], observed));
        }
    }

    /// Keeps for each CMake target in `asked` that `decided` leaves to run what its test programs
    /// meet besides checkout files.
    pub(super) fn settle_programs(
        &mut self,
        asked: &[(String, BTreeMap<String, String>)],
        decided: &Decided,
    ) {
        for (target, environment) in asked {
            if !self.uses_programs(target) {
                continue;
            }
            let runs = !decided.reused.contains_key(target);
            let settled = runs
                .then(|| self.settled_key(target, environment))
                .flatten();
            match settled {
                Some(settled) => self.settled.insert(target.clone(), settled),
                None => self.settled.remove(target),
            };
        }
    }

    /// Digest of the parts of `target`'s key that no checkout file holds (action, settings,
    /// environment, installed packages, and non-file facts).
    fn settled_key(&self, target: &str, environment: &BTreeMap<String, String>) -> Option<String> {
        let run = self.loaded.config.runs.get(target)?;
        let action = action(self.loaded, (target, run), Built::Alone)?;
        let effective = effective_environment(environment, &run.env);
        let mut facts = match self.pending.get(target) {
            Some(pending) => pending.before.beside_files(),
            None if run.wrap.is_empty() => Vec::new(),
            None => return None,
        };
        if let Some(pending) = self.pending.get(target) {
            let installed = pending.before.inputs().whole().ignored().installed();
            facts.push((
                "installed packages".into(),
                fastgate_base::hex::encode(installed),
            ));
        }
        let keyed = KeyedRun {
            action: &action,
            settings: &settings(self.loaded, target, run),
            environment: &written_environment(self.loaded, target, &effective),
            configs: &[],
            inputs: &[],
            whole: None,
            facts: &facts,
        };
        Some(self.store.verdict_key(self.scope(), target, keyed).selector)
    }
}

/// Builds a lazy [`ProgramReds`] for `--no-reuse` runs that have no active `verdict_cache::Run`.
/// Opens nothing unless a test program actually fails or is cut off.
pub fn lazy_program_reds(
    home: Home,
    project: ProjectId,
    common_git_dir: PathBuf,
    prefix: String,
    invocation: String,
    target: String,
) -> ProgramReds {
    let open = move || -> Option<(Beside, Results)> {
        if run_graph(home.root()) == RunGraph::Off {
            return None;
        }
        let store = Results::open_verdict(&home, &project).ok()?;
        let holder = std::env::var(LEASE_ENV);
        let numbers = RunNumbers::new(&invocation, holder.as_deref().unwrap_or(&invocation));
        let (home, project, common_git_dir, prefix) = (
            home.clone(),
            project.clone(),
            common_git_dir.clone(),
            prefix.clone(),
        );
        let opens = move |of| {
            let place = Place {
                project: &project,
                common_git_dir: &common_git_dir,
                prefix: &prefix,
            };
            if of == Folder::IfThere && !place.folder(&home).is_dir() {
                return Ok(None);
            }
            let folder = place.make(&home).map_err(|why| why.to_string())?;
            Ok(Some(Found {
                folder,
                numbers,
                masks: Box::new(|_| None),
            }))
        };
        let beside = Beside::deciding(Box::new(opens), Box::new(|_| {}))?;
        Some((beside, store))
    };
    ProgramReds::lazy(Box::new(open), target)
}
