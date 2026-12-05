//! The run's opt-in declared verdicts. No cache fault can replace the runner's judgment.

use super::Started;
use clap::ArgMatches;
use fastgate_cache::{
    Unkeyable,
    declared::{self, RunInputs},
    input::{InputKind, InputStamp, declared_input},
    ordinary::{Attempt, Lookup, PassCounts, Results, SampleRate, VerdictKey, VerdictPass},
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
    dir: &'a fastgate_run::folder::Folder,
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
    sampled: Option<VerdictPass>,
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
            dir: run.run_dir,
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
        if !self.config_matches() || pending.before.verify_verdict_unchanged(&after).is_err() {
            return;
        }
        let pass = self.proved_pass(target);
        if let Some(sampled) = pending.sampled
            && pass.as_ref().is_none_or(|(now, _)| {
                now.counts.passed != sampled.counts.passed
                    || now.counts.skipped != sampled.counts.skipped
                    || now.cases != sampled.cases
            })
        {
            let _ = self
                .store
                .disable_verdict(&pending.attempt, "a sampled run disagreed with its verdict");
            return;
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
        }
    }

    fn proved_pass(&self, target: &TargetReport) -> Option<(VerdictPass, InputStamp)> {
        let counts = pass_counts(target)?;
        let folder =
            fastgate_run::folder::Folder::open_private(&self.dir.path().join(&target.name)).ok()?;
        let path = folder.path().join("report.json");
        let stamp =
            declared_input(&self.loaded.root, path.clone(), InputKind::NativeContent).ok()?;
        let bytes = folder.read_bounded("report.json", 16 << 20).ok()??;
        let rows: Vec<ReportRow> = serde_json::from_slice(&bytes).ok()?;
        if rows
            .iter()
            .filter(|row| row.reported == fastgate_run::Reported::Passed)
            .count()
            != counts.passed.get()
            || rows.len().checked_sub(counts.passed.get())? != counts.skipped
            || rows.iter().any(|row| !row.zero_retry())
            || stamp != declared_input(&self.loaded.root, path, InputKind::NativeContent).ok()?
        {
            return None;
        }
        let names: Vec<_> = rows
            .iter()
            .map(|row| format!("{:?}:{}", row.reported, row.id.0))
            .collect();
        let cases = self.store.verdict_cases(names.iter().map(String::as_str));
        Some((
            VerdictPass {
                origin: self.run_id.into(),
                counts,
                cases,
            },
            stamp,
        ))
    }
}

#[derive(serde::Deserialize)]
struct ReportRow {
    id: fastgate_run::CaseId,
    reported: fastgate_run::Reported,
    retries: Option<usize>,
    #[serde(default)]
    retry_count_unknown: bool,
}

impl ReportRow {
    fn zero_retry(&self) -> bool {
        use fastgate_run::Reported;
        !self.id.0.is_empty()
            && !self.retry_count_unknown
            && match self.reported {
                Reported::Passed => self.retries == Some(0),
                Reported::Skipped => self.retries.unwrap_or(0) == 0,
                _ => false,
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
            Lookup::Hit(pass) => {
                let after = self.snapshot(target, &environment, before.stamps()).ok()?;
                before.verify_verdict_unchanged(&after).ok()?;
                if !self.config_matches() || !self.store.confirm_verdict(&attempt) {
                    return None;
                }
                return Some((
                    ReusedPass {
                        origin: pass.origin,
                        passed: pass.counts.passed.get(),
                    },
                    pass.counts.skipped,
                ));
            }
            Lookup::Sample(pass) => Some(pass),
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
