//! Answering a check of a whole program from its last pass, with the store, the second look and the
//! verification samples that a test target has. Only a run that found nothing at all leaves a
//! pass, because a person should read a warning again.

use crate::commands::native_check::probe::Observation;
use crate::commands::run::{cap_clear, refusal};
use fastgate_base::fs::claimed::Claimed as Folder;
use fastgate_cache::declared::Opens;
use fastgate_diag::Diagnostic;
use fastgate_diag::findings::{Status, UnitResult};
use fastgate_lint::run::{Basis, basis};
use fastgate_lint::{Job, Scope};
use fastgate_queue::Lease;
use fastgate_reuse::compiled::CompiledInputs;
use fastgate_run::language::{Languages, PassInputs};
use fastgate_run::verdict::TargetStatus;
use fastgate_run::verdict_cache::{self, Check, Checked, Clean, Notes};
use fastgate_store::{Area, Home, ProjectId};
use fastgate_workspace::check::Tool;
use fastgate_workspace::config::keys::target::CacheInputs;
use fastgate_workspace::config::{DEFAULT_TIMEOUT, Loaded, Reuse, Run, RunKind};
use fastgate_workspace::git::Repo;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub(in crate::commands::native_check) type Scoped<'a> = (&'a Lease, &'a Home, &'a ProjectId);

/// A check always runs in full.
static NARROWED: BTreeMap<String, Run> = BTreeMap::new();

/// What the decisions of one command read: the config, with a run for each check that may keep a
/// pass.
pub(super) struct Ground<'a> {
    loaded: Loaded,
    checks: BTreeMap<String, Check>,
    /// Those of `checks` that are a build, whose passes need what the build says it read.
    builds: BTreeSet<String>,
    environment: BTreeMap<String, String>,
    languages: Languages<'a>,
    dir: Folder,
    scope: Scoped<'a>,
    began: Option<(i64, i64)>,
    /// The ignore rules that all worktrees share. ty reads them in a linked worktree too.
    exclude: PathBuf,
    /// The checkout the command opened.
    repo: Repo,
}

/// The checks that stored passes answered, and what decides the passes of the others.
pub(super) struct Answers<'g> {
    pub units: Vec<UnitResult>,
    verdicts: verdict_cache::Run<'g>,
}

/// What became of each pass, what a person must know of it, and which checks left a new one.
#[derive(Default)]
pub(super) struct Settled {
    pub notes: Notes,
    pub warnings: Vec<Diagnostic>,
    pub stored: BTreeSet<String>,
}

/// Whether the store still answers each of the checks `names` from the files as they are now. It
/// holds what a build read beyond the project's own files, which no look at the project shows. A
/// pass that no longer stands is deleted.
pub(in crate::commands::native_check) fn stand(
    loaded: &Loaded,
    jobs: &[Job<'_>],
    observed: &Observation,
    scope: Scoped<'_>,
    repo: &Repo,
    names: &BTreeSet<String>,
) -> bool {
    if names.is_empty() {
        return true;
    }
    let mut jobs = jobs.to_vec();
    jobs.retain(|job| names.contains(&job.unit.name));
    let Some(ground) = Ground::of(loaded, &jobs, observed, scope, repo) else {
        return false;
    };
    let asked = ground.checks.keys();
    let asked = asked.map(|name| (name.clone(), ground.environment.clone(), Vec::new()));
    ground.checks.len() == names.len()
        && ground
            .verdicts()
            .is_some_and(|verdicts| verdicts.moved(asked.collect(), ground.began).is_empty())
}

impl<'a> Ground<'a> {
    /// `None` when no check of `jobs` may keep a pass, or when nothing can be looked up.
    pub(super) fn of(
        loaded: &Loaded,
        jobs: &[Job<'_>],
        observed: &Observation,
        scope: Scoped<'a>,
        repo: &Repo,
    ) -> Option<Self> {
        match loaded.config.reuse {
            Reuse::Nothing => None,
            _ => Self::over(loaded, jobs, observed, scope, repo),
        }
    }

    fn over(
        loaded: &Loaded,
        jobs: &[Job<'_>],
        observed: &Observation,
        scope: Scoped<'a>,
        repo: &Repo,
    ) -> Option<Self> {
        let began = SystemTime::now().duration_since(UNIX_EPOCH).ok()?;
        let mut ground = Self {
            loaded: loaded.clone(),
            checks: BTreeMap::new(),
            builds: BTreeSet::new(),
            environment: environment()?,
            languages: Languages::new(),
            dir: Folder::open_private(&scope.1.project_dir(Area::Logs, scope.2).ok()?.0).ok()?,
            scope,
            began: Some((
                began.as_secs().try_into().ok()?,
                began.subsec_nanos().into(),
            )),
            exclude: repo.common_dir().ok()?.join("info/exclude"),
            repo: repo.clone(),
        };
        for job in jobs.iter().filter(|job| matches!(job.scope, Scope::Full)) {
            ground.add(job, observed);
        }
        (!ground.checks.is_empty()).then_some(ground)
    }

    /// Deletes the pass of each check in `failed` that failed although nobody looked for its pass. The
    /// next command would be answered from it. A clean run opens nothing.
    pub(super) fn failed(
        loaded: &Loaded,
        jobs: &[Job<'_>],
        observed: &Observation,
        scope: Scoped<'a>,
        repo: &Repo,
        failed: &BTreeSet<&str>,
    ) {
        let mut units: Vec<_> = jobs.iter().map(|job| job.unit.clone()).collect();
        units.retain(|unit| failed.contains(unit.name.as_str()));
        // A unit that keeps state has a pass checked with it and one checked without, and the
        // failure may come from either.
        for incremental in [false, true] {
            units.retain(|unit| !incremental || unit.tool.keeps_state());
            if units.is_empty() {
                return;
            }
            for unit in &mut units {
                unit.incremental = incremental;
            }
            let jobs = units.iter().map(|unit| Job {
                unit,
                scope: Scope::Full,
                limit: DEFAULT_TIMEOUT,
            });
            let ground = Self::over(loaded, &jobs.collect::<Vec<_>>(), observed, scope, repo);
            let Some(ground) = ground else { continue };
            if let Some(verdicts) = ground.verdicts() {
                let names = ground.checks.keys().cloned();
                let asked = names.map(|name| (name, ground.environment.clone(), Vec::new()));
                verdicts.failed(asked.collect());
            }
        }
    }

    fn add(&mut self, job: &Job<'_>, observed: &Observation) {
        let name = &job.unit.name;
        let definition = self.loaded.project.target.get(name);
        if definition.is_some_and(|unit| unit.value.cache_inputs == CacheInputs::Never) {
            return;
        }
        let root = &self.loaded.root;
        let configs = observed.baseline().configs.get(name);
        let basis = configs.and_then(|configs| basis(job.unit, root, configs));
        if let Some(mut basis) = basis {
            if job.unit.tool == Tool::Ty {
                // Its absence counts too, so one that appears while ty checks keeps no pass.
                basis.files.push(self.exclude.clone());
            }
            let own_files = basis.reads.own_files.then(|| {
                let prefix = Path::new(&self.repo.prefix);
                let files = observed.baseline().units.get(name).into_iter().flatten();
                let files = files.map(|file| prefix.join(file));
                let endings = std::mem::take(&mut basis.reads.endings);
                let counts = |file: &PathBuf| {
                    let ending = file.extension().and_then(|ending| ending.to_str());
                    endings.is_empty() || ending.is_some_and(|ending| endings.contains(&ending))
                };
                files.filter(counts).collect()
            });
            if basis.reads.builds {
                self.builds.insert(name.clone());
            }
            let (run, check) = keyed(basis, job.unit.cwd(root), own_files);
            self.loaded.config.runs.insert(name.clone(), run);
            self.checks.insert(name.clone(), check);
        }
    }

    fn verdicts(&self) -> Option<verdict_cache::Run<'_>> {
        let (lease, home, project) = self.scope;
        let scope = verdict_cache::Scope {
            loaded: &self.loaded,
            home,
            project,
            run_id: lease.run().as_str(),
            dir: &self.dir,
            languages: &self.languages,
            shadow: false,
            scoped: &NARROWED,
            repo: self.repo.clone(),
        };
        let reload = Box::new(|| Some(self.loaded.options.clone()));
        Some(verdict_cache::Run::new(scope, reload)?.with_checks(self.checks.clone()))
    }

    /// Looks every check up.
    pub(super) fn look(&self) -> Option<Answers<'_>> {
        let mut verdicts = self.verdicts()?;
        verdicts.draw_test_samples();
        let asked = self.checks.keys();
        let asked: Vec<_> = asked
            .map(|name| (name.clone(), self.environment.clone()))
            .collect();
        let decided = verdicts.decide_all(&asked);
        let mut units = Vec::new();
        for (name, (pass, _)) in &decided.reused {
            match verdict_cache::covered(&decided.cases[name]) {
                Some(covered) => {
                    let unit = &self.loaded.config.checks[name].unit;
                    let result = UnitResult::new(name, unit.tool.name());
                    let mut result = result.from_pass(&pass.origin, covered);
                    result.version = Some(unit.version.clone());
                    units.push(result);
                }
                None => verdicts.forget(name),
            }
        }
        Some(Answers { units, verdicts })
    }

    /// Takes back each answer whose files moved while the other checks ran.
    pub(super) fn look_again(&self, units: &mut [UnitResult]) {
        let names = units.iter().map(|unit| unit.name().to_owned());
        let asked = names.map(|name| (name, self.environment.clone(), Vec::new()));
        let asked = asked.collect();
        let moved = self
            .verdicts()
            .map(|verdicts| verdicts.moved(asked, self.began));
        for unit in units {
            let unknown = Default::default();
            let moved = match &moved {
                Some(moved) => moved.get(unit.name()),
                None => Some(&unknown),
            };
            if let Some(moved) = moved {
                let why = refusal(unit.name(), moved);
                *unit = UnitResult::new(unit.name(), unit.tool()).not_run(why);
            }
        }
    }

    /// Stores the pass of each check in `ran` that found nothing.
    /// Settles the answers by what each check that `ran` proved, by its name.
    pub(super) fn settle(
        &self,
        answers: Option<Answers<'_>>,
        ran: Vec<(String, Checked)>,
    ) -> Settled {
        let Some(Answers { verdicts, .. }) = answers else {
            return Settled::default();
        };
        let ran = ran.into_iter();
        let ran = ran.filter(|(name, _)| self.checks.contains_key(name));
        let ran = ran.map(|(name, mut checked)| {
            let builds = self.builds.contains(&name);
            if let Some(clean) = checked.clean.as_mut().filter(|_| builds) {
                clean.built.get_or_insert_with(|| CompiledInputs {
                    refusal: Some("the build did not say what it read".into()),
                    ..CompiledInputs::default()
                });
            }
            (name, checked)
        });
        let finished = verdicts.finish_checks(ran.collect(), cap_clear(self.scope.0));
        Settled {
            notes: finished.notes,
            warnings: finished.wrong,
            stored: finished.stored,
        }
    }
}

/// Every variable a tool can see. `None` when one is not text, so nothing can be keyed.
fn environment() -> Option<BTreeMap<String, String>> {
    let text = |(name, value): (std::ffi::OsString, std::ffi::OsString)| {
        Some((name.into_string().ok()?, value.into_string().ok()?))
    };
    std::env::vars_os().map(text).collect()
}

/// The run that stands for a check in the config, and what its key holds beside that.
fn keyed(basis: Basis, cwd: PathBuf, own_files: Option<HashSet<PathBuf>>) -> (Run, Check) {
    let Basis {
        words,
        files,
        reads,
        python,
    } = basis;
    let kind = RunKind::Command {
        argv: words,
        junit: false,
        threads: None,
    };
    let run = Run {
        kind,
        cwd: Some(cwd),
        wrap: Vec::new(),
        env: BTreeMap::new(),
        budget: None,
        needs: Vec::new(),
        timeout: DEFAULT_TIMEOUT,
        settings: Default::default(),
        strict_profile_packages: BTreeMap::new(),
        explicit_profile_debug: false,
        rust_manifests: Vec::new(),
        skips: Vec::new(),
        database: None,
        resources: Vec::new(),
        connections_per_case: None,
    };
    let check = Check {
        inputs: PassInputs {
            files,
            python,
            ..PassInputs::default()
        },
        opens: Opens {
            endings: reads.endings,
            names: reads.names,
            node: reads.node,
            python: reads.python,
            within: own_files,
        },
    };
    (run, check)
}

/// What a fresh check proved. One with a finding of any level proves no pass.
pub(super) fn checked(unit: &UnitResult) -> Checked {
    let quiet = unit.findings().is_empty() && unit.problems().is_empty();
    let status = match unit.status() {
        Status::NotRun => TargetStatus::NotRun,
        Status::Passed if quiet => TargetStatus::Passed,
        Status::Passed | Status::Failed => TargetStatus::Failed,
    };
    let clean = (status == TargetStatus::Passed).then(|| Clean {
        covered: unit.covered_paths().clone(),
        read: unit.input_witness().clone(),
        built: None,
    });
    Checked { status, clean }
}
