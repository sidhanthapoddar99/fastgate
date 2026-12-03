//! Observe both the fresh native verdict and the question-tree result.

mod credit;
mod record;

use super::{Kind, cache, fifo::FifoProof, pick::Pick, worker::schedule};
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

type Scheduled = (Vec<UnitResult>, Vec<String>, Vec<Diagnostic>, FifoProof);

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
            let (result, fresh) = cache.run(job, ctx);
            (result, fresh, FifoProof::Unproven)
        }));
    };
    let state = credit::Resources::open(&scope, &shadow.recording);
    let mut writer = state
        .as_ref()
        .ok()
        .map(|resources| resources.writer(&scope));
    let results = schedule::run(jobs, scope.home, scope.project, |job| match &mut writer {
        Some(writer) => {
            let (result, proof) = shadow.credit(writer, job, ctx);
            (result, true, proof)
        }
        None => shadow.observe(
            job,
            ctx,
            cache,
            state.as_ref().err().and_then(|why| why.as_deref()),
        ),
    });
    if let Some(writer) = writer {
        let verified = confirm();
        writer.finish(
            verified.is_ok() && results.3 != FifoProof::Opened,
            cache,
            &shadow.redactor,
        );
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
        let evidence = record::Proof::measure(recording.as_ref(), ctx);
        let proof = evidence.fifo;
        let walk = if result.1 {
            let roots = record::roots(ctx.root).map_err(|why| why.to_string());
            roots.and_then(|roots| walk(recording, &roots))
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
    ) -> (Option<UnitResult>, FifoProof) {
        let started = Instant::now();
        let attempt = writer.begin(job, ctx);
        let result = cache::fresh(job, self.context(ctx));
        let captured = self.recording.take(&job.unit.name);
        let analysis = Instant::now();
        let finalize = finish_cost(captured.as_ref());
        let evidence = record::Proof::measure(captured.as_ref(), ctx);
        let proof = evidence.fifo;
        let launch = attempt
            .as_ref()
            .ok()
            .zip(captured.as_ref())
            .map(|(begun, logs)| verify_credit(begun, logs, &evidence));
        let walk = walk(captured, writer.roots());
        self.artifact(job, &walk, started, analysis, finalize, evidence);
        writer.stage(job, attempt, result.as_ref(), walk, launch);
        (result, proof)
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

fn verify_credit(
    begun: &credit::Begun<'_>,
    logs: &UnitRecord,
    evidence: &record::Proof,
) -> Result<(), String> {
    if let Some(why) = evidence.refusal() {
        return Err(why.to_owned());
    }
    // A retired launch sample is diagnostic until the lookup can independently measure
    // the same facts. A projection must not be stored under the unmeasured recipe.
    if needs_lookup_facts(logs) {
        return Err("the projected openings require launch facts in the lookup recipe".into());
    }
    begun.verify_launches(logs)
}

fn needs_lookup_facts(logs: &UnitRecord) -> bool {
    [&logs.probe, &logs.check]
        .into_iter()
        .filter_map(|part| part.log.recorded())
        .flat_map(fastgate_observe::QuestionLog::projected_openings)
        .any(|question| {
            let path = question.base.directory().join(&question.path);
            path.starts_with("/proc") && path != Path::new("/proc/self/cgroup")
        })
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

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_lint::{Log, Record};
    use fastgate_observe::{Act, Base, Follow, Kernel, Outcome, Question, QuestionLog};

    #[test]
    fn projected_launch_attributes_need_a_lookup_sample_and_resources_do_not() {
        let record = |paths: &[&str]| {
            let cwd = PathBuf::from("/checkout");
            let openings = paths
                .iter()
                .map(|path| Question {
                    order: 0,
                    pid: 1,
                    call: "openat",
                    act: Act::Open,
                    base: Base::Root,
                    path: path.into(),
                    follow: Follow::Follow,
                    flags: "O_RDONLY".into(),
                    outcome: Outcome::Ok,
                    kernel: Some(Kernel::Path(path.into())),
                })
                .collect();
            Record {
                log: Log::Recorded(
                    QuestionLog::from_parts(cwd.clone(), cwd, vec![], vec![], 0)
                        // The fixture projects openings with no exec or Go startup sequence.
                        .with_launch_evidence(Some(vec![[1; 32]]), openings, Vec::new()),
                ),
                cost: Default::default(),
                initial_execs: vec![],
            }
        };
        let unit = |check| UnitRecord {
            probe: record(&[]),
            version: None,
            check,
        };
        assert!(needs_lookup_facts(&unit(record(&["/proc/self/status"]))));
        assert!(!needs_lookup_facts(&unit(record(&[
            "/proc/self/cgroup",
            "/sys/fs/cgroup/cpu.max"
        ]))));
    }
}
