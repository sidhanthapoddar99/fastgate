//! Observe both the fresh native verdict and the question-tree result.

mod cargo_warm;
mod credit;
pub(super) mod record;
mod sample;

use super::{Kind, cache, fifo::FifoProof, pick::Pick, tree::lookup, worker::schedule};
use crate::frame::spec::Failure;
use fastgate_config::{Loaded, global::CacheTree};
use fastgate_diag::Diagnostic;
use fastgate_home::{Area, Home, ProjectId};
use fastgate_lint::{
    Control, Ctx, Job, Recording, Tool, UnitRecord, UnitResult, run::clippy_target_dir,
};
use fastgate_queue::{Lease, RunId};
use fastgate_run::process::redact::Redactor;
use fastgate_walk::{Refusal, Roots, Walked};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub(super) struct Run {
    recording: Recording,
    home: Home,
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
    pub landing: bool,
}

#[derive(Serialize)]
pub(super) struct Note {
    tree: &'static str,
    comparison: &'static str,
}

type ActiveResult = (
    Option<UnitResult>,
    bool,
    FifoProof,
    Option<sample::Unrecorded>,
);

pub(super) fn schedule(
    shadow: Option<&Run>,
    jobs: &[Job<'_>],
    ctx: Ctx<'_>,
    cache: &mut cache::Cache<'_>,
    scope: Scope<'_>,
    mut lookup: Option<lookup::Plan>,
    confirm: impl FnOnce(FifoProof) -> Result<Option<String>, Failure>,
) -> Result<schedule::Scheduled, Failure> {
    let timings_home = (!scope.lease.is_speculative()).then_some((scope.home, scope.project));
    let Some(shadow) = shadow else {
        return Ok(schedule::run(jobs, timings_home, |job| {
            let (result, fresh) = cache.run(job, ctx);
            (result, fresh, FifoProof::Unproven)
        }));
    };
    let active = lookup.is_some();
    let dated = lookup.as_ref().is_some_and(|plan| !plan.has_sample());
    let state = credit::Resources::open(&scope, &shadow.recording);
    let mut writer = state
        .as_ref()
        .ok()
        .map(|resources| resources.writer(&scope, active, dated));
    let unavailable = state.as_ref().err().and_then(|why| why.as_deref());
    let speculative_origins = lookup
        .as_ref()
        .filter(|_| !scope.lease.is_speculative())
        .into_iter()
        .flat_map(|plan| plan.speculative_origins().map(str::to_owned))
        .collect::<Vec<_>>();
    let cross_checkout_credits = lookup
        .as_ref()
        .filter(|_| !scope.lease.is_speculative())
        .map_or(0, |plan| plan.cross_checkout_credits());
    let mut unrecorded = Vec::new();
    let results = schedule::run(jobs, timings_home, |job| {
        if let Some(plan) = &mut lookup {
            let (result, fresh, proof, dissent) =
                shadow.active_unit(plan, job, ctx, cache, writer.as_mut(), unavailable);
            unrecorded.extend(dissent);
            return (result, fresh, proof);
        }
        match &mut writer {
            Some(writer) => {
                let (result, proof, _) = shadow.credit(writer, job, ctx, None);
                (result, true, proof)
            }
            None => shadow.observe(job, ctx, cache, unavailable),
        }
    });
    let checked = if writer.is_some() || !unrecorded.is_empty() || !speculative_origins.is_empty() {
        confirm(results.fifo)
    } else {
        Ok(None)
    };
    let refusal = match &checked {
        Ok(refusal) => refusal.as_deref(),
        Err(_) => Some("the native inputs changed during the check"),
    };
    if let Some(writer) = writer
        && (!scope.lease.is_speculative() || refusal.is_none())
    {
        writer.finish(refusal, cache, &shadow.redactor, active, scope.lease);
    }
    if scope.landing || refusal.is_none() {
        sample::finish(&scope, unrecorded, cache);
    }
    if scope.landing && cache.landing_sample_disagreement {
        return Err(Diagnostic::error(
            &fastgate_diag::codes::run::HEDGE_DISAGREED,
            "a fresh native check disagreed with its stored verdict or coverage",
        )
        .into());
    }
    checked?;
    for origin in speculative_origins {
        fastgate_status::insights::speculation::notify_hit(scope.home, scope.project, &origin);
    }
    fastgate_status::insights::speculation::notify_cross_checkout(
        scope.home,
        scope.project,
        cross_checkout_credits,
    );
    Ok(results)
}

impl Run {
    pub(super) fn new(
        loaded: &Loaded,
        pick: &Pick,
        home: &Home,
        project: &ProjectId,
        lease: &Lease,
        active: bool,
    ) -> Option<Self> {
        let shadow = loaded.cache_tree() == CacheTree::Shadow;
        (shadow || active).then(|| Self {
            recording: Recording::shadow_with_budget(pick.files.len(), lease.memory())
                .with_cargo_creation_run(lease.run().to_string()),
            home: home.clone(),
            dir: shadow
                .then(|| artifact_dir(home, project, lease.run(), pick.kind))
                .flatten(),
            redactor: fastgate_run::session::run_redactor(&loaded.config, None),
        })
    }

    fn active_unit(
        &self,
        plan: &mut lookup::Plan,
        job: &Job<'_>,
        ctx: Ctx<'_>,
        cache: &mut cache::Cache<'_>,
        writer: Option<&mut credit::Writer<'_>>,
        unavailable: Option<&str>,
    ) -> ActiveResult {
        let choice = plan.take(job);
        let mut note = plan.note(job, &choice);
        if let Some(why) = unavailable
            && !matches!(&choice, lookup::Choice::Hit(hit) if !hit.sample)
        {
            note.why
                .push_str(&format!(". Recording unavailable: {why}"));
        }
        cache.tree_note(note);
        let (scope, sample) = match choice {
            lookup::Choice::Hit(hit) if !hit.sample => {
                return (Some(hit.result), false, FifoProof::Clear, None);
            }
            lookup::Choice::Hit(hit) => {
                let scope = if hit.full {
                    fastgate_lint::Scope::Full
                } else {
                    job.scope
                };
                let sample = plan.generation.map(|generation| credit::Sample {
                    prediction: hit.proof,
                    generation,
                });
                (scope, sample)
            }
            lookup::Choice::Fresh { .. } => (job.scope, None),
        };
        let job = Job {
            unit: job.unit,
            limit: job.limit,
            scope,
        };
        match writer {
            Some(writer) => {
                let (result, proof, dissent) = self.credit(writer, &job, ctx, sample);
                (result, true, proof, dissent)
            }
            None => {
                let result = cache::fresh(&job, self.context(ctx));
                let capture = self.recording.take(&job.unit.name);
                let proof = self.measure(&job, capture.as_ref(), ctx).fifo;
                let dissent = sample.and_then(|sample| {
                    sample::Unrecorded::of(&job.unit.name, result.as_ref(), sample, cache)
                });
                (result, true, proof, dissent)
            }
        }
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
    ) -> (Option<UnitResult>, bool, FifoProof) {
        let started = Instant::now();
        let result = if unavailable.is_some() {
            (cache::fresh(job, self.context(ctx)), true)
        } else {
            cache.run(job, self.context(ctx))
        };
        let recording = self.recording.take(&job.unit.name);
        let analysis = Instant::now();
        let finalize = finish_cost(recording.as_ref());
        let evidence = self.measure(job, recording.as_ref(), ctx);
        let proof = evidence.fifo;
        let walk = if result.1 {
            self.roots_for(job, ctx).and_then(|roots| {
                walk(
                    recording,
                    &roots,
                    ctx.threads,
                    false,
                    fastgate_walk::NativeEvidence::default(),
                )
            })
        } else {
            Err("the existing native cache supplied the verdict".into())
        };
        self.artifact(job, &walk, started, analysis, finalize, evidence);
        if let Some(why) = unavailable {
            cache
                .batch
                .notes
                .push(note(job, "not-stored", "unavailable", why, &self.redactor));
        }
        (result.0, result.1, proof)
    }

    fn credit(
        &self,
        writer: &mut credit::Writer<'_>,
        job: &Job<'_>,
        ctx: Ctx<'_>,
        sample: Option<credit::Sample>,
    ) -> (Option<UnitResult>, FifoProof, Option<sample::Unrecorded>) {
        let started = Instant::now();
        let sampled = writer
            .landing
            .then(|| sample.as_ref().map(sample::SampleVerdict::of))
            .flatten();
        let mut attempt = writer.begin(job, ctx, sample);
        let cargo_before = attempt
            .as_ref()
            .ok()
            .and_then(|_| cargo_target(job, ctx, &self.home))
            .and_then(|root| cargo_warm::Before::capture(root, &self.home, ctx.control.project?));
        if let Some(before) = &cargo_before {
            if let (Ok(begun), Ok(roots)) = (&mut attempt, writer.roots_for(job)) {
                begun.enrol_cargo_directories(&roots, before);
            }
            before.record(&self.recording, &job.unit.name);
        }
        let result = cache::fresh(job, self.context(ctx));
        let captured = self.recording.take(&job.unit.name);
        let analysis = Instant::now();
        let finalize = finish_cost(captured.as_ref());
        let roots = writer.roots_for(job);
        let derived = writer.derived(
            cargo_before.as_ref(),
            captured.as_ref(),
            attempt.as_ref().ok(),
            roots.as_ref().ok(),
            ctx.threads,
        );
        let mut rewrites = cargo_warm::Rewrites::of(cargo_before.as_ref(), captured.as_ref());
        rewrites.opens.extend(&derived.opens);
        let outputs = cargo_warm::OutputProofs::of(cargo_before.as_ref(), captured.as_ref());
        let target = cargo_target(job, ctx, &self.home);
        let mut evidence = record::Proof::measure(
            captured.as_ref(),
            ctx,
            target.as_deref(),
            Some(&rewrites.opens),
            &outputs,
        );
        if job.unit.tool == Tool::Clippy {
            evidence.cargo = Some(record::CargoEvidence {
                inventory_units: derived.inventory_units,
                verified_program_calls: derived.program_calls,
                import_misses: derived.import_misses.clone(),
                unverified_units: derived.unverified_units.clone(),
                compiled_units: derived.rebuilt.len(),
                reused_units: derived.reused.len(),
                observed_replacements: captured
                    .as_ref()
                    .and_then(|unit| unit.check.log.recorded())
                    .map_or(0, |log| log.cargo_fingerprints().len()),
                verified_replacements: rewrites.len(),
                replaced_outputs: outputs.replacements.len() + outputs.overwrites.len(),
            });
        }
        let proof = evidence.fifo;
        let launch = attempt
            .as_ref()
            .ok()
            .zip(captured.as_ref())
            .map(|(begun, logs)| verify_credit(begun, logs, &evidence));
        let portable_cargo = attempt.as_ref().is_ok_and(credit::Begun::portable_cargo);
        let mut walk = roots.and_then(|roots| {
            walk(
                captured,
                &roots,
                ctx.threads,
                portable_cargo,
                fastgate_walk::NativeEvidence {
                    groups: (!derived.groups.is_empty()).then_some(&derived.groups),
                    replacements: &outputs.replacements,
                    overwrites: &outputs.overwrites,
                },
            )
        });
        if let Ok(Ok(walked)) = &mut walk {
            rewrites.bind(walked);
            derived.bind(walked);
            if let Some(before) = &cargo_before {
                before.bind_absences(walked);
            }
        }
        self.artifact(job, &walk, started, analysis, finalize, evidence);
        let dissent = sampled
            .filter(|_| !attempt.as_ref().is_ok_and(|begun| begun.compares_sample()))
            .and_then(|sampled| sampled.dissent(&job.unit.name, result.as_ref()));
        writer.stage(job, attempt, result.as_ref(), walk, launch, derived);
        (result, proof, dissent)
    }

    fn roots_for(&self, job: &Job<'_>, ctx: Ctx<'_>) -> Result<Roots, String> {
        let roots = record::roots(ctx.root).map_err(|why| why.to_string())?;
        match ctx.control.project {
            Some(project) => record::cargo_roots(&roots, &self.home, project, job.unit)
                .map_err(|why| why.to_string()),
            None => Ok(roots),
        }
    }

    fn measure(&self, job: &Job<'_>, record: Option<&UnitRecord>, ctx: Ctx<'_>) -> record::Proof {
        let target = cargo_target(job, ctx, &self.home);
        record::Proof::measure(record, ctx, target.as_deref(), None, &Default::default())
    }

    fn artifact(
        &self,
        job: &Job<'_>,
        walk: &Walk,
        started: Instant,
        analysis: Instant,
        finalize: Duration,
        evidence: record::Proof,
    ) {
        let Some(dir) = &self.dir else { return };
        let shape = walk
            .as_ref()
            .map_err(Clone::clone)
            .and_then(|result| result.as_ref().map_err(ToString::to_string));
        let unit = &job.unit.name;
        let artifact = record::Record::of(
            unit,
            shape,
            started,
            analysis,
            finalize,
            evidence,
            &self.redactor,
        );
        if let Ok(bytes) = serde_json::to_vec(&artifact) {
            let _ = fastgate_home::atomic::write(&dir.join(format!("{unit}.json")), &bytes);
        }
    }
}

fn cargo_target(job: &Job<'_>, ctx: Ctx<'_>, home: &Home) -> Option<PathBuf> {
    ctx.control
        .project
        .filter(|_| job.unit.tool == Tool::Clippy)
        .map(|project| clippy_target_dir(home, project, &job.unit.cwd(ctx.root)))
}

fn verify_credit(
    begun: &credit::Begun<'_>,
    logs: &UnitRecord,
    evidence: &record::Proof,
) -> Result<(), String> {
    if let Some(why) = evidence.refusal() {
        return Err(why.to_owned());
    }
    begun.verify_launches(logs)
}

type Walk = Result<Result<Walked, Refusal>, String>;

fn walk(
    recording: Option<UnitRecord>,
    roots: &Roots,
    threads: usize,
    portable_cargo: bool,
    evidence: fastgate_walk::NativeEvidence<'_>,
) -> Walk {
    record::walk(
        recording.ok_or("the native unit started no recorded child")?,
        roots,
        threads,
        portable_cargo,
        evidence,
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
        lane: "tree, shadow".into(),
        validate_ms: 0,
        shadow: Some(Note { tree, comparison }),
        cross_checkout_credits: 0,
    }
}
