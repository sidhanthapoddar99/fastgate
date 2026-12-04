//! A declared typecheck receipt shares selection and fingerprinting with the other units.

mod note;
mod preflight;
mod settle;
pub(super) mod wire;
pub(super) use note::Note;
use preflight::Launches;
pub(super) use settle::finish;

use super::{pick::Pick, probe::Observation};
use crate::commands::run::ordinary_cache::{ambient_environment, sample_rate};
use crate::runview::cache::Decision;
use fastgate_cache::{
    declared::{CheckInputs, CheckStamps},
    ordinary::{Coverage, Lookup, ResetToken, Results},
};
use fastgate_config::Loaded;
use fastgate_git::Repo;
use fastgate_home::{Home, ProjectId};
use fastgate_lint::{
    Ctx, Job, Scope, Status, Tool, Unit, UnitResult,
    run::{CacheLaunch, RECORDED_CLIPPY_INCREMENTAL, RuntimeCheck},
    run_jobs,
};
use fastgate_observe::ordinary::InputStamp;
use fastgate_run::process::redact::Redactor;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::ffi::OsString;
use std::path::Path;
use std::time::{Duration, Instant};

type NativeLookup = Lookup<(String, Coverage)>;
const ENABLED: &str = "native-typecheck-cache-v3";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Access {
    Disabled,
    Ordinary,
    Shadow,
    Tree,
    Landing,
    TreeProbe,
}

impl Access {
    pub(super) fn binding(self) -> Option<&'static str> {
        match self {
            Self::Disabled => None,
            Self::Ordinary => Some(ENABLED),
            Self::Shadow => Some("native-tree-shadow-v1"),
            Self::Tree => Some("native-tree-on-v1"),
            Self::Landing => Some("native-tree-landing-v1"),
            Self::TreeProbe => Some("native-tree-probe-v1"),
        }
    }

    pub(super) fn looks_up_tree(self) -> bool {
        matches!(self, Self::Tree | Self::Landing | Self::TreeProbe)
    }

    pub(super) fn is_enabled(self) -> bool {
        self != Self::Disabled
    }
}

pub(super) fn declared(loaded: &Loaded, unit: &str) -> bool {
    loaded.project.target[unit].value.cache_inputs.is_some()
        && (loaded.compiled.model().targets[unit].rung == fastgate_select::Rung::Typecheck
            || matches!(
                loaded.config.checks[unit].unit.tool,
                Tool::Clippy | Tool::Rustfmt
            ))
}

fn matching_clippy<'a>(loaded: &'a Loaded, name: &str) -> impl Iterator<Item = &'a str> {
    let unit = &loaded.config.checks[name].unit;
    loaded
        .config
        .checks
        .iter()
        .filter(move |(name, check)| {
            unit.tool == Tool::Clippy && declared(loaded, name) && unit.same_invocation(&check.unit)
        })
        .map(|(name, _)| name.as_str())
}

fn cache_name<'a>(loaded: &'a Loaded, name: &'a str) -> &'a str {
    matching_clippy(loaded, name)
        .find(|alias| loaded.compiled.model().targets[*alias].rung == fastgate_select::Rung::Lint)
        .unwrap_or(name)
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
    loaded: &'a Loaded,
    observed: &'a Observation,
    prefix: &'a str,
    origin: String,
    kind: super::Kind,
    prepared: Result<Preparation, String>,
    launches: Launches,
    reuse: Reuse,
    redactor: Redactor,
    validation: Duration,
    pub batch: Batch,
    pub landing_sample_disagreement: bool,
}

struct Preparation {
    store: Results,
    inputs: CheckInputs,
    stamps: CheckStamps,
    environment: Vec<(OsString, OsString)>,
}

impl<'a> Cache<'a> {
    pub(super) fn new(
        loaded: &'a Loaded,
        observed: &'a Observation,
        repo: &'a Repo,
        (pick, jobs): (&Pick, &[Job<'_>]),
        scope: (&Home, &ProjectId),
        reuse: Reuse,
        origin: String,
    ) -> Self {
        let (home, project) = scope;
        let (reuse, launches) = preflight::check(loaded, observed, jobs, reuse);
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
            loaded,
            observed,
            prefix: &repo.prefix,
            origin,
            kind: pick.kind,
            prepared,
            launches,
            reuse,
            redactor: fastgate_run::session::run_redactor(&loaded.config, None),
            batch: Batch::default(),
            landing_sample_disagreement: false,
            validation: Duration::ZERO,
        }
    }

    pub(super) fn run(&mut self, job: &Job<'_>, ctx: Ctx<'_>) -> (Option<UnitResult>, bool) {
        self.validation = Duration::ZERO;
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
        let start = Instant::now();
        let lookup = self.prepare(job, ctx);
        self.validation = start.elapsed();
        let (prepared, decision, why) = match lookup {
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
                control: fastgate_lint::Control {
                    recording: None,
                    ..ctx.control
                },
                ..ctx
            },
        ) {
            Ok(version) => {
                self.batch.records.push(Pending::Hit(prepared.proof));
                self.note(
                    unit,
                    Decision::Hit,
                    if unit.tool == Tool::Clippy {
                        format!("reused Clippy pass from {origin}")
                    } else {
                        format!("reused declared pass from {origin}")
                    },
                );
                (
                    UnitResult::from_counted_pass(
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

    fn prepare(&self, job: &Job<'_>, ctx: Ctx<'_>) -> Result<(Prepared, NativeLookup), String> {
        let name = &job.unit.name;
        let watch = self
            .observed
            .cache_paths
            .get(name)
            .ok_or("the unit has no declared results cache")?;
        let prepared = self.prepared.as_ref().map_err(Clone::clone)?;
        let ignore = self
            .observed
            .ignores
            .as_ref()
            .ok_or("Git's ignore settings could not be verified")?;
        let cache_name = cache_name(self.loaded, name);
        let target = target(cache_name);
        let canonical = &self.loaded.config.checks[cache_name];
        let recipe = recipe(job, canonical)?;
        let selector = prepared.store.selector(
            ctx.root,
            self.prefix,
            &target,
            [ENABLED, &recipe, ignore],
            check_environment(
                &prepared.environment,
                job.unit.tool,
                ctx.control.recording.is_some(),
            ),
        );
        let launch = self
            .launches
            .get(name)
            .ok_or("the unit's cache launch was not verified")?
            .clone()?;
        let paths = prepared
            .inputs
            .paths(cache_name)
            .chain(
                matching_clippy(self.loaded, name).flat_map(|alias| prepared.inputs.paths(alias)),
            )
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
                selector: prepared.selector,
                origin: if self.loaded.config.checks[&prepared.proof.unit].unit.tool == Tool::Clippy
                {
                    format!("{} run {}", self.kind.name(), self.origin)
                } else {
                    self.origin.clone()
                },
                proof: prepared.proof,
                coverage,
            });
        }
    }
}

fn check_environment(
    inherited: &[(OsString, OsString)],
    tool: Tool,
    recorded: bool,
) -> Vec<(OsString, OsString)> {
    let mut environment = inherited.to_vec();
    if tool == Tool::Clippy && recorded {
        let (key, value) = RECORDED_CLIPPY_INCREMENTAL;
        environment.retain(|(name, _)| name != key);
        environment.push((key.into(), value.into()));
    }
    environment
}

fn recipe(job: &Job<'_>, canonical: &fastgate_config::Check) -> Result<String, String> {
    let mut recipe = format!("{:?} {:?}", canonical.unit, canonical.timeout);
    if matches!(job.unit.tool, Tool::Clippy | Tool::Rustfmt) {
        recipe.push_str(" package scope and Rust configuration watch");
    }
    if let Scope::Changed(paths) = job.scope {
        if job.unit.tool != Tool::Rustfmt {
            return Err("only whole typechecks can reuse a pass".into());
        }
        let paths =
            serde_json::to_vec(paths).map_err(|_| "the formatter operands could not be sealed")?;
        recipe.push_str(&format!(
            " changed paths {:02x?}",
            Sha256::digest(paths).as_slice()
        ));
    }
    Ok(recipe)
}

pub(super) fn fresh(job: &Job<'_>, ctx: Ctx<'_>) -> Option<UnitResult> {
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
    fn only_recorded_clippy_keys_the_forced_incremental_value() {
        let inherited = [("CARGO_INCREMENTAL".into(), "1".into())];
        let disabled = [("CARGO_INCREMENTAL".into(), "0".into())];
        assert_eq!(check_environment(&inherited, Tool::Clippy, true), disabled);
        assert_eq!(
            check_environment(&inherited, Tool::Clippy, false),
            inherited
        );
        assert_eq!(
            check_environment(&inherited, Tool::Rustfmt, true),
            inherited
        );
        assert_eq!(check_environment(&[], Tool::Clippy, true), disabled);
    }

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
