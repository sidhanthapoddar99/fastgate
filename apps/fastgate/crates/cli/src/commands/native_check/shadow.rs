//! Observe both the fresh native verdict and the question-tree result.

mod credit;
mod record;

use super::{Kind, cache, pick::Pick, worker::schedule};
use crate::frame::spec::Failure;
use fastgate_config::{Loaded, global::CacheTree};
use fastgate_diag::Diagnostic;
use fastgate_home::{Area, Home, ProjectId};
use fastgate_lint::{Control, Ctx, Job, Recording, UnitRecord, UnitResult};
use fastgate_queue::{Lease, RunId};
use fastgate_run::process::redact::Redactor;
use fastgate_walk::{Refusal, Roots, Walked};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub(super) struct Run {
    recording: Recording,
    dir: Option<PathBuf>,
    redactor: Redactor,
}

pub(super) struct Scope<'a> {
    pub loaded: &'a Loaded,
    pub pick: &'a Pick,
    pub home: &'a Home,
    pub project: &'a ProjectId,
    pub lease: &'a Lease,
    pub tree: bool,
}

#[derive(Serialize)]
pub(super) struct Note {
    tree: &'static str,
    comparison: &'static str,
}

type Scheduled = (Vec<UnitResult>, Vec<String>, Vec<Diagnostic>);

pub(super) fn schedule(
    shadow: Option<&Run>,
    jobs: &[Job<'_>],
    ctx: Ctx<'_>,
    cache: &mut cache::Cache<'_>,
    scope: Scope<'_>,
    confirm: impl FnOnce() -> Result<(), Failure>,
) -> Result<Scheduled, Failure> {
    let Some(shadow) = shadow else {
        return Ok(schedule::run(jobs, scope.home, scope.project, |job| {
            cache.run(job, ctx)
        }));
    };
    let state = credit::Resources::open(&scope, &shadow.recording);
    let mut writer = state
        .as_ref()
        .ok()
        .map(|resources| resources.writer(&scope));
    let results = schedule::run(jobs, scope.home, scope.project, |job| match &mut writer {
        Some(writer) => (shadow.credit(writer, job, ctx), true),
        None => shadow.observe(
            job,
            ctx,
            cache,
            state.as_ref().err().and_then(|why| why.as_deref()),
        ),
    });
    if let Some(writer) = writer {
        let verified = confirm();
        writer.finish(verified.is_ok(), cache, &shadow.redactor);
        verified?;
    }
    Ok(results)
}

impl Run {
    pub(super) fn new(
        loaded: &Loaded,
        home: &Home,
        project: &ProjectId,
        lease: &RunId,
        kind: Kind,
    ) -> Option<Self> {
        (loaded.cache_tree() == CacheTree::Shadow).then(|| Self {
            recording: Recording::shadow(),
            dir: artifact_dir(home, project, lease, kind),
            redactor: fastgate_run::session::run_redactor(&loaded.config, None),
        })
    }

    fn context<'a>(&'a self, ctx: Ctx<'a>) -> Ctx<'a> {
        Ctx {
            control: Control {
                recording: Some(&self.recording),
                ..ctx.control
            },
            ..ctx
        }
    }

    fn observe(
        &self,
        job: &Job<'_>,
        ctx: Ctx<'_>,
        cache: &mut cache::Cache<'_>,
        unavailable: Option<&str>,
    ) -> (Option<UnitResult>, bool) {
        let started = Instant::now();
        let result = if unavailable.is_some() {
            (cache::fresh(job, self.context(ctx)), true)
        } else {
            cache.run(job, self.context(ctx))
        };
        let recording = self.recording.take(&job.unit.name);
        let analysis = Instant::now();
        let finalize = finish_cost(recording.as_ref());
        let walk = if result.1 {
            let roots = record::roots(ctx.root).map_err(|why| why.to_string());
            roots.and_then(|roots| walk(recording, &roots))
        } else {
            Err("the existing native cache supplied the verdict".into())
        };
        self.artifact(job, &walk, started, analysis, finalize);
        if let Some(why) = unavailable {
            cache
                .batch
                .notes
                .push(note(job, "not-stored", "unavailable", why, &self.redactor));
        }
        result
    }

    fn credit(
        &self,
        writer: &mut credit::Writer<'_>,
        job: &Job<'_>,
        ctx: Ctx<'_>,
    ) -> Option<UnitResult> {
        let started = Instant::now();
        let attempt = writer.begin(job, ctx);
        let result = cache::fresh(job, self.context(ctx));
        let captured = self.recording.take(&job.unit.name);
        let analysis = Instant::now();
        let finalize = finish_cost(captured.as_ref());
        let launch = attempt
            .as_ref()
            .ok()
            .and_then(|begun| captured.as_ref().map(|logs| begun.verify_launches(logs)));
        let walk = walk(captured, writer.roots());
        self.artifact(job, &walk, started, analysis, finalize);
        writer.stage(job, attempt, result.as_ref(), walk, launch);
        result
    }

    fn artifact(
        &self,
        job: &Job<'_>,
        walk: &Walk,
        started: Instant,
        analysis: Instant,
        finalize: Duration,
    ) {
        let Some(dir) = &self.dir else { return };
        let shape = walk
            .as_ref()
            .map_err(Clone::clone)
            .and_then(|result| result.as_ref().map_err(ToString::to_string));
        let unit = &job.unit.name;
        let artifact = record::Record::of(unit, shape, started, analysis, finalize, &self.redactor);
        if let Ok(bytes) = serde_json::to_vec(&artifact) {
            let _ = fastgate_home::atomic::write(&dir.join(format!("{unit}.json")), &bytes);
        }
    }
}

type Walk = Result<Result<Walked, Refusal>, String>;

fn walk(recording: Option<UnitRecord>, roots: &Roots) -> Walk {
    record::walk(
        recording.ok_or("the native unit started no recorded child")?,
        roots,
    )
}

fn finish_cost(recording: Option<&UnitRecord>) -> Duration {
    recording.map_or(Duration::ZERO, |logs| {
        logs.probe.cost.finish + logs.check.cost.finish
    })
}

fn artifact_dir(home: &Home, project: &ProjectId, lease: &RunId, kind: Kind) -> Option<PathBuf> {
    let (mut dir, _) = home.project_dir(Area::Runs, project).ok()?;
    for part in [lease.to_string().as_str(), "native-shadow", kind.name()] {
        dir.push(Path::new(part));
        let _ = fastgate_home::entry_dir(&dir).ok()?;
    }
    Some(dir)
}

fn note(
    job: &Job<'_>,
    tree: &'static str,
    comparison: &'static str,
    why: &str,
    redactor: &Redactor,
) -> cache::Note {
    named_note(&job.unit.name, tree, comparison, why, redactor)
}

fn named_note(
    target: &str,
    tree: &'static str,
    comparison: &'static str,
    why: &str,
    redactor: &Redactor,
) -> cache::Note {
    cache::Note {
        target: target.to_owned(),
        decision: crate::runview::cache::Decision::Miss,
        why: redactor.apply(why),
        shadow: Some(Note { tree, comparison }),
    }
}
