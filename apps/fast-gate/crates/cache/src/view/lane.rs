//! Bridge the queue's real source grant to cache lookup and live certification.

mod command;
#[cfg(test)]
mod listing_tests;
mod paths;

pub use command::{CommandRecipe, CommandRecording, CommandResult, PreparedCommand};

use super::{ProtectedView, Provider, ViewPin, ViewStamp};
use crate::Unkeyable;
use fast_gate_observe::{Policy, RunIdentity, probe};
use fast_gate_queue::lanes::SourceGrant;
use sha2::{Digest, Sha256};
use std::{num::NonZeroU64, path::PathBuf, time::Instant};

pub struct LaneSource<'a> {
    grant: &'a SourceGrant<'a>,
    view: ProtectedView,
    logical: PathBuf,
    shm: NonZeroU64,
    deadline: Instant,
}

impl<'a> LaneSource<'a> {
    pub fn from_grant(
        grant: &'a SourceGrant<'a>,
        shm: NonZeroU64,
        deadline: Instant,
    ) -> Result<Self, Unkeyable> {
        let request = grant
            .mount_request_before(shm, deadline)
            .map_err(unavailable)?;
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
        let name = request.provider().to_owned();
        let lane_name = format!("{}/{}", lane.project().as_str(), lane.slot());
        let sequence = generation.sequence();
        let mut view = probe::within(deadline, move || {
            ProtectedView::entered(&name, stamp, provider, lane_name, sequence)
        })
        .map_err(unavailable)??;
        let verified = grant
            .verify_entered_before(&view.root, deadline)
            .map_err(unavailable)?;
        if verified.identity() != root {
            return Err(Unkeyable(
                "the provider's backing root did not match".into(),
            ));
        }
        let projection = verified.directory_projection();
        if projection != grant.directory_projection() {
            return Err(Unkeyable(
                "the entered directory projection differs from the source grant".into(),
            ));
        }
        view.directory_projection = projection.filter(|proof| proof.version() == 1);
        view.sealed_source = true;
        Ok(Self {
            grant,
            view,
            logical,
            shm,
            deadline,
        })
    }

    fn observation_policy(&self) -> Policy {
        self.view.observation_projection(&self.logical)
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

    fn recheck_grant(&self, deadline: Instant) -> Result<(), Unkeyable> {
        self.0
            .grant
            .mount_request_before(self.0.shm, deadline)
            .map_err(unavailable)?;
        if self
            .0
            .grant
            .directory_projection()
            .filter(|proof| proof.version() == 1)
            != self.0.view.directory_projection
        {
            return Err(Unkeyable(
                "the directory projection changed before reuse".into(),
            ));
        }
        self.0.view.recheck_before(deadline)
    }
}
