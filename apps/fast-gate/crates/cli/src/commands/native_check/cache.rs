//! Declared native inputs use the same content receipts and sampling policy as command targets.

mod settle;
pub(super) use settle::finish;

use super::probe::Observation;
use crate::commands::run::ordinary_cache::{
    ambient_environment, checkout_lock, declared::Declared, sample_rate,
};
use crate::runview::cache::Decision;
use fast_gate_cache::ordinary::{Coverage, Lookup, Results, SampleRate};
use fast_gate_config::Loaded;
use fast_gate_git::Repo;
use fast_gate_home::{Home, ProjectId, flock::FileLock};
use fast_gate_lint::{Ctx, Job, Scope, Status, UnitResult, run_jobs};
use fast_gate_observe::ordinary::InputStamp;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub(super) const ENABLED: &str = "native-declared-cache-v1";
type NativeLookup = Lookup<(String, Coverage)>;

pub(super) fn declared(loaded: &Loaded, unit: &str) -> bool {
    loaded.project.target[unit].value.cache_inputs.is_some()
}

pub(super) fn fence(repo: &Repo) -> Option<FileLock> {
    if std::env::var_os("CTL_MERGE").is_some_and(|value| value == "1") {
        return None;
    }
    checkout_lock(&repo.git_dir, true).ok()
}

#[derive(Deserialize, Serialize)]
pub(super) enum Pending {
    Hit {
        unit: String,
        lookup_ms: u64,
        launch: Vec<PathBuf>,
        inputs: Vec<InputStamp>,
    },
    Pass {
        target: String,
        selector: String,
        origin: String,
        inputs: Vec<InputStamp>,
        coverage: Coverage,
    },
    Disable {
        target: String,
        inputs: Vec<InputStamp>,
    },
    Bypassed(String),
}

#[derive(Default)]
pub(super) struct Batch {
    pub(super) records: Vec<Pending>,
    pub(super) notes: Vec<Note>,
}

#[derive(Serialize)]
pub(super) struct Note {
    pub target: String,
    pub decision: Decision,
    pub why: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lookup_ms: Option<u64>,
}

pub(super) struct SlowLookup {
    pub lookup: Duration,
    pub fresh: Duration,
}

pub(super) struct Cache<'a> {
    loaded: &'a Loaded,
    observed: &'a Observation,
    repo: &'a Repo,
    origin: String,
    store: Result<Results, &'static str>,
    sample: Result<SampleRate, &'static str>,
    environment: Vec<(OsString, OsString)>,
    exclude: Option<String>,
    pub(super) batch: Batch,
}

impl<'a> Cache<'a> {
    pub(super) fn new(
        loaded: &'a Loaded,
        observed: &'a Observation,
        repo: &'a Repo,
        store: Result<Results, &'static str>,
        origin: String,
    ) -> Self {
        let exclude = repo.common_dir().ok().and_then(|path| exclude(&path));
        Self {
            loaded,
            observed,
            repo,
            origin,
            store,
            sample: sample_rate(),
            environment: ambient_environment().collect(),
            exclude,
            batch: Batch::default(),
        }
    }

    pub(super) fn run(
        &mut self,
        job: &Job<'_>,
        ctx: Ctx<'_>,
        slower: Option<&SlowLookup>,
    ) -> (Option<UnitResult>, bool) {
        let unit = job.unit;
        let eligible = self.store.is_ok() && self.observed.cache_paths.contains_key(&unit.name);
        if eligible && let Some(slower) = slower {
            self.batch
                .records
                .push(Pending::Bypassed(unit.name.clone()));
            self.note(
                unit,
                Decision::Bypassed,
                format!(
                    "warm cache lookup took {} ms, versus {} ms for a fresh check",
                    slower.lookup.as_millis(),
                    slower.fresh.as_millis(),
                ),
                None,
            );
            return (fresh(job, ctx), true);
        }
        let started = Instant::now();
        let preparation = self.prepare(job, ctx);
        let lookup_ms = eligible.then(|| elapsed(started));
        let (record, decision, why) = match preparation {
            Ok((prepared, Lookup::Hit((origin, coverage)))) => {
                let result = UnitResult::from_verified_pass(
                    &unit.name,
                    unit.tool.name(),
                    &unit.version,
                    coverage.files,
                    coverage.checked,
                );
                self.batch.records.push(Pending::Hit {
                    unit: unit.name.clone(),
                    lookup_ms: lookup_ms.unwrap_or_default(),
                    inputs: prepared.declared.inputs().to_vec(),
                    launch: prepared.launch,
                });
                self.note(
                    unit,
                    Decision::Hit,
                    format!("reused declared pass from {origin}"),
                    lookup_ms,
                );
                return (result, false);
            }
            Ok((record, Lookup::Sample((origin, _)))) => (
                Some(record),
                Decision::Miss,
                format!("sampled declared pass from {origin}"),
            ),
            Ok((record, Lookup::Miss(why))) => (Some(record), Decision::Miss, why.into()),
            Ok((_, Lookup::Disabled)) => (
                None,
                Decision::Unkeyable,
                "a sampled verdict disagreed and disabled reuse".into(),
            ),
            Err(why) => (None, Decision::Unkeyable, why.into()),
        };
        let result = fresh(job, ctx);
        self.note(unit, decision, why, lookup_ms);
        if let Some((record, result)) = record.zip(result.as_ref()) {
            self.stage(record, unit, result);
        }
        (result, true)
    }

    fn note(
        &mut self,
        unit: &fast_gate_lint::Unit,
        decision: Decision,
        why: String,
        lookup_ms: Option<u64>,
    ) {
        self.batch.notes.push(Note {
            target: unit.name.clone(),
            decision,
            why,
            lookup_ms,
        });
    }

    fn prepare(
        &self,
        job: &Job<'_>,
        ctx: Ctx<'_>,
    ) -> Result<(Prepared, NativeLookup), &'static str> {
        let name = &job.unit.name;
        let paths = self
            .observed
            .cache_paths
            .get(name)
            .ok_or("the unit declares no cache inputs")?;
        let store = self.store.as_ref().map_err(|why| *why)?;
        let sample = self.sample?;
        let exclude = self
            .exclude
            .as_ref()
            .ok_or("Git's ignore settings could not be verified")?;
        let launch = fast_gate_lint::run::cache_launch_paths(job.unit, ctx.root)
            .map_err(|_| "the unit's launch inputs could not be verified")?;
        let extra = paths
            .iter()
            .map(|path| ctx.root.join(path))
            .chain(launch.iter().cloned())
            .collect();
        let recipe = format!("{:?} {:?} {:?}", job.unit, job.limit, scope(job, paths));
        let target = target(name);
        let selector = store.selector(
            ctx.root,
            &self.repo.prefix,
            &target,
            [ENABLED, &recipe, exclude],
            self.environment.clone(),
        );
        let declared = Declared::start_with(
            self.loaded,
            name,
            &job.unit.cwd(ctx.root),
            Vec::new(),
            &self.environment,
            store.prior_inputs(ctx.root, &selector),
            extra,
        )
        .map_err(|_| "the declared native inputs could not be verified")?;
        let lookup = store.lookup_native(ctx.root, &target, &selector, sample, declared.inputs());
        let sampled = match lookup {
            Lookup::Sample((_, coverage)) => Some(coverage),
            _ => None,
        };
        Ok((
            Prepared {
                declared,
                target,
                selector,
                sampled,
                launch,
            },
            lookup,
        ))
    }

    fn stage(&mut self, prepared: Prepared, unit: &fast_gate_lint::Unit, result: &UnitResult) {
        if result.status() == Status::NotRun {
            return;
        }
        if !launch_matches(unit, &self.loaded.root, &prepared.launch) {
            return;
        }
        let Ok(inputs) = prepared.declared.finish(self.loaded, result.name()) else {
            return;
        };
        let clean = result.status() == Status::Passed && result.findings().is_empty();
        if prepared.sampled.is_some_and(|previous| {
            !clean || (previous.files, previous.checked) != (result.files(), result.checked())
        }) {
            self.batch.records.push(Pending::Disable {
                target: prepared.target,
                inputs,
            });
            return;
        }
        if !clean {
            return;
        }
        self.batch.records.push(Pending::Pass {
            target: prepared.target,
            selector: prepared.selector,
            origin: self.origin.clone(),
            inputs,
            coverage: Coverage {
                files: result.files(),
                checked: result.checked(),
            },
        });
    }
}

fn fresh(job: &Job<'_>, ctx: Ctx<'_>) -> Option<UnitResult> {
    run_jobs(std::slice::from_ref(job), ctx, ctx.threads).remove(0)
}

pub(super) fn elapsed(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
}

struct Prepared {
    declared: Declared,
    target: String,
    selector: String,
    sampled: Option<Coverage>,
    launch: Vec<PathBuf>,
}

fn launch_matches(unit: &fast_gate_lint::Unit, root: &Path, launch: &[PathBuf]) -> bool {
    fast_gate_lint::run::cache_launch_paths(unit, root).is_ok_and(|now| now == launch)
}

fn scope<'a>(
    job: &'a Job<'_>,
    inputs: &'a std::collections::BTreeSet<String>,
) -> Option<Vec<&'a str>> {
    match job.scope {
        Scope::Full => None,
        Scope::Changed(paths) => Some(paths.intersection(inputs).map(String::as_str).collect()),
    }
}

fn target(unit: &str) -> String {
    format!("native:{unit}")
}

fn exclude(git: &Path) -> Option<String> {
    let path = git.join("info/exclude");
    if fast_gate_observe::forbidden(&path) {
        return None;
    }
    let bytes = fast_gate_home::regular::read(&path, 4 * 1024 * 1024).ok()?;
    Some(bytes.map_or_else(
        || "missing".to_owned(),
        |data| format!("{:02x?}", Sha256::digest(data).as_slice()),
    ))
}

pub(super) fn open(
    home: &Home,
    project: &ProjectId,
    enabled: bool,
) -> Result<Results, &'static str> {
    if !enabled {
        return Err("reuse is bypassed or the checkout could not be locked exclusively");
    }
    Results::open(home, project).map_err(|_| "the results cache could not be opened")
}
