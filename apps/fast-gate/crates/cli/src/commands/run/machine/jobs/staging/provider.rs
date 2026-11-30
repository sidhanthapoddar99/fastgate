//! Own the exact generated source provider until its frozen readers retire.

use super::super::{Failure, fault};
use super::capture::Capture;
use fast_gate_home::ProjectId;
use fast_gate_queue::jobs::lifecycle::Verdict;
use fast_gate_queue::jobs::output::OutputProviderRoot;
use fast_gate_queue::lanes::{
    BuildKey, Generation, LanePins, LanePool, LaneStatus, Mirror, MountIntent, PublishedSource,
    SourceIntent,
};
use fast_gate_queue::launch::RetiredJob;
use fast_gate_queue::model::{Registration, RunId};
use fast_gate_queue::store::OutputWriter;
use std::ffi::OsStr;
use std::fs::File;
use std::num::NonZeroU16;
use std::path::Path;
use std::time::SystemTime;

const POLICY: [u8; 32] = [1; 32];
const VIEW: &str = "/fast-gate-generated";

pub(super) struct Provider {
    pins: LanePins,
    generation: Generation,
    source: PublishedSource,
    mirror: Mirror,
}

impl Provider {
    pub(super) fn publish(
        retired: RetiredJob,
        writer: OutputWriter,
        registration: &Registration,
        project: &ProjectId,
        readers: impl IntoIterator<Item = RunId>,
        logical: &Path,
        started: SystemTime,
    ) -> Result<(Self, (u64, u64)), Failure> {
        let sealed = (|| {
            let backing = retired.output_provider_root(&writer)?;
            Self::seal(
                &backing,
                registration,
                project,
                writer.path(),
                logical,
                started,
            )
        })();
        let mut provider = match sealed {
            Ok(provider) => provider,
            Err(failure) => {
                retired.finish(Verdict::Unjudged(
                    "the generated view could not be sealed".into(),
                ))?;
                return Err(failure);
            }
        };
        let grant = provider
            .source
            .claim(&provider.pins, registration)
            .map_err(provider_fault)?;
        let (job, measured) = retired.finish_output_measured(writer, &grant)?;
        if job.result() != Some(&Verdict::Pass) {
            return Err(fault("the queue did not verify the producer's pass"));
        }
        provider
            .pins
            .publish(&provider.generation, registration, readers)
            .map_err(provider_fault)?;
        Ok((provider, measured))
    }

    fn seal(
        backing: &OutputProviderRoot,
        registration: &Registration,
        project: &ProjectId,
        writer: &Path,
        logical: &Path,
        started: SystemTime,
    ) -> Result<Self, Failure> {
        let lane = LanePool::new(project.clone(), NonZeroU16::MIN)
            .choose(BuildKey(POLICY), &[LaneStatus::Empty])
            .map_err(provider_fault)?
            .ok_or_else(|| fault("the generated view has no lane"))?
            .lane;
        let mut pins = LanePins::open(
            lane,
            RunId::generate(),
            backing.control(),
            backing.identity(),
        )
        .map_err(provider_fault)?;
        let generation = pins
            .begin_write(registration.clone())
            .map_err(provider_fault)?;
        let owner = (&generation, registration);
        let parent = File::open(backing.parent()).map_err(provider_fault)?;
        let mut mirror = Mirror::create(&mut pins, owner, parent, OsStr::new("mirror"))
            .map_err(provider_fault)?;
        let manifest = {
            let capture = Capture::generated(writer, logical, backing.snapshot_limit(), started)
                .map_err(provider_fault)?;
            let snapshot = capture.snapshot().map_err(provider_fault)?;
            mirror
                .prepare(&generation, &snapshot)
                .map_err(provider_fault)?;
            snapshot.manifest().digest()
        };
        pins.expect_source(
            &generation,
            registration,
            SourceIntent {
                manifest,
                policy: POLICY,
                logical_root: VIEW.into(),
            },
        )
        .map_err(provider_fault)?;
        let mount = MountIntent::isolated().map_err(provider_fault)?;
        let source = mirror
            .publish(
                &mut pins,
                owner,
                &mount,
                Path::new(VIEW),
                POLICY,
                backing.snapshot_limit(),
            )
            .map_err(provider_fault)?;
        Ok(Self {
            pins,
            generation,
            source,
            mirror,
        })
    }

    pub(super) fn start_reader(&mut self, registration: Registration) -> Result<(), Failure> {
        self.pins
            .start_reader(&self.generation, registration)
            .map_err(provider_fault)
    }

    pub(super) fn reader_retired(&mut self, registration: &Registration) -> Result<(), Failure> {
        self.pins
            .reader_retired(&self.generation, registration)
            .map_err(provider_fault)
    }

    pub(super) fn reader_did_not_start(&mut self, run: &RunId) -> Result<(), Failure> {
        self.pins
            .reader_did_not_start(&self.generation, run)
            .map_err(provider_fault)
    }

    pub(super) fn retire(mut self) -> Result<(), Failure> {
        self.pins
            .begin_retirement(&self.generation)
            .map_err(provider_fault)?;
        self.source.retire(&mut self.pins).map_err(provider_fault)?;
        self.mirror
            .evict(&mut self.pins, &self.generation)
            .map_err(provider_fault)?;
        self.pins
            .finish_retirement(&self.generation)
            .map_err(provider_fault)
    }
}

fn provider_fault(error: impl std::fmt::Display) -> Failure {
    fault(format!("the generated view could not be verified: {error}"))
}
