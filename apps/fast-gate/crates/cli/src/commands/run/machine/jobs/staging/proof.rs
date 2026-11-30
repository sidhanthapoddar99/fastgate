//! A completed write audit permits this exact prepare plan on this checkout.

use super::{Driver, Failure, Plan, fault};
use crate::commands::run::machine::Work;
use fast_gate_home::{Area, Home};
use fast_gate_queue::model::Registration;
use fast_gate_run::session::graph::Graph;
use std::path::PathBuf;

const CERTIFICATE: &[u8] = b"prepare writes verified\n";

pub(in super::super) fn verified(home: &Home, work: &Work<'_>) -> bool {
    key(work).is_some_and(|key| {
        let path = home
            .path(Area::Cache)
            .join(work.project.folder_name())
            .join(key);
        fast_gate_home::regular::read(&path, CERTIFICATE.len())
            .is_ok_and(|found| found.as_deref() == Some(CERTIFICATE))
    })
}

pub(in super::super) fn save(driver: &Driver<'_, '_>) -> Result<(), Failure> {
    let key = key(driver.work)
        .ok_or_else(|| fault("the producer plan cannot be bound to a write audit"))?;
    let (directory, _) = driver.home.project_dir(Area::Cache, driver.work.project)?;
    let _written = fast_gate_home::atomic::write(&directory.join(key), CERTIFICATE)?;
    Ok(())
}

fn key(work: &Work<'_>) -> Option<PathBuf> {
    let [target] = work.picked.targets.as_slice() else {
        return None;
    };
    let graph = Graph::<Registration>::select(
        &work.loaded.config.graph,
        &work.picked.targets,
        work.filter,
        false,
    )
    .ok()?;
    let Plan { steps, .. } = Plan::select(work, &graph)?;
    let plan = super::plan_digest(work, target, &steps)?;
    let checkout = super::super::digest(work, &work.loaded.root)?;
    Some(PathBuf::from(format!("prepare-writes-{checkout}-{plan}")))
}
