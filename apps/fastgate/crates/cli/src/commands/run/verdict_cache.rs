//! The run's opt-in declared verdicts. No cache fault can replace the runner's judgment.

use super::Started;
use clap::ArgMatches;
use fastgate_cache::{
    Unkeyable,
    declared::{self, RunInputs},
    input::InputStamp,
    ordinary::{Attempt, Lookup, PassCounts, Results, SampleRate, VerdictKey},
};
use fastgate_run::session::{Report, ReusedPass, TargetReport, VerdictCache};
use fastgate_workspace::config::{Loaded, RunKind};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    num::NonZeroUsize,
    path::PathBuf,
    time::{Duration, Instant},
};

pub(super) struct Run<'a> {
    loaded: &'a Loaded,
    args: &'a ArgMatches,
    run_id: &'a str,
    configs: Vec<PathBuf>,
    store: Results,
    tree: Option<String>,
    pending: BTreeMap<String, Pending>,
}

struct Pending {
    attempt: Attempt,
    key: VerdictKey,
    before: RunInputs,
    environment: Vec<(OsString, OsString)>,
    sampled: Option<PassCounts>,
}

impl<'a> Run<'a> {
    pub(super) fn new(run: &'a Started<'a>, args: &'a ArgMatches) -> Option<Self> {
        if !run.loaded.config.external.is_empty() || !run.loaded.project.database.is_empty() {
            return None;
        }
        Some(Self {
            loaded: run.loaded,
            args,
            run_id: run.run_id,
            configs: run.loaded.consulted_files.keys().cloned().collect(),
            store: Results::open_verdict(run.home, run.project).ok()?,
            tree: fastgate_workspace::git::Repo::open(&run.loaded.root)
                .ok()
                .and_then(|repo| repo.head_tree().ok().flatten()),
            pending: BTreeMap::new(),
        })
    }

    fn config_matches(&self) -> bool {
        crate::selection::load(self.args).is_ok_and(|current| {
            current.root == self.loaded.root
                && current.project == self.loaded.project
                && current.consulted_files == self.loaded.consulted_files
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
        };
        declared::collect_verdict(&request, prior, Instant::now() + Duration::from_secs(4))
    }

    pub(super) fn finish(mut self, report: &Report) {
        if fastgate_diag::exit_code(&report.diagnostics) != 0 {
            return;
        }
        for target in &report.targets {
            let Some(pending) = self.pending.remove(&target.name) else {
                continue;
            };
            self.publish(target, pending);
        }
    }

    fn publish(&self, target: &TargetReport, pending: Pending) {
        let Ok(after) = self.snapshot(&target.name, &pending.environment, pending.before.stamps())
        else {
            return;
        };
        if !self.config_matches() || pending.before.verify_unchanged(&after).is_err() {
            return;
        }
        let counts = pass_counts(target);
        if let Some(sampled) = pending.sampled
            && counts
                .is_none_or(|now| now.passed != sampled.passed || now.skipped != sampled.skipped)
        {
            let _ = self
                .store
                .disable(&pending.attempt, "a sampled run disagreed with its verdict");
            return;
        }
        if let Some(counts) = counts {
            let saved = self.store.remember_run(
                &self.loaded.root,
                &pending.attempt,
                &pending.key.selector,
                self.run_id,
                after.into_stamps(),
                (Vec::new(), counts),
            );
            if saved.is_ok()
                && let Some(tree) = &self.tree
            {
                self.store
                    .keep_tree_prior(&self.loaded.root, &target.name, tree, &pending.key);
            }
        }
    }
}

impl VerdictCache for Run<'_> {
    fn lookup(
        &mut self,
        target: &str,
        environment: &BTreeMap<String, String>,
    ) -> Option<(ReusedPass, usize)> {
        let run = &self.loaded.config.runs[target];
        let definition = &self.loaded.project.target.get(target)?.value;
        if definition.cache_inputs.is_none()
            || !self.loaded.target_path_independent(target)
            || self.loaded.fresh_test_reason(target).is_some()
            || !run.wrap.is_empty()
            || !self.config_matches()
        {
            return None;
        }
        let environment = effective_environment(environment);
        // A Merkle tree can locate previous stat hints. The live inventory still
        // verifies membership and each hint's identity, including untracked inputs.
        let prior = self.tree.as_ref().map_or_else(Vec::new, |tree| {
            self.store.tree_prior(&self.loaded.root, target, tree)
        });
        let before = self.snapshot(target, &environment, &prior).ok()?;
        let RunKind::Command { argv, .. } = &run.kind else {
            return None;
        };
        let action = action(self.loaded, run, argv);
        let key = self.store.verdict_key(
            &self.loaded.root,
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
            .ok()?;
        let sampled = match decision {
            Lookup::Hit((origin, counts)) => {
                let after = self.snapshot(target, &environment, before.stamps()).ok()?;
                before.verify_unchanged(&after).ok()?;
                if !self.config_matches() {
                    return None;
                }
                return Some((
                    ReusedPass {
                        origin,
                        passed: counts.passed.get(),
                    },
                    counts.skipped,
                ));
            }
            Lookup::Sample((_, counts)) => Some(counts),
            _ => None,
        };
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
        None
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
    let mut inherited: BTreeMap<_, _> = std::env::vars_os().collect();
    // The queue replaces this inherited temp directory for each invocation.
    if inherited
        .remove(std::ffi::OsStr::new("FG_TEMP_CONTROL"))
        .is_some()
    {
        inherited.remove(std::ffi::OsStr::new("TMPDIR"));
    }
    inherited.extend(
        environment
            .iter()
            .map(|(name, value)| (name.into(), value.into())),
    );
    // Path-independent declarations also cover fastgate's private, per-invocation paths and IDs.
    for name in [
        "FASTGATE_RUN_DIR",
        "FASTGATE_JUNIT",
        fastgate_queue::LEASE_ENV,
    ] {
        inherited.remove(std::ffi::OsStr::new(name));
    }
    inherited.into_iter().collect()
}

fn pass_counts(target: &TargetReport) -> Option<PassCounts> {
    if target.exit() != 0
        || !target.parts.is_empty()
        || target.cases.iter().any(|row| {
            !fastgate_run::case::proves_zero_retry_pass(std::slice::from_ref(&row.result))
        })
    {
        return None;
    }
    Some(PassCounts {
        passed: NonZeroUsize::new(target.cases.len())?,
        skipped: target.skipped,
    })
}
