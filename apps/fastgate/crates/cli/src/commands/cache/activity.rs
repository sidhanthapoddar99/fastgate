//! Give a settled foreground invocation one budget for its retention work.

use super::{fault, policy};
use crate::frame::spec::Failure;
use fastgate_cache::maintenance::{self, RunActivity};
use fastgate_home::{Home, ProjectId};
use fastgate_passes::Maintenance;
use std::{
    io,
    time::{Instant, SystemTime},
};

#[derive(Debug)]
enum Work {
    Run { live: RunActivity, automatic: bool },
    Gate { segment_maintenance: bool },
}

#[derive(Debug)]
pub(crate) struct Activity {
    home: Home,
    project: ProjectId,
    work: Work,
}

impl Activity {
    pub(crate) fn start(
        home: &Home,
        project: &ProjectId,
        automatic: bool,
    ) -> Result<Self, Failure> {
        let live = RunActivity::start(home, project).map_err(|error| fault("run lock", error))?;
        Ok(Self {
            home: home.clone(),
            project: project.clone(),
            work: Work::Run { live, automatic },
        })
    }

    /// Register only after a foreground gate proves it ran work and retired its workers.
    pub(crate) fn after_gate(home: &Home, project: &ProjectId, segment_maintenance: bool) -> Self {
        Self {
            home: home.clone(),
            project: project.clone(),
            work: Work::Gate {
                segment_maintenance,
            },
        }
    }

    pub(crate) fn finish(self) -> io::Result<()> {
        let Self {
            home,
            project,
            work,
        } = self;
        let (tree, segment_maintenance) = match work {
            Work::Run { live, automatic } => {
                drop(live);
                if !automatic {
                    return Ok(());
                }
                (false, false)
            }
            Work::Gate {
                segment_maintenance,
            } => (true, segment_maintenance),
        };
        let root = home.root().to_owned();
        maintenance::prune_automatically(
            &home,
            &project,
            move || load_policy(&root),
            |until, now| {
                if segment_maintenance {
                    maintain_tree(
                        &home,
                        &project,
                        0,
                        Maintenance::SegmentPressure(until),
                        until,
                        now,
                    )?;
                }
                Ok(())
            },
            |bytes, until, now| {
                if tree {
                    maintain_tree(
                        &home,
                        &project,
                        bytes,
                        Maintenance::Automatic(until),
                        until,
                        now,
                    )?;
                }
                Ok(())
            },
        )
    }
}

fn load_policy(root: &std::path::Path) -> io::Result<maintenance::Policy> {
    let global = fastgate_config::load_global(root).map_err(|errors| {
        let causes: Vec<_> = errors.into_iter().map(|error| error.cause).collect();
        io::Error::other(causes.join(", "))
    })?;
    Ok(policy(&global))
}

fn maintain_tree(
    home: &Home,
    project: &ProjectId,
    results_bytes: u64,
    mode: Maintenance,
    until: Instant,
    now: SystemTime,
) -> io::Result<()> {
    let (home, project) = (home.clone(), project.clone());
    let store = fastgate_observe::probe::within(until, move || {
        fastgate_reuse::open_existing_store(&home, &project)
    })?
    .map_err(io::Error::other)?;
    if let Some(store) = store {
        store
            .maintain(results_bytes, mode, now)
            .map_err(io::Error::other)?;
    }
    Ok(())
}
