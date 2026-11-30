//! Bridge the queue's real source grant to cache lookup and live certification.

use super::{Prepared, ProtectedView, Provider, ViewPin, ViewStamp};
use crate::{Candidate, Unkeyable};
use fast_gate_observe::{Evidence, Policy, RunIdentity};
use fast_gate_queue::{
    Ended, Finished,
    lanes::{SourceExecution, SourceGrant},
};
use sha2::{Digest, Sha256};
use std::{num::NonZeroU64, path::PathBuf, time::SystemTime};

pub struct LaneSource<'a> {
    grant: &'a SourceGrant<'a>,
    view: ProtectedView,
    logical: PathBuf,
    shm: NonZeroU64,
}

impl<'a> LaneSource<'a> {
    pub fn from_grant(grant: &'a SourceGrant<'a>, shm: NonZeroU64) -> Result<Self, Unkeyable> {
        let request = grant.mount_request(shm).map_err(unavailable)?;
        let logical = request.logical_root().to_owned();
        let logical_root = logical
            .to_str()
            .ok_or_else(|| Unkeyable("the provider's logical root cannot be keyed".into()))?;
        let stamp = ViewStamp {
            manifest: grant.manifest_digest(),
            policy: Sha256::new()
                .chain_update(grant.view_policy())
                .chain_update(shm.get().to_le_bytes())
                .finalize()
                .into(),
            logical_root: logical_root.to_owned(),
        };
        let generation = grant.generation();
        let root = grant.provider_root();
        let provider = Sha256::new()
            .chain_update(root.device.to_le_bytes())
            .chain_update(root.inode.to_le_bytes())
            .chain_update(root.mount.to_le_bytes())
            .chain_update(generation.epoch().to_string().as_bytes())
            .finalize()
            .into();
        let lane = generation.lane();
        let view = ProtectedView::entered(
            request.provider(),
            stamp,
            provider,
            format!("{}/{}", lane.project().as_str(), lane.slot()),
            generation.sequence(),
        )?;
        let verified = grant
            .verify_entered(std::fs::File::open(request.provider()).map_err(unavailable)?)
            .map_err(unavailable)?;
        if verified.identity() != root {
            return Err(Unkeyable(
                "the provider's backing root did not match".into(),
            ));
        }
        Ok(Self {
            grant,
            view,
            logical,
            shm,
        })
    }

    pub fn observation_policy(&self) -> Policy {
        self.view.observation_projection(&self.logical)
    }

    pub fn certify(
        &self,
        prepared: &Prepared<'_>,
        execution: &SourceExecution<'_>,
        finished: &Finished,
        full_verdict: bool,
        evidence: Option<&Evidence>,
        now: SystemTime,
    ) -> Result<Candidate, Unkeyable> {
        let retired =
            matches!(finished.ended, Ended::Exited(exit) if exit.success()) && finished.left == 0;
        let verified = execution.entered().grant();
        if verified.generation() != self.grant.generation()
            || verified.registration() != self.grant.registration()
            || verified.provider_root() != self.grant.provider_root()
            || prepared.view().binding() != self.view.binding()
        {
            return Err(Unkeyable(
                "the passing execution belongs to another source grant".into(),
            ));
        }
        prepared.stage(full_verdict && retired, evidence, finished.wall_ms, now)
    }
}

fn unavailable(_: std::io::Error) -> Unkeyable {
    Unkeyable("the registered source grant could not be verified".into())
}

impl Provider for LaneSource<'_> {
    fn pin(&self, run: &RunIdentity) -> Result<Box<dyn ViewPin + '_>, Unkeyable> {
        if self.grant.registration().run.to_string() != run.run_id {
            return Err(Unkeyable("the source grant belongs to another run".into()));
        }
        Ok(Box::new(LanePin(self)))
    }
}

struct LanePin<'a>(&'a LaneSource<'a>);

impl ViewPin for LanePin<'_> {
    fn entered(&self) -> &ProtectedView {
        &self.0.view
    }

    fn recheck_grant(&self) -> Result<(), Unkeyable> {
        self.0
            .grant
            .mount_request(self.0.shm)
            .map_err(unavailable)?;
        self.0.view.recheck()
    }
}
