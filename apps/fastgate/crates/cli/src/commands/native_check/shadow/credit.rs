//! Take the shadow cut before launch and settle the writer after native publication checks.

mod settle;

use super::{Scope, Walk, record};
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
use std::time::{SystemTime, UNIX_EPOCH};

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

    pub(super) fn writer<'s>(&'s self, scope: &Scope<'s>) -> Writer<'s> {
        Writer {
            resources: self,
            loaded: scope.loaded,
            home: scope.home,
            project: scope.project,
            changed: scope.pick.paths.iter().map(PathBuf::from).collect(),
            tracked: scope.pick.tracked.iter().map(PathBuf::from).collect(),
            config: scope.pick.configuration.iter().map(PathBuf::from).collect(),
            writer: fastgate_reuse::Writer::new(&self.store, &self.checkout),
            run: scope.lease.run().to_string(),
            memo: Memo::new(),
            staged: Vec::new(),
        }
    }
}

pub(super) struct Writer<'s> {
    resources: &'s Resources,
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

pub(super) struct Begun<'s> {
    recipe: tree::Prepared,
    attempt: Result<Attempt<'s>, String>,
    prediction: Prediction,
    facts: Facts,
    started_ms: u64,
}

enum Prediction {
    Hit(Box<Hit>),
    Miss(String),
    Unavailable(String),
}

impl<'s> Writer<'s> {
    pub(super) fn roots(&self) -> &Roots {
        &self.resources.roots
    }

    pub(super) fn begin(&mut self, job: &Job<'_>, ctx: Ctx<'_>) -> Result<Begun<'s>, String> {
        let Resources {
            store,
            checkout,
            roots,
        } = self.resources;
        let recipe = tree::weak(store, self.loaded, job, ctx)?;
        let facts = tree::facts(job.unit.tool, checkout).map_err(|why| why.to_string())?;
        let prediction = predict(store, checkout, roots, recipe.weak, &facts, ctx.threads);
        let launch = [&self.config[..], &recipe.launch].concat();
        let attempt = self
            .writer
            .begin(
                &recipe.weak,
                roots,
                Enrolment {
                    changed: &self.changed,
                    tracked: &self.tracked,
                    launch: &launch,
                    ..Enrolment::default()
                },
                &mut self.memo,
                &NoLease,
            )
            .map_err(|why| why.cause);
        Ok(Begun {
            recipe,
            attempt,
            prediction,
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
    ) {
        self.staged.push(settle::Staged::new(
            self.loaded,
            job,
            begun,
            result,
            walk,
            launch,
        ));
    }

    pub(super) fn finish(self, verified: bool, cache: &mut cache::Cache<'_>, redactor: &Redactor) {
        settle::finish(self, verified, cache, redactor);
    }
}

impl Begun<'_> {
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
) -> Prediction {
    let units = [fastgate_reuse::Unit { weak, facts }];
    match fastgate_reuse::validate_batch(store, checkout, roots, &units, workers) {
        Ok(batch) => match batch.units.into_iter().next() {
            Some(Lookup::Hit(hit)) => Prediction::Hit(hit),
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
