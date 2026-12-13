//! Settling, before any worker starts, each ready Rust target that reuses a verified pass.
//!
//! The coordinator decides reuse once for the whole run, so a target that reuses its pass starts
//! no worker and no unit. It settles with the report its worker would have written: the same
//! rendering makes it, and the same checks read it back. A target that does not reuse its pass
//! goes to a worker, which decides it again and keeps its own note. One the decision drew for a
//! verification sample tells its worker so, and that worker runs it fresh to compare.

use super::super::{Failure, Home, Work, fault, reports};
use super::{Batch, Driver, Settled};
use crate::commands::run::{leaf_evidence, max_output, timing_row, worst};
use crate::frame::events::seen::{Ended, Seen};
use crate::runview::output::{self, Shown};
use fastgate_base::RunId;
use fastgate_base::fs::claimed::Claimed as Folder;
use fastgate_diag::{Diagnostic, Severity};
use fastgate_run::language::Languages;
use fastgate_run::session::graph::{Observation, State};
use fastgate_run::session::{self, Report, TargetReport};
use fastgate_run::verdict_cache::{self, Notes};
use fastgate_workspace::config::{Config, JobId, RunKind};
use std::collections::BTreeMap;
use std::path::Path;

type Asked = Vec<(String, BTreeMap<String, String>)>;

impl Driver<'_, '_> {
    /// Settles each ready target that reuses a verified pass, records each snapshotted target's
    /// starting digest, and marks each one drawn for a verification sample. A run in shadow mode
    /// reuses nothing, so the coordinator only records starting digests and lets workers decide.
    pub(super) fn settle_reused(&self, batch: &mut Batch, dir: &Folder) -> Result<(), Failure> {
        let _span = fastgate_base::trace::span("coordinator_reuse");
        let Some((mode, args)) = self.work.reuse else {
            return Ok(());
        };
        if self.interrupt.requested() {
            return Ok(());
        }
        let (home, shadow) = (self.home, crate::commands::run::reuse::shadow(args));
        type Verdicts<'a> = verdict_cache::Run<'a>;
        let decide =
            |verdicts: Option<Verdicts<'_>>, planned: &_, languages: &Languages<'_>| match verdicts
            {
                Some(mut verdicts) if shadow => {
                    let asked = self.asked(batch, planned, languages, &verdicts);
                    if !asked.is_empty() {
                        batch.snapshots = verdicts.snapshots(&asked);
                    }
                    Ok(())
                }
                Some(verdicts) => {
                    let decided = (planned, languages, verdicts);
                    self.settle_decided(batch, (dir, max_output(args)), decided)
                }
                None => Ok(()),
            };
        self.work.deciding(home, dir, (mode, args), decide)
    }
}

impl Work<'_> {
    /// Runs `decide` with the run's reuse decisions, or `None` where none can be made, over the
    /// run's config with its Cargo plan.
    fn deciding<T>(
        &self,
        home: &Home,
        dir: &Folder,
        (mode, args): (verdict_cache::Mode, &clap::ArgMatches),
        decide: impl FnOnce(Option<verdict_cache::Run<'_>>, &Config, &Languages<'_>) -> T,
    ) -> T {
        let shadow = crate::commands::run::reuse::shadow(args);
        let go_folder = |share| home.cache_dir(share, self.project).map(|(path, _)| path);
        let go_cache = || go_folder(fastgate_store::CacheShare::Go);
        let go_temp = || go_folder(fastgate_store::CacheShare::GoTemp);
        let go = fastgate_lang_go::Go::new(&go_cache, &go_temp, false);
        let rust = fastgate_lang_rust::language::Rust::with_funding(None);
        let languages = crate::languages::run(&go, &rust);
        // A reused pass is keyed by the run's Cargo plan, which a worker reads from the whole
        // selection too, so a pass built with a group and one built alone never share a key.
        let planned =
            fastgate_lang_rust::builds::group::loaded_for_run(self.loaded, &self.picked.targets);
        let scope = verdict_cache::Scope {
            loaded: &planned,
            home,
            project: self.project,
            run_id: self.run_id,
            dir,
            languages: &languages,
            mode,
            shadow,
        };
        let reload = Box::new(move || {
            crate::commands::load_args::load_options(args)
                .ok()
                .map(|(options, _)| options)
        });
        let verdicts = verdict_cache::Run::new(scope, reload);
        decide(verdicts, &planned.config, &languages)
    }

    /// Whether every target of a run that has no lease yet would reuse a verified pass, so that it
    /// builds nothing. `dir` stands in for the run's folder, which no decision reads or writes.
    pub(in crate::commands::run::machine) fn all_reused(&self, home: &Home, dir: &Path) -> bool {
        let (Some((mode, args)), Ok(dir)) = (self.reuse, Folder::open_private(dir)) else {
            return false;
        };
        let targets = &self.picked.targets;
        self.deciding(home, &dir, (mode, args), |verdicts, planned, languages| {
            !crate::commands::run::reuse::shadow(args)
                && verdicts.is_some_and(|mut verdicts| {
                    let plan = (planned, languages);
                    let mut asked = self.asked(targets.iter(), Vec::new(), plan, &verdicts);
                    for (_, env) in &mut asked {
                        // The lease gives the run a folder of its own, which no key holds.
                        env.remove("TMPDIR");
                    }
                    verdicts.decide_all(&asked).reused.len() == targets.len()
                })
        })
    }
}

impl Driver<'_, '_> {
    /// Decides every ready target `verdicts` may reuse, then settles each that reuses its pass.
    /// `planned` is the run's config with its Cargo plan, which `verdicts` keys passes by.
    fn settle_decided(
        &self,
        batch: &mut Batch,
        (dir, max_output): (&Folder, usize),
        (planned, languages, mut verdicts): (&Config, &Languages<'_>, verdict_cache::Run<'_>),
    ) -> Result<(), Failure> {
        let asked = self.asked(batch, planned, languages, &verdicts);
        if asked.is_empty() {
            return Ok(());
        }
        verdicts.draw_test_samples();
        let decided = verdicts.decide_all(&asked);
        let shared = verdicts.shared_metadata();
        batch.sampled = decided.sampled;
        batch.snapshots = decided.snapshots;
        let mut reports = Vec::new();
        for (name, (pass, skipped)) in decided.reused {
            match session::reused_report(dir, &name, pass, skipped) {
                Some(report) => reports.push(report),
                // Without the log that names its origin, the target runs in its worker instead.
                None => verdicts.forget(&name),
            }
        }
        if !shared.is_empty() && reports.len() < asked.len() {
            batch.shared_metadata = write_shared_metadata(dir, &shared);
        }
        let notes = verdicts.keep_reused();
        for report in reports {
            self.settle(batch, (dir, max_output), report, &notes)?;
        }
        Ok(())
    }

    /// Each ready target of the planned `config` that may reuse a pass.
    fn asked(
        &self,
        batch: &Batch,
        config: &Config,
        languages: &Languages<'_>,
        verdicts: &verdict_cache::Run<'_>,
    ) -> Asked {
        let ready = batch
            .graph
            .nodes()
            .filter(|id| batch.graph.state(id) == Some(State::Ready));
        let names = ready.filter_map(|id| match id {
            JobId::Target(name) => Some(name),
            _ => None,
        });
        let plan = (config, languages);
        self.work.asked(names, self.lease.env(), plan, verdicts)
    }
}

impl Work<'_> {
    /// Each whole Rust target among `names` of the planned `config` that may reuse a pass, with
    /// the environment its worker would key it by: the lease's variables and the target's own over
    /// fastgate's.
    fn asked<'n>(
        &self,
        names: impl Iterator<Item = &'n String>,
        lease: Vec<(String, String)>,
        (config, languages): (&Config, &Languages<'_>),
        verdicts: &verdict_cache::Run<'_>,
    ) -> Asked {
        if self.filter.is_some() {
            return Vec::new();
        }
        names
            .filter(|name| !self.picked.rust_scopes.contains_key(*name))
            .filter_map(|name| {
                let run = config.runs.get(name)?;
                let rust = matches!(run.kind, RunKind::Rust(_));
                if !rust || !session::may_reuse(name, run, verdicts) {
                    return None;
                }
                let mut environment: BTreeMap<_, _> = lease.iter().cloned().collect();
                environment.extend(run.env.clone());
                let root = &self.loaded.root;
                let env = session::keyed_environment(config, languages, root, run, environment)?;
                Some((name.clone(), env))
            })
            .collect()
    }
}

impl Driver<'_, '_> {
    /// Settles `target`, which reused a verified pass, as its worker's report would have.
    fn settle(
        &self,
        batch: &mut Batch,
        (dir, max_output): (&Folder, usize),
        target: TargetReport,
        notes: &Notes,
    ) -> Result<(), Failure> {
        let id = JobId::Target(target.name.clone());
        let name = target.name.clone();
        let run = RunId::generate();
        let packet = self.reused_packet((dir, max_output), &run, target, notes)?;
        let result = batch.retain_report(Settled::Judged(Box::new(packet)));
        let completion = result.completion();
        batch
            .graph
            .submit_ready_where(|ready| *ready == id, |_| Ok::<_, ()>(run.clone()))
            .map_err(|_| fault("the reused target was not ready"))?;
        let stopped = batch
            .graph
            .observe(&id, run.clone(), Observation::Finished(completion))
            .map_err(|_| fault("the reused target was not submitted"))?;
        if stopped.is_some() {
            self.trigger(&run);
        }
        batch.results.insert(id, result);
        let status = Ended::Passed;
        self.publish(
            &run,
            Seen::End {
                target: name,
                status,
            },
        );
        Ok(())
    }

    /// The report a worker with run ID `run` writes for `target`, which reused a verified pass:
    /// the run's own warnings, the target's cache note and its history row, checked as a
    /// worker's report is.
    fn reused_packet(
        &self,
        (dir, max_output): (&Folder, usize),
        run: &RunId,
        target: TargetReport,
        notes: &Notes,
    ) -> Result<reports::Packet, Failure> {
        let name = target.name.clone();
        let report = reused_run(target);
        let note = only(notes, &name);
        let set_overrides = self.work.loaded.options.set_args();
        let shown = Shown {
            verdict_notes: &note,
            shadow: &BTreeMap::new(),
            explain_cache: self.work.explain_cache,
            runs: &self.work.loaded.config.runs,
            setting_sources: &self.work.loaded.setting_sources,
            set_overrides: &set_overrides,
            picked: self.work.picked,
            report: &report,
            run_id: run.as_str(),
            run_dir: dir.path(),
            max_output,
            rerun: self.work.rerun,
        };
        let (diagnostics, keys) = self.warnings();
        let mut outcome = output::outcome(&shown)
            .field("root", &self.work.loaded.root)
            .diagnostics(diagnostics)
            .exit(worst(&report));
        outcome = leaf_evidence(outcome, None, &report, None);
        if keys {
            let started = (self.work.commit, self.work.started);
            let row = timing_row(run.as_str(), started, &report, shown.picked);
            outcome = outcome.job_timings(row);
        }
        let printed = crate::frame::emit::job_result("run", Ok(outcome));
        let packet = reports::Packet::parse(&printed.stdout, (run, &name), printed.exit)?;
        super::super::exact_leaf(packet, None)
    }

    /// The warnings a worker's report carries before its target runs: the config's, the home's,
    /// and the home's case keys when they could not be read, with whether they could.
    fn warnings(&self) -> (Vec<Diagnostic>, bool) {
        let mut diagnostics = self.work.loaded.warnings.clone();
        diagnostics.extend(self.home.warnings().iter().cloned());
        let keys = self.home.case_keys().map_err(|d| Diagnostic {
            severity: Severity::Warning,
            ..*d
        });
        diagnostics.extend(keys.as_ref().err().cloned());
        (diagnostics, keys.is_ok())
    }
}

/// The note `notes` keeps for `name` alone, as the run of that one target would show it.
fn only(notes: &Notes, name: &str) -> Notes {
    let kept = notes.get_key_value(name);
    kept.map(|(name, note)| (name.clone(), note.clone()))
        .into_iter()
        .collect()
}

/// The report of a run whose one target reused a verified pass: no worker ran it, so it used no
/// width, saw no load and its unit named no limits.
fn reused_run(target: TargetReport) -> Report {
    Report {
        no_work: None,
        targets: vec![target],
        filter: None,
        steps: Vec::new(),
        width: 0,
        queue: "machine".into(),
        seen: Default::default(),
        diagnostics: Vec::new(),
        stopped: None,
    }
}

/// Writes the coordinator's pre-run `cargo metadata` answers into the run's own invocation folder
/// and returns the sealed reference for `TargetJob`. Returns `None` on any I/O or serialization
/// failure so workers fall back to asking Cargo themselves.
fn write_shared_metadata(
    dir: &Folder,
    shared: &verdict_cache::SharedMetadata,
) -> Option<crate::frame::worker::SharedMetadataRef> {
    use sha2::{Digest, Sha256};
    const FILE: &str = ".shared-metadata.json";
    let bytes = serde_json::to_vec(shared).ok()?;
    fastgate_base::fs::atomic::write_unflushed(&dir.path().join(FILE), &bytes).ok()?;
    let sha256 = fastgate_base::hex::encode(Sha256::digest(&bytes));
    Some(crate::frame::worker::SharedMetadataRef {
        file: FILE.to_owned(),
        sha256,
    })
}
