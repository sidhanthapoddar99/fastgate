use super::route::{ManagedCargo, OutputRoute};
use crate::lanes::{Generation, LanePins, RootIdentity};
use crate::model::Registration;
use crate::{Ended, Finished, Launch, Lease, Started};
use fast_gate_diag::Result;
use rustix::io::Errno;

/// A typed managed Cargo launch under an exact lane writer registration.
pub struct StartedCargo {
    started: Box<Started>,
    execution: CargoExecution,
}

/// The observed placement of a successfully retired managed Cargo process.
pub struct RetiredCargo(pub(super) CargoExecution);

impl RetiredCargo {
    pub(in crate::lanes) fn generation(&self) -> &Generation {
        &self.0.generation
    }

    pub(in crate::lanes) fn owner(&self) -> &Registration {
        &self.0.owner
    }

    #[cfg(test)]
    pub(in crate::lanes) fn fixture(
        generation: &Generation,
        owner: &Registration,
        invocation: &ManagedCargo,
    ) -> Self {
        Self(CargoExecution {
            generation: generation.clone(),
            owner: owner.clone(),
            route: invocation.route.clone(),
            roots: invocation
                .route
                .open()
                .unwrap()
                .map(|(_, identity)| identity),
        })
    }
}

pub(super) struct CargoExecution {
    pub generation: Generation,
    pub owner: Registration,
    pub route: OutputRoute,
    pub roots: [RootIdentity; 2],
}

impl ManagedCargo {
    pub fn launch(
        self,
        lease: &mut Lease,
        pins: &LanePins,
        generation: &Generation,
    ) -> Result<Option<StartedCargo>> {
        let issue = |reason| crate::store::io(&self.cwd, "verified for managed Cargo", &reason);
        let owner = lease.record().ticket.registration();
        if lease.is_inherited() || !pins.can_publish_source(generation, &owner) {
            return Err(issue(Errno::STALE.into()));
        }
        let roots = self
            .route
            .open()
            .map_err(|error| issue(error.into()))?
            .map(|(_, identity)| identity);
        if let Some(warm) = pins
            .cargo_reuse(generation)
            .map_err(|_| issue(Errno::STALE.into()))?
        {
            warm.verify_route(&self.route, roots)
                .map_err(|error| issue(error.into()))?;
        }
        let launch = lease.launch(&self.argv, |command| {
            command.current_dir(&self.cwd);
        })?;
        let Launch::Started(started) = launch else {
            return Ok(None);
        };
        Ok(Some(StartedCargo {
            started,
            execution: CargoExecution {
                generation: generation.clone(),
                owner,
                route: self.route,
                roots,
            },
        }))
    }
}

impl StartedCargo {
    pub fn wait(self) -> Result<(Finished, Option<RetiredCargo>)> {
        let finished = self.started.wait()?;
        let receipt = (matches!(&finished.ended, Ended::Exited(exit) if exit.success())
            && finished.left == 0
            && self.execution.verify_roots())
        .then_some(RetiredCargo(self.execution));
        Ok((finished, receipt))
    }
}

impl CargoExecution {
    fn verify_roots(&self) -> bool {
        self.route
            .open()
            .is_ok_and(|roots| roots.map(|(_, identity)| identity) == self.roots)
    }
}
