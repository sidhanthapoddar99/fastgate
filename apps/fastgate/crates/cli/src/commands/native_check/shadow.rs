//! Observe native checks without feeding the result back into verdicts or caches.

mod record;

use super::{Kind, cache, fifo};
use fastgate_config::{Loaded, global::CacheTree};
use fastgate_home::{Area, Home, ProjectId};
use fastgate_lint::{Control, Ctx, Job, Recording, UnitResult};
use fastgate_queue::RunId;
use fastgate_run::process::redact::Redactor;
use std::path::PathBuf;
use std::time::Instant;

pub(super) struct Run {
    recording: Recording,
    dir: PathBuf,
    redactor: Redactor,
}

impl Run {
    pub(super) fn new(
        loaded: &Loaded,
        home: &Home,
        project: &ProjectId,
        lease: &RunId,
        kind: Kind,
    ) -> Option<Self> {
        if loaded.cache_tree() != CacheTree::Shadow {
            return None;
        }
        let (mut dir, _) = home.project_dir(Area::Runs, project).ok()?;
        for part in [lease.to_string().as_str(), "native-shadow", kind.name()] {
            dir.push(part);
            let _ = fastgate_home::entry_dir(&dir).ok()?;
        }
        Some(Self {
            recording: Recording::shadow(),
            dir,
            redactor: fastgate_run::session::run_redactor(&loaded.config, None),
        })
    }

    pub(super) fn observe(
        &self,
        job: &Job<'_>,
        ctx: Ctx<'_>,
        cache: &mut cache::Cache<'_>,
    ) -> (Option<UnitResult>, bool, fifo::FifoProof) {
        let started = Instant::now();
        let result = cache.run(
            job,
            Ctx {
                control: Control {
                    recording: Some(&self.recording),
                    ..ctx.control
                },
                ..ctx
            },
        );
        let unit = &job.unit.name;
        let capture = self.recording.take(unit);
        let proof = fifo::verify(capture.as_ref(), ctx.control.receipts, ctx.root);
        let observation = record::Record::of(
            unit,
            ctx.root,
            capture,
            started,
            result.1,
            proof,
            &self.redactor,
        );
        // A missing artifact means the observation could not be published. The native worker's
        // report and exit are authoritative, including when shadow storage is unavailable.
        if let Ok(bytes) = serde_json::to_vec(&observation) {
            let _ = fastgate_home::atomic::write(&self.dir.join(format!("{unit}.json")), &bytes);
        }
        (result.0, result.1, proof)
    }
}
