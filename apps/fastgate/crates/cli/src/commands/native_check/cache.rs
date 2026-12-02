//! A declared typecheck receipt shares selection and fingerprinting with the other units.

mod settle;
pub(super) mod wire;
pub(super) use settle::finish;

use super::{pick::Pick, probe::Observation};
use crate::commands::run::ordinary_cache::{ambient_environment, checkout_lock, sample_rate};
use crate::runview::cache::Decision;
use fastgate_cache::{
    declared::{CheckInputs, CheckStamps},
    ordinary::{Coverage, Lookup, ResetToken, Results},
};
use fastgate_config::Loaded;
use fastgate_git::Repo;
use fastgate_home::{Home, ProjectId, flock::FileLock};
use fastgate_lint::{
    Ctx, Job, Scope, Status, Unit, UnitResult,
    run::{CacheLaunch, RuntimeCheck},
    run_jobs,
};
use fastgate_observe::ordinary::InputStamp;
use fastgate_run::process::redact::Redactor;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::ffi::OsString;
use std::path::Path;

pub(super) const ENABLED: &str = "native-typecheck-cache-v3";
type NativeLookup = Lookup<(String, Coverage)>;

pub(super) fn declared(loaded: &Loaded, unit: &str) -> bool {
    loaded.project.target[unit].value.cache_inputs.is_some()
        && loaded.compiled.model().targets[unit].rung == fastgate_select::Rung::Typecheck
}

pub(super) fn fence(repo: &Repo) -> Option<FileLock> {
    if std::env::var_os("CTL_MERGE").is_some_and(|value| value == "1") {
        return None;
    }
    checkout_lock(&repo.git_dir, true).ok()
}

#[derive(Deserialize, Serialize)]
pub(super) struct Proof<I = InputStamp> {
    unit: String,
    launch: CacheLaunch,
    inputs: Vec<I>,
    reset: ResetToken,
}

#[derive(Deserialize, Serialize)]
pub(super) enum Pending<I = InputStamp> {
    Hit(Proof<I>),
    Pass {
        proof: Proof<I>,
        selector: String,
        origin: String,
        coverage: Coverage,
    },
    Disable(Proof<I>),
}

#[derive(Default)]
pub(super) struct Batch {
    pub records: Vec<Pending>,
    pub notes: Vec<Note>,
}

#[derive(Serialize)]
pub(super) struct Note {
    pub target: String,
    pub decision: Decision,
    pub why: String,
}

pub(super) enum Reuse {
    Enabled,
    Unavailable,
    Bypassed(&'static str),
}

impl From<bool> for Reuse {
    fn from(enabled: bool) -> Self {
        if enabled {
            Self::Enabled
        } else {
            Self::Unavailable
        }
    }
}

pub(super) struct Cache<'a> {
    observed: &'a Observation,
    prefix: &'a str,
    origin: String,
    prepared: Result<Preparation, String>,
    reuse: Reuse,
    redactor: Redactor,
    pub batch: Batch,
}

struct Preparation {
    store: Results,
    inputs: CheckInputs,
    stamps: CheckStamps,
    environment: Vec<(OsString, OsString)>,
}

impl<'a> Cache<'a> {
    pub(super) fn new(
        loaded: &Loaded,
        observed: &'a Observation,
        repo: &'a Repo,
        pick: &Pick,
        scope: (&Home, &ProjectId),
        reuse: Reuse,
        origin: String,
    ) -> Self {
        let (home, project) = scope;
        let prepared = open(home, project, matches!(reuse, Reuse::Enabled))
            .map_err(str::to_owned)
            .and_then(|store| {
                Ok(Preparation {
                    store,
                    inputs: CheckInputs::new(
                        &loaded.compiled,
                        &pick.files,
                        &pick.tracked,
                        loaded.consulted_files.keys().cloned(),
                    )
                    .map_err(|why| why.0)?,
                    stamps: CheckStamps::new(&loaded.root).map_err(|why| why.0)?,
                    environment: ambient_environment().collect(),
                })
            });
        Self {
            observed,
            prefix: &repo.prefix,
            origin,
            prepared,
            reuse,
            redactor: fastgate_run::session::run_redactor(&loaded.config, None),
            batch: Batch::default(),
        }
    }

    pub(super) fn run(&mut self, job: &Job<'_>, ctx: Ctx<'_>) -> (Option<UnitResult>, bool) {
        if self.observed.cache_paths.is_empty() {
            return (fresh(job, ctx), true);
        }
        let unit = job.unit;
        if let Reuse::Bypassed(why) = self.reuse
            && self.observed.cache_paths.contains_key(&unit.name)
        {
            self.note(unit, Decision::Bypassed, why.into());
            return (fresh(job, ctx), true);
        }
        let (prepared, decision, why) = match self.prepare(job, ctx) {
            Ok((prepared, Lookup::Hit((origin, coverage)))) => {
                return self.verify_version(job, ctx, prepared, &origin, coverage);
            }
            Ok((mut prepared, Lookup::Sample((origin, coverage)))) => {
                prepared.sampled = Some(coverage);
                (
                    Some(prepared),
                    Decision::Miss,
                    format!("sampled declared pass from {origin}"),
                )
            }
            Ok((prepared, Lookup::Miss(why))) => (Some(prepared), Decision::Miss, why),
            Ok((_, Lookup::Disabled)) => (
                None,
                Decision::Unkeyable,
                "a sampled verdict disagreed and disabled reuse".into(),
            ),
            Err(why) => (None, Decision::Unkeyable, why),
        };
        let runtime = prepared
            .as_ref()
            .map(|prepared| RuntimeCheck::new(&prepared.proof.launch, &prepared.proof.inputs));
        let result = fresh(
            job,
            Ctx {
                control: fastgate_lint::Control {
                    cache_runtime: runtime.as_ref(),
                    ..ctx.control
                },
                ..ctx
            },
        );
        let complete = runtime.as_ref().is_none_or(RuntimeCheck::complete);
        if complete {
            self.note(unit, decision, why);
        } else {
            self.note(
                unit,
                Decision::Unkeyable,
                "the checker reported an unbound runtime search root".into(),
            );
        }
        if let Some(prepared) = prepared {
            self.stage(prepared, result.as_ref().filter(|_| complete));
        }
        (result, true)
    }

    fn verify_version(
        &mut self,
        job: &Job<'_>,
        ctx: Ctx<'_>,
        mut prepared: Prepared,
        origin: &str,
        coverage: Coverage,
    ) -> (Option<UnitResult>, bool) {
        let unit = job.unit;
        match fastgate_lint::run::cache_version(
            unit,
            Ctx {
                limit: job.limit,
                ..ctx
            },
        ) {
            Ok(version) => {
                self.batch.records.push(Pending::Hit(prepared.proof));
                self.note(
                    unit,
                    Decision::Hit,
                    format!("reused declared pass from {origin}"),
                );
                (
                    UnitResult::from_verified_pass(
                        &unit.name,
                        unit.tool.name(),
                        &version,
                        coverage.files,
                        coverage.checked,
                    ),
                    false,
                )
            }
            Err(why) => {
                self.note(
                    unit,
                    Decision::Miss,
                    "the cached pass's version probe failed".into(),
                );
                let result = UnitResult::new(&unit.name, unit.tool.name()).not_run(*why);
                prepared.sampled = Some(coverage);
                self.stage(prepared, Some(&result));
                (Some(result), true)
            }
        }
    }

    fn note(&mut self, unit: &Unit, decision: Decision, why: String) {
        self.batch.notes.push(Note {
            target: unit.name.clone(),
            decision,
            why: self.redactor.apply(&why),
        });
    }

    fn prepare(&self, job: &Job<'_>, ctx: Ctx<'_>) -> Result<(Prepared, NativeLookup), String> {
        let name = &job.unit.name;
        let watch = self
            .observed
            .cache_paths
            .get(name)
            .ok_or("the unit has no declared typecheck cache")?;
        if !matches!(job.scope, Scope::Full) {
            return Err("only whole typechecks can reuse a pass".into());
        }
        let prepared = self.prepared.as_ref().map_err(Clone::clone)?;
        let ignore = self
            .observed
            .ignores
            .as_ref()
            .ok_or("Git's ignore settings could not be verified")?;
        let target = target(name);
        let recipe = format!("{:?} {:?}", job.unit, job.limit);
        let selector = prepared.store.selector(
            ctx.root,
            self.prefix,
            &target,
            [ENABLED, &recipe, ignore],
            prepared.environment.clone(),
        );
        let launch = fastgate_lint::run::cache_launch(
            job.unit,
            ctx.root,
            &watch.configs,
            ctx.control.receipts,
        )?;
        let paths = prepared
            .inputs
            .paths(name)
            .chain(watch.paths.iter().map(std::path::PathBuf::from))
            .chain(launch.paths.iter().cloned())
            .collect();
        let pass = prepared.store.native_pass(ctx.root, &selector);
        let inputs = prepared
            .stamps
            .capture(paths, launch.trees.clone(), pass.inputs())
            .map_err(|why| why.0)?;
        let (attempt, lookup) = pass
            .lookup(&target, sample_rate()?, &inputs)
            .into_attempt()?;
        Ok((
            Prepared {
                proof: Proof {
                    unit: name.clone(),
                    launch,
                    inputs,
                    reset: attempt.into_reset_token(),
                },
                selector,
                sampled: None,
            },
            lookup,
        ))
    }

    fn stage(&mut self, prepared: Prepared, result: Option<&UnitResult>) {
        let coverage = result.and_then(clean_coverage);
        if sampled_disagreed(prepared.sampled, coverage) {
            self.batch.records.push(Pending::Disable(prepared.proof));
        } else if let Some(coverage) = coverage {
            self.batch.records.push(Pending::Pass {
                proof: prepared.proof,
                selector: prepared.selector,
                origin: self.origin.clone(),
                coverage,
            });
        }
    }
}

fn fresh(job: &Job<'_>, ctx: Ctx<'_>) -> Option<UnitResult> {
    run_jobs(std::slice::from_ref(job), ctx, ctx.threads).remove(0)
}

fn sampled_disagreed(before: Option<Coverage>, after: Option<Coverage>) -> bool {
    before.is_some_and(|previous| {
        !matches!(after, Some(found)
        if (found.files, found.checked) == (previous.files, previous.checked))
    })
}

fn clean_coverage(result: &UnitResult) -> Option<Coverage> {
    (result.status() == Status::Passed && result.findings().is_empty()).then(|| Coverage {
        files: result.files(),
        checked: result.checked(),
    })
}

struct Prepared {
    proof: Proof,
    selector: String,
    sampled: Option<Coverage>,
}

fn target(unit: &str) -> String {
    format!("native:{unit}")
}

pub(super) fn ignore_key(repo: &Repo) -> Option<(String, Vec<std::path::PathBuf>)> {
    let common = repo.common_dir().ok()?.join("info/exclude");
    let user = repo.excludes_file().ok()?;
    let mut hash = Sha256::new();
    for path in [Some(common.as_path()), user.as_deref()] {
        let input = path.map(read_ignore).transpose().ok()?.flatten();
        match input {
            Some(bytes) => {
                hash.update([1]);
                hash.update(bytes.len().to_le_bytes());
                hash.update(bytes);
            }
            None => hash.update([0]),
        }
    }
    let paths = [Some(common), user].into_iter().flatten().collect();
    Some((format!("{:02x?}", hash.finalize().as_slice()), paths))
}

fn read_ignore(path: &Path) -> Result<Option<Vec<u8>>, ()> {
    if fastgate_observe::forbidden(path) {
        return Err(());
    }
    match path.canonicalize() {
        Ok(path) if !fastgate_observe::forbidden(&path) => {
            fastgate_home::regular::read(&path, 4 * 1024 * 1024).map_err(|_| ())
        }
        Err(why) if why.kind() == std::io::ErrorKind::NotFound => Ok(None),
        _ => Err(()),
    }
}

fn open(home: &Home, project: &ProjectId, enabled: bool) -> Result<Results, &'static str> {
    if !enabled {
        return Err("reuse is bypassed or the checkout could not be locked exclusively");
    }
    Results::open(home, project).map_err(|_| "the results cache could not be opened")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sampled_absence_disagrees_with_the_stored_completed_verdict() {
        let clean = Some(Coverage {
            files: 2,
            checked: 2,
        });
        assert!(sampled_disagreed(clean, None));
        assert!(!sampled_disagreed(clean, clean));
        assert!(!sampled_disagreed(None, None));
    }
}
