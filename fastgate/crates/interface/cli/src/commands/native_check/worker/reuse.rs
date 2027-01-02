//! Answering a check from its last pass, with the store, the second look and the verification
//! samples that a test target has. One of the changed files alone has a pass of its own, which
//! answers only for the same files, and the pass of the whole unit answers it too. Only a run that
//! found nothing at all leaves a pass, because a person should read a warning again.

use crate::commands::native_check::probe::Observation;
use crate::commands::open_ends::OpenEnds;
use crate::commands::run::{Stands, cap_clear, refusal};
use crate::frame::events::worker::Tells;
use fastgate_base::RunId;
use fastgate_base::env::{LAUNCHER_STRIPPED_NAMES, fold_name};
use fastgate_base::fs::claimed::Claimed as Folder;
use fastgate_base::search_path;
use fastgate_cache::declared::Opens;
use fastgate_diag::Diagnostic;
use fastgate_diag::codes::lint::TOOL_MISSING;
use fastgate_diag::findings::{Status, UnitResult};
use fastgate_lint::inputs::snapshot::Snapshot;
use fastgate_lint::run::{Basis, Unseen, basis};
use fastgate_lint::{Job, Scope};
use fastgate_queue::Lease;
use fastgate_reuse::compiled::CompiledInputs;
use fastgate_run::language::{Languages, PassInputs};
use fastgate_run::verdict::TargetStatus;
use fastgate_run::verdict_cache::{self, Check, Checked, Coverage, Notes};
use fastgate_store::{Area, Home, ProjectId};
use fastgate_workspace::config::keys::target::CacheInputs;
use fastgate_workspace::config::{DEFAULT_TIMEOUT, Loaded, Reuse, Run, RunKind};
use fastgate_workspace::git::Repo;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Where a check looks up its passes and keeps them.
#[derive(Clone, Copy)]
pub(in crate::commands) struct Scoped<'a> {
    pub run: &'a RunId,
    /// This command, of which the lease of `run` can hold several.
    pub command: &'a RunId,
    /// The grant the check runs its tools under. Without one it can only answer from stored passes.
    pub lease: Option<&'a Lease>,
    /// The queue's limits, where the grant may grow while units run.
    pub limits: Option<fastgate_schedule::Limits>,
    pub home: &'a Home,
    pub project: &'a ProjectId,
    /// The units that an earlier look drew for a verification sample: each runs fresh.
    pub drawn: &'a BTreeSet<String>,
    /// The way to the view of the run that shows the units, when somebody reads it.
    pub tells: Option<Tells<'a>>,
}

impl<'a> Scoped<'a> {
    pub(in crate::commands) fn open_ends(self) -> OpenEnds<'a> {
        OpenEnds {
            home: self.home,
            project: self.project,
            lease: self.run.as_str(),
            run: self.command.as_str(),
        }
    }
}

/// No check is a Rust target that the run narrows.
static NARROWED: BTreeMap<String, Run> = BTreeMap::new();

/// What the decisions of one command read: the config, with a run for each check that may keep a
/// pass.
pub(super) struct Ground<'a> {
    loaded: Loaded,
    checks: BTreeMap<String, Check>,
    /// Those of `checks` that are a build, whose passes need what the build says it read.
    builds: BTreeSet<String>,
    /// The checks that keep no pass, because fastgate never opens a program they start.
    unseen: BTreeMap<String, Unseen>,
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
    /// The checks that a stored pass matches and that were drawn to run all the same.
    pub sampled: BTreeSet<String>,
    verdicts: verdict_cache::Run<'g>,
}

/// What became of each pass, what a person must know of it, and which checks left a new one.
#[derive(Default)]
pub(super) struct Settled {
    pub notes: Notes,
    pub warnings: Vec<Diagnostic>,
    pub stored: BTreeSet<String>,
}

/// Fails unless the store still answers each of the checks `names` from the files as they are now,
/// and says what moved. The store holds what a build read beyond the project's own files, which no
/// look at the project shows. A pass that no longer stands is deleted.
pub(in crate::commands::native_check) fn stand(
    loaded: &Loaded,
    jobs: &[Job<'_>],
    observed: &Observation,
    scope: Scoped<'_>,
    repo: &Repo,
    names: &BTreeSet<String>,
) -> Result<(), String> {
    if names.is_empty() {
        return Ok(());
    }
    let mut jobs = jobs.to_vec();
    jobs.retain(|job| names.contains(&job.unit.name));
    let Some(ground) = Ground::of(loaded, &jobs, observed, scope, repo) else {
        return Err("no stored pass could be looked up again".to_owned());
    };
    if let Some(name) = names.iter().find(|name| !ground.checks.contains_key(*name)) {
        return Err(format!("the pass of `{name}` can no longer be looked up"));
    }
    let asked = ground.checks.keys();
    let asked = asked.map(|name| (name.clone(), ground.environment.clone()));
    let Some(verdicts) = ground.verdicts() else {
        return Err("the stored passes could not be opened again".to_owned());
    };
    let moved = verdicts.moved(asked.collect(), ground.began);
    moved.first_key_value().map_or(Ok(()), |(name, moved)| {
        Err(match &moved.path {
            Some(path) => format!("`{path}`, which `{name}` read"),
            None => format!("the pass of `{name}` no longer matches, and no changed file is known"),
        })
    })
}

impl Answers<'_> {
    /// Remembers that the check `name` starts now, so a stored pass that it was drawn to check
    /// answers no more, whatever becomes of this command. `false` when nobody looked it up.
    pub(super) fn start(&mut self, name: &str) -> bool {
        self.verdicts.mark(name, verdict_cache::Mark::Start)
    }

    /// Remembers the end of every check that started, of which the checks `red` did not end clean, and
    /// gives those of `red` that nobody looked up. Nobody was told of a red one before.
    pub(super) fn ended<'n>(&mut self, red: &BTreeSet<&'n str>) -> BTreeSet<&'n str> {
        red.iter()
            .copied()
            .filter(|name| !self.verdicts.mark_red(name))
            .collect()
    }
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
            _ => Self::over(loaded, jobs, observed, scope, repo)
                .filter(|ground| !(ground.checks.is_empty() && ground.unseen.is_empty())),
        }
    }

    /// The ground of those of `jobs` that something can key, which may be none.
    fn over(
        loaded: &Loaded,
        jobs: &[Job<'_>],
        observed: &Observation,
        scope: Scoped<'a>,
        repo: &Repo,
    ) -> Option<Self> {
        let began = SystemTime::now().duration_since(UNIX_EPOCH).ok()?;
        let stands = scope.lease.map_or(Stands::Outside, |_| Stands::Inside);
        let environment = environment(loaded, stands);
        let keyable = environment.is_some();
        let mut ground = Self {
            loaded: loaded.clone(),
            checks: BTreeMap::new(),
            builds: BTreeSet::new(),
            unseen: BTreeMap::new(),
            environment: environment.unwrap_or_default(),
            languages: Languages::new()
                .under(scope.lease.map(|lease| lease.run().as_str().to_owned())),
            dir: Folder::open_private(&scope.home.project_dir(Area::Logs, scope.project).ok()?.0)
                .ok()?,
            scope,
            began: Some((
                began.as_secs().try_into().ok()?,
                began.subsec_nanos().into(),
            )),
            exclude: repo.common_dir().ok()?.join("info/exclude"),
            repo: repo.clone(),
        };
        for job in jobs {
            if let Some(basis) = ground.basis(job, observed).filter(|_| keyable) {
                ground.add(job, observed, basis);
            }
        }
        Some(ground)
    }

    /// Withdraw quiet passes over the files as they stand now, for checks
    /// nobody looked up. Only failures need a fallback if the key is lost.
    /// The flag says whether all failures have been dealt with.
    pub(super) fn withdraw(
        loaded: &Loaded,
        jobs: &[Job<'_>],
        observed: &Observation,
        scope: Scoped<'a>,
        repo: &Repo,
        (failed, findings, since): (&BTreeSet<&str>, &BTreeSet<&str>, SystemTime),
    ) -> (Vec<Diagnostic>, bool) {
        if failed.is_empty() && findings.is_empty() {
            return (Vec::new(), true);
        }
        let units = jobs.iter().map(|job| job.unit);
        let units = units.filter(|unit| {
            let name = unit.name.as_str();
            failed.contains(name) || findings.contains(name)
        });
        let units = units.filter(|unit| fastgate_lint::tools::keeps_pass(unit.tool));
        let whole = units.map(|unit| Job {
            unit,
            scope: Scope::Full,
            limit: DEFAULT_TIMEOUT,
        });
        let whole: Vec<_> = whole.collect();
        if whole.is_empty() {
            return (Vec::new(), true);
        }
        let ground = Self::over(loaded, &whole, observed, scope, repo);
        let result = ground.and_then(|g| g.withdraw_passes(&whole, observed, since, findings));
        result.unwrap_or_else(|| {
            let warning = Diagnostic::warning(
                &fastgate_diag::codes::run::PASS_NOT_WITHDRAWN,
                "could not open the store to withdraw older passes",
            );
            (vec![warning], failed.is_empty())
        })
    }

    fn withdraw_passes(
        &self,
        whole: &[Job<'_>],
        observed: &Observation,
        since: SystemTime,
        findings: &BTreeSet<&str>,
    ) -> Option<(Vec<Diagnostic>, bool)> {
        let mut verdicts = self.verdicts()?;
        // The key holds the configs as they are now, and leaves out one that is gone. One that Git
        // ignores, or that lies outside the checkout, can go or come with its whole folder and
        // keep its times, so each must still be the file that stood when the checks began. So
        // must the ignore rules that all worktrees share, which lie outside a linked one.
        let before = observed.baseline();
        let exclude = self.exclude.display().to_string();
        let loses = |name: &str| {
            let configs = before.configs.get(name).into_iter().flatten();
            let now = Snapshot::take(&self.loaded.root, configs.chain([&exclude]));
            now.map_or(true, |now| {
                !now.changed_since(&before.identities).is_empty()
            })
        };
        let names = whole.iter().map(|job| job.unit.name.clone());
        let (keyed, unkeyed): (Vec<_>, _) =
            names.partition(|name| self.checks.contains_key(name) && !loses(name));
        let asked = keyed.into_iter();
        let asked: Vec<_> = asked.map(|name| (name, self.environment.clone())).collect();
        let unkeyed = BTreeSet::from_iter(unkeyed);
        let ended = verdicts.withdraw(&asked, &unkeyed, Some(since), findings);
        Some((verdicts.said(), ended))
    }

    /// What a pass of `job` rests on, when it may keep one.
    fn basis(&mut self, job: &Job<'_>, observed: &Observation) -> Option<Basis> {
        let name = &job.unit.name;
        let definition = self.loaded.project.target.get(name);
        if definition.is_some_and(|unit| unit.value.cache_inputs == CacheInputs::Never) {
            return None;
        }
        let configs = observed.baseline().configs.get(name)?;
        match basis(job.unit, &self.loaded.root, configs) {
            Ok(basis) => basis,
            Err(unseen) => {
                self.unseen.insert(name.clone(), unseen);
                None
            }
        }
    }

    /// One warning for each folder that costs checks their passes.
    pub(super) fn warnings(&self) -> impl Iterator<Item = Diagnostic> {
        let mut folders = BTreeMap::<&Path, (BTreeSet<String>, BTreeSet<String>)>::new();
        for (unit, Unseen { folder, program }) in &self.unseen {
            let (units, programs) = folders.entry(folder).or_default();
            units.insert(format!("`{unit}`"));
            programs.extend(program.as_ref().map(|program| format!("`{program}`")));
        }
        let joined = |names: BTreeSet<String>| names.into_iter().collect::<Vec<_>>().join(", ");
        folders.into_iter().map(move |(folder, (units, programs))| {
            let programs = match programs.is_empty() {
                true => "programs".to_owned(),
                false => joined(programs),
            };
            let units = joined(units);
            let what = format!(
                "{units}: no pass is kept, so each run checks again. {programs} started from `{}`, and {}. {}",
                folder.display(),
                search_path::never_opened(folder),
                search_path::RENAME,
            );
            Diagnostic::warning(&TOOL_MISSING, what).about(units.replace('`', ""))
        })
    }

    fn add(&mut self, job: &Job<'_>, observed: &Observation, mut basis: Basis) {
        let name = &job.unit.name;
        let root = &self.loaded.root;
        if basis.reads.git_ignores {
            // Its absence counts too, so one that appears during the check keeps no pass.
            basis.files.push(self.exclude.clone());
        }
        // Git may not list one of these, and then nothing else holds what it says.
        let made = observed.made_for(name);
        basis.files.extend(made.map(|file| root.join(file)));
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
        // The names alone: what each file holds is in the key as for the whole unit.
        let over = match job.scope {
            Scope::Full => None,
            Scope::Changed(files) => Some(files.clone()),
        };
        let (run, check) = keyed(basis, job.unit.cwd(root), own_files, over);
        self.loaded.config.runs.insert(name.clone(), run);
        self.checks.insert(name.clone(), check);
    }

    fn verdicts(&self) -> Option<verdict_cache::Run<'_>> {
        let scope = verdict_cache::Scope {
            loaded: &self.loaded,
            home: self.scope.home,
            project: self.scope.project,
            run_id: self.scope.run.as_str(),
            dir: &self.dir,
            languages: &self.languages,
            scoped: &NARROWED,
            filters: Default::default(),
            repo: self.repo.clone(),
        };
        let reload = Box::new(|| Some(self.loaded.options.clone()));
        Some(verdict_cache::Run::new(scope, reload)?.with_checks(self.checks.clone()))
    }

    /// Whether each of `jobs` may be answered from a stored pass.
    pub(super) fn holds_all(&self, jobs: &[Job<'_>]) -> bool {
        jobs.iter()
            .all(|job| self.checks.contains_key(&job.unit.name))
    }

    /// Looks every check up. Those the scope says were drawn run fresh although a pass matches: an earlier look of
    /// this command drew them for a verification sample, so this one draws none.
    pub(super) fn look(&self) -> Option<Answers<'_>> {
        let mut verdicts = self.verdicts()?;
        let own = self
            .scope
            .drawn
            .iter()
            .filter(|name| self.checks.contains_key(*name));
        let own: BTreeSet<_> = own.cloned().collect();
        if !own.is_empty() {
            verdicts.sample(&own);
        }
        verdicts.draw_test_samples();
        let asked = self.checks.keys();
        let asked: Vec<_> = asked
            .map(|name| (name.clone(), self.environment.clone()))
            .collect();
        let decided = verdicts.decide_all(&asked);
        let mut units = Vec::new();
        for (name, (pass, _)) in &decided.reused {
            match verdict_cache::checked_files(&decided.cases[name]) {
                Some(files) => {
                    let unit = &self.loaded.config.checks[name].unit;
                    let result = UnitResult::new(name, unit.tool.name());
                    let mut result = result.from_pass(
                        &pass.origin,
                        files.covered,
                        files.left_out,
                        files.unknown,
                    );
                    result.version = Some(unit.version.clone()).filter(|pin| !pin.is_empty());
                    units.push(result);
                }
                None => verdicts.forget(name),
            }
        }
        Some(Answers {
            units,
            sampled: decided.sampled,
            verdicts,
        })
    }

    /// Takes back each answer whose files moved while the other checks ran.
    pub(super) fn look_again(&self, units: &mut [UnitResult]) {
        let names = units.iter().map(|unit| unit.name().to_owned());
        let asked = names.map(|name| (name, self.environment.clone()));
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
            if let Some(over) = checked.coverage.as_mut().filter(|_| builds) {
                over.built.get_or_insert_with(|| CompiledInputs {
                    refusal: Some("the build did not say what it read".into()),
                    ..CompiledInputs::default()
                });
            }
            (name, checked)
        });
        // Without a grant nothing ran, so no cap can have touched it.
        let cap = self.scope.lease.map_or(Ok(()), cap_clear);
        let finished = verdicts.finish_checks(ran.collect(), cap);
        Settled {
            notes: finished.notes,
            warnings: finished.wrong,
            stored: finished.stored,
        }
    }
}

pub(super) fn strict(loaded: &Loaded) -> fastgate_diag::Result<Option<BTreeMap<String, String>>> {
    if !loaded.config.strict_env {
        return Ok(None);
    }
    crate::languages::known(|languages| {
        fastgate_run::session::strict_check_environment(languages, &loaded.root, &loaded.config)
    })
    .map(Some)
}

/// Every variable a tool can see. `None` when one is not text, so nothing can be keyed. No tool
/// sees what the caller's shell or systemd set for one process. The search path is the one the
/// tools of the project at `root` get.
fn environment(loaded: &Loaded, stands: Stands) -> Option<BTreeMap<String, String>> {
    let (root, config) = (&loaded.root, &loaded.config);
    // Every native invocation supplies its own colour switches.
    let unseen = |name: &str| {
        matches!(name, "NO_COLOR" | "FORCE_COLOR")
            || LAUNCHER_STRIPPED_NAMES.contains(&name)
            || stands.hides(name)
    };
    if let Some(mut kept) = strict(loaded).ok()? {
        kept.retain(|name, _| !unseen(name));
        return Some(kept);
    }
    let filtered = fastgate_workspace::config::session_environment::Filtered::of(
        &config.pass_env,
        &config.strip_session_env,
    );
    let mut all = BTreeMap::new();
    for (raw_name, value) in std::env::vars_os() {
        if filtered.gone.iter().any(|gone| gone == &raw_name) {
            continue;
        }
        let name = fold_name(raw_name.into_string().ok()?);
        if unseen(&name) {
            continue;
        }
        all.insert(name, value.into_string().ok()?);
    }
    if let Some(want) = filtered.locale {
        all.insert("LC_ALL".into(), want.into());
    }
    if let Some(search) = fastgate_base::search_path::own(root).ok()? {
        all.insert("PATH".into(), search.into_string().ok()?);
    }
    Some(all)
}

/// The run that stands for a check in the config, and what its key holds beside that.
fn keyed(
    basis: Basis,
    cwd: PathBuf,
    own_files: Option<HashSet<PathBuf>>,
    over: Option<BTreeSet<String>>,
) -> (Run, Check) {
    let Basis {
        words,
        stateless,
        files,
        reads,
        python,
    } = basis;
    let kind = RunKind::Command {
        argv: words,
        junit: false,
        parallel: None,
    };
    let run = Run {
        resource_env: Default::default(),
        requests: Default::default(),
        kind,
        cwd: Some(cwd),
        wrap: Vec::new(),
        env: BTreeMap::new(),
        pass_env: Vec::new(),
        strip_session_env: Vec::new(),
        budget: None,
        needs: Vec::new(),
        timeout: DEFAULT_TIMEOUT,
        settings: Default::default(),
        strict_profile_packages: BTreeMap::new(),
        explicit_profile_debug: false,
        rust_manifests: Vec::new(),
        skips: Vec::new(),
        resources: Vec::new(),
    };
    let mut failed = run.clone();
    if let RunKind::Command { argv, .. } = &mut failed.kind {
        *argv = stateless;
    }
    let check = Check {
        failed,
        inputs: PassInputs {
            files,
            python,
            ..PassInputs::default()
        },
        opens: Opens {
            every: reads.every,
            endings: reads.endings,
            names: reads.names,
            node: reads.node,
            python: reads.python,
            within: own_files,
            only_operands: reads.only_operands,
        },
        over,
    };
    (run, check)
}

/// What a fresh check showed. One with a finding of any level proves no pass.
pub(super) fn status(unit: &UnitResult) -> TargetStatus {
    match unit.status() {
        Status::NotRun => TargetStatus::NotRun,
        Status::Passed => TargetStatus::Passed,
        Status::Failed => TargetStatus::Failed,
    }
}

/// What a check showed that found none of its files among the changed ones. `read` names what its
/// configs lead to, because another list of files could hold one.
pub(super) fn untouched(read: impl IntoIterator<Item = String>) -> Checked {
    let coverage = Coverage {
        findings: false,
        files: Default::default(),
        read: read.into_iter().collect(),
        built: None,
    };
    Checked {
        status: TargetStatus::Passed,
        coverage: Some(coverage),
    }
}

/// Whether `unit` is the answer of a pass that [`untouched`] left.
pub(super) fn is_untouched(unit: &UnitResult) -> bool {
    unit.reused_from().is_some() && unit.files() == 0
}

pub(super) fn has_findings(unit: &UnitResult) -> bool {
    !unit.findings().is_empty() || !unit.problems().is_empty()
}

pub(super) fn checked(unit: &UnitResult) -> Checked {
    let status = status(unit);
    // A tool that broke off covered nothing, whatever it had found by then.
    let ended = status != TargetStatus::NotRun && unit.files() > 0;
    let coverage = ended.then(|| Coverage {
        findings: has_findings(unit),
        files: fastgate_cache::graph::CheckFiles {
            covered: unit.covered_paths().clone(),
            left_out: unit.left_out().clone(),
            unknown: unit.unknown().clone(),
        },
        read: unit.input_witness().clone(),
        built: None,
    });
    Checked { status, coverage }
}
