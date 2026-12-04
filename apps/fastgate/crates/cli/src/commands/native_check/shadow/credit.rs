//! Take the shadow cut before launch and settle the writer after native publication checks.

mod settle;

use super::{Scope, Walk, cargo_warm, record};
use crate::commands::native_check::{cache, tree};
use fastgate_answer::{Memo, NoLease};
use fastgate_home::{Home, ProjectId};
use fastgate_lint::{Ctx, Job, Recording, UnitRecord, UnitResult};
use fastgate_passes::{Checkout, Store};
use fastgate_reuse::{Attempt, Hit, Lookup};
use fastgate_run::process::redact::Redactor;
use fastgate_tree::Facts;
use fastgate_walk::{Enrolment, Roots};
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub(super) struct Resources {
    store: Store,
    checkout: Checkout,
    roots: Roots,
}

impl Resources {
    pub(super) fn open(scope: &Scope<'_>, recording: &Recording) -> Result<Self, Option<String>> {
        if !scope.tree {
            return Err(None);
        }
        if let Some(why) = recording.unavailable() {
            return Err(Some(why.to_owned()));
        }
        Self::prepare(scope).map_err(Some)
    }

    fn prepare(scope: &Scope<'_>) -> Result<Self, String> {
        let root = &scope.loaded.root;
        let checkout = Checkout::of(root).map_err(|why| why.to_string())?;
        let roots = record::roots(root).map_err(|why| why.to_string())?;
        let store =
            fastgate_reuse::open_store(scope.home, scope.project).map_err(|why| why.cause)?;
        Ok(Self {
            store,
            checkout,
            roots,
        })
    }

    pub(super) fn writer<'s>(&'s self, scope: &Scope<'s>, active: bool, dated: bool) -> Writer<'s> {
        let (writer, run) = if scope.lease.is_speculative() {
            (
                fastgate_reuse::Writer::speculative(&self.store, &self.checkout),
                fastgate_status::insights::speculation::origin(scope.lease.run()),
            )
        } else {
            (
                fastgate_reuse::Writer::new(&self.store, &self.checkout),
                scope.lease.run().to_string(),
            )
        };
        Writer {
            resources: self,
            active,
            dated,
            landing: scope.landing,
            loaded: scope.loaded,
            home: scope.home,
            project: scope.project,
            changed: scope.pick.paths.iter().map(PathBuf::from).collect(),
            tracked: scope.pick.tracked.iter().map(PathBuf::from).collect(),
            config: scope.pick.configuration.iter().map(PathBuf::from).collect(),
            writer,
            run,
            memo: Memo::new(),
            staged: Vec::new(),
        }
    }
}

pub(super) struct Writer<'s> {
    resources: &'s Resources,
    active: bool,
    dated: bool,
    pub(super) landing: bool,
    loaded: &'s fastgate_config::Loaded,
    home: &'s Home,
    project: &'s ProjectId,
    changed: Vec<PathBuf>,
    tracked: Vec<PathBuf>,
    config: Vec<PathBuf>,
    writer: fastgate_reuse::Writer<'s>,
    run: String,
    memo: Memo,
    staged: Vec<settle::Staged<'s>>,
}

pub(super) struct Sample {
    pub prediction: Box<Hit>,
    pub generation: u64,
}

pub(super) struct Begun<'s> {
    recipe: tree::Prepared,
    attempt: Result<Attempt<'s>, String>,
    prediction: Prediction,
    sampled: bool,
    validate: Duration,
    facts: Facts,
    started_ms: u64,
}

enum Prediction {
    Hit(Box<Hit>),
    Miss(String),
    Unavailable(String),
}

impl Begun<'_> {
    pub(super) fn compares_sample(&self) -> bool {
        self.sampled
    }
}

impl<'s> Writer<'s> {
    pub(super) fn roots_for(&self, job: &Job<'_>) -> Result<Roots, String> {
        record::cargo_roots(&self.resources.roots, self.home, self.project, job.unit)
            .map_err(|why| why.to_string())
    }

    pub(super) fn derived(
        &self,
        before: Option<&cargo_warm::Before>,
        recorded: Option<&UnitRecord>,
        begun: Option<&Begun<'_>>,
        roots: Option<&Roots>,
        threads: usize,
    ) -> cargo_warm::Derived {
        let Some((begun, roots)) = begun.zip(roots) else {
            return cargo_warm::Derived::default();
        };
        cargo_warm::Derived::of(
            recorded,
            before,
            begun.recipe.weak,
            cargo_warm::Check {
                store: &self.resources.store,
                checkout: &self.resources.checkout,
                roots,
                facts: &begun.facts,
                threads,
            },
        )
    }

    pub(super) fn begin(
        &mut self,
        job: &Job<'_>,
        ctx: Ctx<'_>,
        sample: Option<Sample>,
    ) -> Result<Begun<'s>, String> {
        let Resources {
            store,
            checkout,
            roots: base,
        } = self.resources;
        let cargo = self.roots_for(job).ok();
        let roots = cargo.as_ref().unwrap_or(base);
        let recipe = tree::weak(store, self.loaded, job, ctx)?;
        let facts = recipe.facts(checkout).map_err(|why| why.to_string())?;
        let validation_started = Instant::now();
        let (prediction, sampled) = match sample {
            Some(sample)
                if sample.generation == store.generation()
                    && sample.prediction.record.weak == recipe.weak =>
            {
                (Prediction::Hit(sample.prediction), true)
            }
            Some(_) => (
                Prediction::Unavailable("the sampled recipe or store generation changed".into()),
                false,
            ),
            None if self.active => (
                Prediction::Miss("the active native lookup missed".into()),
                false,
            ),
            None => {
                let lookup = record::cargo_lookup_roots(
                    base,
                    self.home,
                    self.project,
                    job.unit,
                    recipe.portable_cargo,
                );
                let prediction = match lookup {
                    Ok((roots, cargo)) => predict(
                        store,
                        checkout,
                        &roots,
                        recipe.weak,
                        &facts,
                        ctx.threads,
                        cargo.as_ref(),
                    ),
                    Err(why) => Prediction::Unavailable(why.to_string()),
                };
                (prediction, false)
            }
        };
        let validate = validation_started.elapsed();
        let launch = [&self.config[..], &recipe.launch].concat();
        let inputs = Enrolment {
            changed: &self.changed,
            tracked: &self.tracked,
            launch: &launch,
            ..Enrolment::default()
        };
        // Samples share this memo through settlement. An entire sampled batch hashes its inputs.
        let attempt = if self.dated {
            self.writer
                .begin_dated(&recipe.weak, roots, inputs, &mut self.memo)
        } else {
            self.writer
                .begin(&recipe.weak, roots, inputs, &mut self.memo, &NoLease)
        }
        .map_err(|why| why.cause);
        Ok(Begun {
            recipe,
            attempt,
            prediction,
            sampled,
            validate,
            facts,
            started_ms: now_ms(),
        })
    }

    pub(super) fn stage(
        &mut self,
        job: &Job<'_>,
        begun: Result<Begun<'s>, String>,
        result: Option<&UnitResult>,
        walk: Walk,
        launch: Option<Result<(), String>>,
        cargo: cargo_warm::Derived,
    ) {
        self.staged.push(settle::Staged::new(
            self.loaded,
            job,
            begun,
            result,
            walk,
            launch,
            cargo,
        ));
    }

    pub(super) fn finish(
        self,
        refusal: Option<&str>,
        cache: &mut cache::Cache<'_>,
        redactor: &Redactor,
        active: bool,
        lease: &fastgate_queue::Lease,
    ) {
        settle::finish(self, refusal, cache, redactor, active, lease);
    }
}

impl Begun<'_> {
    pub(super) fn enrol_cargo_directories(&mut self, roots: &Roots, before: &cargo_warm::Before) {
        if let Ok(attempt) = &mut self.attempt {
            attempt.add_cargo_directories(roots, &before.snapshot);
        }
    }

    pub(super) fn portable_cargo(&self) -> bool {
        self.recipe.portable_cargo
    }

    pub(super) fn verify_launches(&self, logs: &UnitRecord) -> Result<(), String> {
        self.recipe.verify_launches(logs)
    }
}

fn predict(
    store: &Store,
    checkout: &Checkout,
    roots: &Roots,
    weak: fastgate_tree::Digest,
    facts: &Facts,
    workers: usize,
    cargo: Option<&record::CargoCut>,
) -> Prediction {
    let units = [fastgate_reuse::Unit { weak, facts }];
    match fastgate_reuse::validate_batch(store, checkout, roots, &units, workers) {
        Ok(batch) => match batch.units.into_iter().next() {
            Some(Lookup::Hit(hit)) => match cargo.map(record::CargoCut::recheck).transpose() {
                Ok(_) => Prediction::Hit(hit),
                Err(why) => Prediction::Unavailable(why.to_string()),
            },
            Some(Lookup::Miss(why)) => Prediction::Miss(why.to_string()),
            None => Prediction::Unavailable("the shadow lookup returned no result".into()),
        },
        Err(why) => Prediction::Unavailable(why.cause),
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|time| u64::try_from(time.as_millis()).ok())
        .unwrap_or_default()
}
