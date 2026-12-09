//! The run's opt-in declared verdicts. No cache fault can replace the runner's judgment.

mod proof;

use crate::session::{Report, ReusedPass, TargetReport, VerdictCache, run_redactor};
use fastgate_base::env::{JUNIT_ENV, LEASE_ENV, RUN_DIR_ENV};
use fastgate_cache::{
    Unkeyable,
    declared::{self, RunInputs},
    input::InputStamp,
    ordinary::{
        Attempt, Lookup, Results, SampleRate, VerdictKey, VerdictNote, VerdictPass, VerdictScope,
        VerdictState,
    },
};
use fastgate_store::{Home, ProjectId};
use fastgate_workspace::{
    config::{LoadOptions, Loaded, RunKind},
    git::Repo,
};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    path::PathBuf,
    time::{Duration, Instant},
};

/// The load options the process gives now, so a decision can confirm the config did not change
/// under the run.
pub type Reload<'a> = Box<dyn Fn() -> Option<LoadOptions> + 'a>;

/// What one run's verdict decisions need: its config, home, project, run ID and run folder.
pub struct Scope<'a> {
    pub loaded: &'a Loaded,
    pub home: &'a Home,
    pub project: &'a ProjectId,
    pub run_id: &'a str,
    pub dir: &'a crate::folder::Folder,
}

pub struct Run<'a> {
    loaded: &'a Loaded,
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
}

pub type Notes = BTreeMap<String, VerdictNote>;

struct Pending {
    attempt: Attempt,
    key: VerdictKey,
    before: RunInputs,
    environment: Vec<(OsString, OsString)>,
    sampled: Option<VerdictPass>,
}

impl<'a> Run<'a> {
    pub fn new(run: Scope<'a>, reload: Reload<'a>) -> Option<Self> {
        if !run.loaded.config.external.is_empty() || !run.loaded.project.database.is_empty() {
            return None;
        }
        let repo = Repo::open(&run.loaded.root).ok()?;
        Some(Self {
            loaded: run.loaded,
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
        &self,
        target: &str,
        environment: &[(OsString, OsString)],
        prior: &[InputStamp],
    ) -> Result<RunInputs, Unkeyable> {
        let run = &self.loaded.config.runs[target];
        let RunKind::Command { argv, .. } = &run.kind else {
            return Err(Unkeyable("the runner has no declared command proof".into()));
        };
        let request = declared::Request {
            root: &self.loaded.root,
            cwd: run.cwd.as_deref().unwrap_or(&self.loaded.root),
            protected_dirs: &[],
            compiled: &self.loaded.compiled,
            targets: [target].into(),
            tools: &argv[..1],
            configs: &self.configs,
            search: &declared::search(environment),
            project: &self.loaded.project,
            repo: Some(&self.repo),
        };
        declared::collect_verdict(&request, prior, Instant::now() + Duration::from_secs(4))
    }

    pub fn finish(mut self, report: &Report) -> Notes {
        let retired = fastgate_diag::exit_code(&report.diagnostics) == 0;
        for target in &report.targets {
            let publication = self.pending.remove(&target.name).map(|pending| {
                if retired {
                    self.publish(target, pending)
                } else {
                    Ok("the run did not retire cleanly")
                }
            });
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
                    Ok(reason) => note.why.push_str(reason),
                    Err(why) => note.why.push_str(&why.0),
                }
            } else if note.state == VerdictState::Reused && target.reused.is_none() {
                *note = fresh("the run could not retain the reuse evidence");
            }
        }
        let redactor = run_redactor(&self.loaded.config, None);
        self.decisions
            .into_iter()
            .map(|(name, (key, mut note))| {
                note.why = redactor.apply(&note.why);
                let _ = self
                    .store
                    .keep_verdict_note(&self.loaded.root, &name, key, note.clone());
                (name, note)
            })
            .collect()
    }

    fn publish(&self, target: &TargetReport, pending: Pending) -> Result<&'static str, Unkeyable> {
        let after = self.snapshot(&target.name, &pending.environment, pending.before.stamps())?;
        if !self.config_matches() {
            return Ok("config changed during the run");
        }
        pending.before.verify_verdict_unchanged(&after)?;
        let pass = self.proved_pass(target);
        if let Some(sampled) = pending.sampled
            && pass.as_ref().is_none_or(|(now, _)| {
                now.counts.passed != sampled.counts.passed
                    || now.counts.skipped != sampled.counts.skipped
                    || now.cases != sampled.cases
            })
        {
            let disabled = self
                .store
                .disable_verdict(&pending.attempt, "a sampled run disagreed with its verdict");
            return Ok(if matches!(disabled, Ok(true)) {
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
                after.into_stamps(),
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
        self.loaded
            .project
            .target
            .get(target)
            .is_some_and(|definition| definition.value.cache_inputs.is_some())
            && self.loaded.target_path_independent(target)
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
        let run = &self.loaded.config.runs[target];
        if !self.config_matches() {
            return Err("the config changed before verdict lookup".into());
        }
        let environment = effective_environment(environment);
        // A Merkle tree can locate previous stat hints. The live inventory still
        // verifies membership and each hint's identity, including untracked inputs.
        let prior = self.tree.as_ref().map_or_else(Vec::new, |tree| {
            self.store.tree_prior(&self.loaded.root, target, tree)
        });
        let before = self
            .snapshot(target, &environment, &prior)
            .map_err(|why| why.0)?;
        let RunKind::Command { argv, .. } = &run.kind else {
            return Err("the runner has no whole-target proof".into());
        };
        let action = action(self.loaded, run, argv);
        let key = self.store.verdict_key(
            VerdictScope {
                root: &self.loaded.root,
                common_git_dir: &self.common_git_dir,
                project_prefix: &self.repo.prefix,
            },
            target,
            &action,
            &environment,
            &self.configs,
            before.stamps(),
        );
        let (attempt, decision) = self
            .store
            .lookup_verdict(
                &self.loaded.root,
                target,
                &key,
                before.stamps(),
                SampleRate::DEFAULT,
            )
            .into_attempt()
            .map_err(|_| "the cache is disabled or its generation could not be read")?;
        let changed = self.store.verdict_changes(&self.loaded.root, target, &key);
        let mut note = fresh("there is no matching verified pass");
        note.changed = changed;
        let sampled = match decision {
            Lookup::Hit(pass) => {
                let after = self
                    .snapshot(target, &environment, before.stamps())
                    .map_err(|why| why.0)?;
                before
                    .verify_verdict_unchanged(&after)
                    .map_err(|why| why.0)?;
                if !self.config_matches() || !self.store.confirm_verdict(&attempt) {
                    return Err("the config or cache generation changed during lookup".into());
                }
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
                sampled,
            },
        );
        Ok(None)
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

fn action(
    loaded: &Loaded,
    run: &fastgate_workspace::config::Run,
    argv: &[String],
) -> Vec<OsString> {
    let mut action = vec![
        "test:command-junit".into(),
        run.cwd
            .as_deref()
            .unwrap_or(&loaded.root)
            .as_os_str()
            .to_owned(),
        format!("{:?}", run.budget).into(),
        format!("{:?}", run.timeout).into(),
    ];
    action.extend(argv.iter().map(OsString::from));
    action
}

fn effective_environment(environment: &BTreeMap<String, String>) -> Vec<(OsString, OsString)> {
    // The runner supplies fresh output paths and a lease token even for identical invocations.
    let metered_tmpdir = std::env::var_os("FG_TEMP_CONTROL").is_some();
    environment
        .iter()
        .filter(|(name, _)| match name.as_str() {
            "TMPDIR" | "FG_TEMP_CONTROL" => !metered_tmpdir,
            RUN_DIR_ENV | JUNIT_ENV | LEASE_ENV => false,
            _ => true,
        })
        .map(|(name, value)| (name.into(), value.into()))
        .collect()
}

#[cfg(test)]
mod tests;
