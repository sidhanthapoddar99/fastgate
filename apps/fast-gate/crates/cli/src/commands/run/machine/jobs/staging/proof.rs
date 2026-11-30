//! A completed write audit permits this exact prepare plan on this checkout.

use super::{Candidate, Driver, Failure, fault};
use crate::commands::run::machine::Work;
use fast_gate_home::{Area, Home};
use std::path::PathBuf;

const CERTIFICATE: &[u8] = b"prepare writes verified v3\n";

pub(in super::super) fn verified(home: &Home, work: &Work<'_>, candidate: &Candidate<'_>) -> bool {
    key(work, candidate).is_some_and(|key| {
        let path = home
            .path(Area::Cache)
            .join(work.project.folder_name())
            .join(key);
        fast_gate_home::regular::read(&path, CERTIFICATE.len())
            .is_ok_and(|found| found.as_deref() == Some(CERTIFICATE))
    })
}

pub(in super::super) fn save(driver: &Driver<'_, '_>, key: PathBuf) -> Result<(), Failure> {
    let (directory, _) = driver.home.project_dir(Area::Cache, driver.work.project)?;
    let _written = fast_gate_home::atomic::write(&directory.join(key), CERTIFICATE)?;
    Ok(())
}

pub(in super::super) fn key(work: &Work<'_>, candidate: &Candidate<'_>) -> Option<PathBuf> {
    let plan = super::plan_digest(work, candidate.target, &candidate.plan.steps)?;
    let checkout = super::super::digest(work, &work.loaded.root)?;
    Some(PathBuf::from(format!("prepare-writes-{checkout}-{plan}")))
}

pub(in super::super) fn require_key(
    work: &Work<'_>,
    candidate: &Candidate<'_>,
) -> Result<PathBuf, Failure> {
    key(work, candidate).ok_or_else(|| fault("the producer plan cannot be bound to a write audit"))
}
