//! The run's reused verdicts: Rust targets by default, and command targets whose inputs are
//! declared when the run asks. No cache fault can replace the runner's judgment.

mod key;
mod proof;
mod shadow;
mod tools;

pub use shadow::{Agreement, Binary, LastPass, Shadow};

use key::{action, effective_environment};

use crate::language::{Languages, PassInputs};
use crate::session::{Report, ReusedPass, TargetReport, VerdictCache, run_redactor};
use fastgate_cache::{
    Unkeyable,
    declared::{self, Derived, RunInputs},
    input::InputStamp,
    ordinary::{
        Attempt, KeyedRun, Lookup, Results, SampleRate, VerdictKey, VerdictNote, VerdictPass,
        VerdictScope, VerdictState,
    },
};
use fastgate_store::{Home, ProjectId};
use fastgate_workspace::{
    config::{LoadOptions, Loaded, RunKind},
    git::Repo,
};
use std::{
    borrow::Cow,
    collections::BTreeMap,
    ffi::OsString,
    path::PathBuf,
    time::{Duration, Instant},
};

/// The load options the process gives now, so a decision can confirm the config did not change
/// under the run.
pub type Reload<'a> = Box<dyn Fn() -> Option<LoadOptions> + 'a>;

/// Which targets a run may reuse a pass for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Rust targets that declare their inputs, which every run reuses unless told not to.
    Rust,
    /// Rust targets and command targets whose inputs are declared, as `--cache` asks.
    Declared,
}

/// What one run's verdict decisions need: its config, home, project, run ID and run folder, the
/// languages that derive a target's own inputs, and which targets may reuse a pass.
pub struct Scope<'a> {
    pub loaded: &'a Loaded,
    pub home: &'a Home,
    pub project: &'a ProjectId,
    pub run_id: &'a str,
    pub dir: &'a crate::folder::Folder,
    pub languages: &'a Languages<'a>,
    pub mode: Mode,
    /// Run every target fresh, and record which ones a verified pass would have let the run skip.
    pub shadow: bool,
}

pub struct Run<'a> {
    loaded: &'a Loaded,
    languages: &'a Languages<'a>,
    mode: Mode,
    /// The project reads a test database or an external tree, which command keys do not cover.
    external_state: bool,
    answers: tools::Answers,
    reload: Reload<'a>,
    run_id: &'a str,
    dir: &'a crate::folder::Folder,
    configs: Vec<PathBuf>,
    store: Results,
    tree: Option<String>,
    /// The checkout, opened once; every snapshot lists its inputs through it.
    repo: Repo,
    common_git_dir: PathBuf,
    pending: BTreeMap<String, Pending>,
    decisions: BTreeMap<String, (Option<VerdictKey>, VerdictNote)>,
    /// `Some` in shadow mode, which reuses nothing.
    shadow: Option<shadow::Ledger>,
}

pub type Notes = BTreeMap<String, VerdictNote>;

/// What a run's verdict decisions left: each considered target's note and, in shadow mode, every
/// target's shadow record.
#[derive(Default)]
pub struct Finished {
    pub notes: Notes,
    pub shadow: BTreeMap<String, Shadow>,
}

struct Pending {
    attempt: Attempt,
    key: VerdictKey,
    before: Snapshot,
    environment: Vec<(OsString, OsString)>,
    /// The environment the target runs with, which a language's own tools run in too.
    launched: BTreeMap<String, String>,
    sampled: Option<VerdictPass>,
}

/// The inputs of a target at one moment, and the facts its language named that no file holds.
struct Snapshot {
    inputs: RunInputs,
    facts: Vec<(String, String)>,
}

impl Snapshot {
    fn verify_unchanged(&self, after: &Self) -> Result<(), Unkeyable> {
        self.inputs.verify_verdict_unchanged(&after.inputs)?;
        if self.facts != after.facts {
            return Err(Unkeyable("the toolchain changed during the command".into()));
        }
        Ok(())
    }
}

impl<'a> Run<'a> {
    pub fn new(run: Scope<'a>, reload: Reload<'a>) -> Option<Self> {
        let repo = Repo::open(&run.loaded.root).ok()?;
        Some(Self {
            loaded: run.loaded,
            languages: run.languages,
            mode: run.mode,
            external_state: !run.loaded.config.external.is_empty()
                || !run.loaded.project.database.is_empty(),
            answers: tools::Answers::default(),
            reload,
            run_id: run.run_id,
            dir: run.dir,
            configs: run.loaded.consulted_files.keys().cloned().collect(),
            store: Results::open_verdict(run.home, run.project).ok()?,
            tree: repo.head_tree().ok().flatten(),
            common_git_dir: repo.common_dir().ok()?,
            repo,
            pending: BTreeMap::new(),
            decisions: BTreeMap::new(),
            shadow: run.shadow.then(shadow::Ledger::default),
        })
    }

    fn config_matches(&self) -> bool {
        (self.reload)().is_some_and(|options| {
            config_unchanged(self.loaded, &options)
                && Repo::open(&self.loaded.root).is_ok_and(|repo| {
                    repo.prefix == self.repo.prefix
                        && repo
                            .common_dir()
                            .is_ok_and(|dir| dir == self.common_git_dir)
                })
        })
    }

    fn snapshot(
        &mut self,
        target: &str,
        environment: &[(OsString, OsString)],
        launched: &BTreeMap<String, String>,
        prior: &[InputStamp],
    ) -> Result<Snapshot, Unkeyable> {
        let loaded = self.loaded;
        let run = &loaded.config.runs[target];
        let cargo = ["cargo".to_owned()];
        let (tools, derived) = match &run.kind {
            RunKind::Command { argv, .. } => (&argv[..1], None),
            RunKind::Rust(_) => {
                let answers = &mut self.answers;
                let derived = self
                    .languages
                    .pass_inputs(&loaded.root, run, launched, &mut |query| {
                        answers.ask(query, launched)
                    })
                    .ok_or_else(|| Unkeyable("the language gives no pass proof".into()))?
                    .map_err(Unkeyable)?;
                (&cargo[..], Some(derived))
            }
            _ => return Err(Unkeyable("the runner has no whole-target proof".into())),
        };
        let request = declared::Request {
            root: &loaded.root,
            cwd: run.cwd.as_deref().unwrap_or(&loaded.root),
            protected_dirs: &[],
            compiled: &loaded.compiled,
            targets: [target].into(),
            tools,
            configs: &self.configs,
            search: &declared::search(environment),
            project: &loaded.project,
            repo: Some(&self.repo),
        };
        let until = Instant::now() + Duration::from_secs(4);
        let Some(PassInputs {
            folders,
            files,
            facts,
        }) = derived
        else {
            let inputs = declared::collect_verdict(&request, prior, until)?;
            return Ok(Snapshot {
                inputs,
                facts: Vec::new(),
            });
        };
        let derived = Derived {
            folders: &folders,
            files: &files,
        };
        let inputs = declared::collect_derived_verdict(&request, &derived, prior, until)?;
        Ok(Snapshot { inputs, facts })
    }

    /// Stores the passes the run proved. `cap` says whether the run's unit kept clear of its hard
    /// memory cap, read once every target here has ended: an `Err` gives why no pass is stored,
    /// because an allocation the cap refused can end in a passing exit.
    pub fn finish(mut self, report: &Report, cap: Result<(), String>) -> Finished {
        let retired = fastgate_diag::exit_code(&report.diagnostics) == 0;
        // The tools answered before the commands ran. Asking again after them is what lets a
        // compiler that changed during the run refuse the store.
        self.answers = tools::Answers::default();
        for target in &report.targets {
            let publication = self.pending.remove(&target.name).map(|pending| {
                if !retired {
                    Ok(Cow::Borrowed("the run did not retire cleanly"))
                } else if let Err(why) = &cap {
                    Ok(Cow::Owned(why.clone()))
                } else {
                    self.publish(target, pending).map(Cow::Borrowed)
                }
            });
            // By default a run reports only the targets it considered, so a run with nothing
            // eligible reads as it did before reuse.
            if self.mode == Mode::Rust
                && publication.is_none()
                && !self.decisions.contains_key(&target.name)
            {
                continue;
            }
            let (_, note) = self
                .decisions
                .entry(target.name.clone())
                .or_insert_with(|| {
                    (
                        None,
                        fresh("no whole-target proof was available for this runner or selection"),
                    )
                });
            if let Some(result) = publication {
                note.why.push_str(". ");
                match result {
                    Ok(reason) => note.why.push_str(&reason),
                    Err(why) => note.why.push_str(&why.0),
                }
            } else if note.state == VerdictState::Reused && target.reused.is_none() {
                *note = fresh("the run could not retain the reuse evidence");
            }
        }
        let redactor = run_redactor(&self.loaded.config, None);
        let shadow = self.shadow.as_ref().map_or_else(BTreeMap::new, |ledger| {
            report
                .targets
                .iter()
                .map(|target| {
                    let why = self.decisions.get(&target.name).map_or_else(
                        || "the target is not eligible for reuse".to_owned(),
                        |(_, note)| redactor.apply(&note.why),
                    );
                    let run = self.loaded.config.runs.get(&target.name);
                    let record = ledger.record(&self.store, &self.loaded.root, target, run, why);
                    (target.name.clone(), record)
                })
                .collect()
        });
        let notes = self
            .decisions
            .into_iter()
            .map(|(name, (key, mut note))| {
                note.why = redactor.apply(&note.why);
                let _ = self
                    .store
                    .keep_verdict_note(&self.loaded.root, &name, key, note.clone());
                (name, note)
            })
            .collect();
        Finished { notes, shadow }
    }

    fn publish(
        &mut self,
        target: &TargetReport,
        pending: Pending,
    ) -> Result<&'static str, Unkeyable> {
        let after = self.snapshot(
            &target.name,
            &pending.environment,
            &pending.launched,
            pending.before.inputs.stamps(),
        )?;
        if !self.config_matches() {
            return Ok("config changed during the run");
        }
        if built_other_than_keyed(self.loaded.config.runs.get(&target.name), target.build_mode) {
            return Ok(
                "the target built alone after its group's build failed, so its pass is not stored",
            );
        }
        pending.before.verify_unchanged(&after)?;
        let pass = self.proved_pass(target);
        let agreed = pending.sampled.as_ref().map(|sampled| {
            pass.as_ref().is_some_and(|(now, _)| {
                now.counts.passed == sampled.counts.passed
                    && now.counts.skipped == sampled.counts.skipped
                    && now.cases == sampled.cases
            })
        });
        if let (Some(ledger), Some(agreed)) = (self.shadow.as_mut(), agreed) {
            ledger.compared(&target.name, agreed);
        }
        if agreed == Some(false) {
            let disabled = self
                .store
                .disable_verdict(&pending.attempt, "a sampled run disagreed with its verdict");
            return Ok(if disabled.is_ok() {
                "the sample disagreed and disabled reuse"
            } else {
                "the sample disagreed but its cache state could not be retired"
            });
        }
        if let Some((pass, report)) = pass {
            let saved = self.store.remember_verdict(
                &self.loaded.root,
                &pending.attempt,
                &pending.key,
                pass,
                after.inputs.into_stamps(),
                report,
            );
            if saved.is_ok()
                && let Some(tree) = &self.tree
            {
                self.store
                    .keep_tree_prior(&self.loaded.root, &target.name, tree, &pending.key);
            }
            if saved.is_ok() {
                return Ok("a verified pass was stored");
            }
            return Ok("the pass could not be stored");
        }
        Ok("the report did not prove a complete zero-retry pass")
    }
}

impl VerdictCache for Run<'_> {
    fn permits(&self, target: &str) -> bool {
        let Some(run) = self.loaded.config.runs.get(target) else {
            return false;
        };
        let definition = self.loaded.project.target.get(target);
        match &run.kind {
            RunKind::Rust(rust) => {
                // The key holds the packages a Rust target builds, but its tests and build
                // scripts can read any file, such as one named from `CARGO_MANIFEST_DIR/..`.
                // Only the project can say nothing outside its packages, `reads` and `owns` is
                // read, so the target must declare its inputs. It opts out with
                // `path-independent = false`. A case wrapper or an external tree reaches state
                // the key does not hold.
                let declared = definition.is_some_and(|d| d.value.cache_inputs.is_some());
                let opted_out = definition
                    .and_then(|d| d.value.path_independent.as_ref())
                    .is_some_and(|setting| !setting.value);
                declared
                    && !opted_out
                    && rust.case_wrap.is_empty()
                    && !self
                        .loaded
                        .config
                        .external
                        .iter()
                        .any(|external| external.targets.contains(target))
            }
            RunKind::Command { .. } => {
                self.mode == Mode::Declared
                    && !self.external_state
                    && definition.is_some_and(|d| d.value.cache_inputs.is_some())
                    && self.loaded.target_path_independent(target)
            }
            _ => false,
        }
    }

    fn lookup(
        &mut self,
        target: &str,
        environment: &BTreeMap<String, String>,
    ) -> Option<(ReusedPass, usize)> {
        match self.decide(target, environment) {
            Ok(reused) => reused,
            Err(why) => {
                self.decisions.insert(target.into(), (None, fresh(why)));
                None
            }
        }
    }
}

impl Run<'_> {
    fn decide(
        &mut self,
        target: &str,
        environment: &BTreeMap<String, String>,
    ) -> Result<Option<(ReusedPass, usize)>, String> {
        let loaded = self.loaded;
        let run = &loaded.config.runs[target];
        if !self.config_matches() {
            return Err("the config changed before verdict lookup".into());
        }
        let launched = environment.clone();
        let environment = effective_environment(environment, matches!(run.kind, RunKind::Rust(_)));
        // A Merkle tree can locate previous stat hints. The live inventory still
        // verifies membership and each hint's identity, including untracked inputs.
        let prior = self.tree.as_ref().map_or_else(Vec::new, |tree| {
            self.store.tree_prior(&self.loaded.root, target, tree)
        });
        let before = self
            .snapshot(target, &environment, &launched, &prior)
            .map_err(|why| why.0)?;
        let action = action(self.loaded, run).ok_or("the runner has no whole-target proof")?;
        let key = self.store.verdict_key_with(
            VerdictScope {
                root: &self.loaded.root,
                common_git_dir: &self.common_git_dir,
                project_prefix: &self.repo.prefix,
            },
            target,
            KeyedRun {
                action: &action,
                environment: &environment,
                configs: &self.configs,
                inputs: before.inputs.stamps(),
                facts: &before.facts,
            },
        );
        let (attempt, decision) = self
            .store
            .lookup_verdict(
                &self.loaded.root,
                target,
                &key,
                before.inputs.stamps(),
                SampleRate::DEFAULT,
            )
            .into_attempt()
            .map_err(|_| "the cache is disabled or its generation could not be read")?;
        let changed = self.store.verdict_changes(&self.loaded.root, target, &key);
        let mut note = fresh("there is no matching verified pass");
        note.changed = changed;
        let sampled = match decision {
            // Shadow mode checks a match as a hit would, then runs fresh to compare.
            Lookup::Hit(pass) | Lookup::Sample(pass) if self.shadow.is_some() => {
                self.confirm_match(target, &environment, &launched, &before, &attempt)?;
                note.state = VerdictState::Sampled;
                note.why = "shadow mode: a matching verified pass was found, and the target runs \
                            fresh to check it"
                    .into();
                note.origin = Some(pass.origin.clone());
                if let Some(ledger) = self.shadow.as_mut() {
                    ledger.would_reuse(target, &pass.origin);
                }
                Some(pass)
            }
            Lookup::Hit(pass) => {
                self.confirm_match(target, &environment, &launched, &before, &attempt)?;
                note.state = VerdictState::Reused;
                note.origin = Some(pass.origin.clone());
                note.why =
                    "the action, tools, environment and declared inputs match a verified pass"
                        .into();
                self.decisions.insert(target.into(), (Some(key), note));
                return Ok(Some((
                    ReusedPass {
                        origin: pass.origin,
                        passed: pass.counts.passed.get(),
                    },
                    pass.counts.skipped,
                )));
            }
            Lookup::Sample(pass) => {
                note.state = VerdictState::Sampled;
                note.why = "a fresh run was selected to verify a matching pass".into();
                note.origin = Some(pass.origin.clone());
                Some(pass)
            }
            _ => None,
        };
        self.decisions
            .insert(target.into(), (Some(key.clone()), note));
        self.pending.insert(
            target.into(),
            Pending {
                attempt,
                key,
                before,
                environment,
                launched,
                sampled,
            },
        );
        Ok(None)
    }
}

impl Run<'_> {
    /// Whether a matching pass still matches: the inputs and the toolchain read again, the config
    /// and the target's cache generation unchanged since the lookup.
    fn confirm_match(
        &mut self,
        target: &str,
        environment: &[(OsString, OsString)],
        launched: &BTreeMap<String, String>,
        before: &Snapshot,
        attempt: &Attempt,
    ) -> Result<(), String> {
        let after = self
            .snapshot(target, environment, launched, before.inputs.stamps())
            .map_err(|why| why.0)?;
        before.verify_unchanged(&after).map_err(|why| why.0)?;
        if !self.config_matches() || !self.store.confirm_verdict(attempt) {
            return Err("the config or cache generation changed during lookup".into());
        }
        Ok(())
    }
}

/// Whether the config these options load now is the one the run loaded. When every file the load
/// consulted still holds the same bytes, nothing is parsed again; otherwise the config is loaded
/// and compared, so an edit that changes nothing still matches.
fn config_unchanged(loaded: &Loaded, options: &LoadOptions) -> bool {
    if *options == loaded.options && loaded.unchanged(Instant::now() + Duration::from_secs(4)) {
        return true;
    }
    #[cfg(test)]
    tests::RELOADS.with(|count| count.set(count.get() + 1));
    fastgate_workspace::config::load(options).is_ok_and(|current| {
        current.root == loaded.root
            && current.project == loaded.project
            && current.consulted_files == loaded.consulted_files
    })
}

fn fresh(why: impl Into<String>) -> VerdictNote {
    VerdictNote {
        state: VerdictState::Fresh,
        why: why.into(),
        changed: Vec::new(),
        origin: None,
    }
}

#[cfg(test)]
mod proof_tests;
#[cfg(test)]
mod tests;

/// Whether a Rust target's binaries were built another way than its key says: the key holds the
/// group the run planned, but a target whose group build failed elsewhere builds alone, with its
/// own feature set, so its pass would answer for binaries the key does not describe.
fn built_other_than_keyed(
    run: Option<&fastgate_workspace::config::Run>,
    built: Option<&'static str>,
) -> bool {
    let planned_group = matches!(
        run.map(|run| &run.kind),
        Some(fastgate_workspace::config::RunKind::Rust(rust)) if rust.build.group.is_some()
    );
    planned_group && built != Some("group")
}
