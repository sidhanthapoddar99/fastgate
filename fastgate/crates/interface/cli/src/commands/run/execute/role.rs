//! A run worker must verify its full selection before it can narrow to one target.

use super::super::machine;
use crate::frame::spec::Failure;
use crate::frame::worker::{Coordinator, Recipe};
use crate::frame::{TargetJob, WorkerPlan};
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_queue::Lease;
use fastgate_schedule::model::Limits;
use fastgate_workspace::config::{Loaded, RunKind};

#[derive(Clone, Copy)]
pub(super) enum Role<'a> {
    Starter,
    Worker {
        plan: &'a WorkerPlan,
        coordinator: Option<&'a Coordinator>,
    },
    Target {
        plan: &'a WorkerPlan,
        job: &'a TargetJob,
    },
}

impl<'a> Role<'a> {
    pub(super) fn select(
        plan: Option<&'a WorkerPlan>,
        selected: &mut Vec<String>,
    ) -> Result<Self, Failure> {
        let Some(plan) = plan else {
            return Ok(Self::Starter);
        };
        let changed = || {
            Diagnostic::error(
                &code::CANNOT_START,
                "selected targets changed while the run waited",
            )
        };
        if !plan.matches_run_selection(selected) {
            return Err(changed().into());
        }
        match plan {
            WorkerPlan::Run { coordinator, .. } => Ok(Self::Worker {
                plan,
                coordinator: coordinator.as_ref(),
            }),
            WorkerPlan::Target(job) => {
                selected.retain(|name| name == &job.target);
                Ok(Self::Target { plan, job })
            }
            WorkerPlan::Gate { .. } | WorkerPlan::Native { .. } => Err(changed().into()),
        }
    }

    pub(super) fn plan(self) -> Option<&'a WorkerPlan> {
        match self {
            Self::Starter => None,
            Self::Worker { plan, .. } | Self::Target { plan, .. } => Some(plan),
        }
    }

    pub(super) fn job(self) -> Option<&'a TargetJob> {
        match self {
            Self::Target { job, .. } => Some(job),
            _ => None,
        }
    }

    pub(super) fn is_worker(self) -> bool {
        !matches!(self, Self::Starter)
    }

    pub(super) fn verify_recipe(
        self,
        work: &machine::Work<'_>,
        limits: &Limits,
        lease: &Lease,
    ) -> Result<(), Failure> {
        let recipe = Recipe::new(work.loaded, limits, &work.picked.rust_scopes);
        let bound = match self {
            Self::Starter => return Ok(()),
            Self::Target { job, .. } => {
                verify_job(job, work.loaded, lease)?;
                recipe.bind(job)
            }
            Self::Worker { plan, coordinator } => {
                if coordinator.is_some_and(|c| !c.is_parent()) {
                    return Err(machine::unleased());
                }
                recipe.bind(plan)
            }
        }
        .map_err(machine::output_fault)?;
        bound.verify_report().map_err(|_| {
            Diagnostic::error(
                &code::CANNOT_START,
                "the job could not verify the coordinator's execution recipe",
            )
        })?;
        Ok(())
    }
}

fn verify_job(job: &TargetJob, loaded: &Loaded, lease: &Lease) -> Result<(), Failure> {
    if !job.coordinator.is_parent()
        || lease.registration() != job.registration
        || !(1..=lease.threads()).contains(&job.threads)
        || job
            .build
            // It is told the most threads the run may get. The run's table holds its builds and cases
            // to those the run has at any moment.
            .is_some_and(|build| !(job.threads..=lease.width_ceiling()).contains(&build.threads))
    {
        return Err(machine::unleased());
    }
    let configured = loaded.config.runs.get(&job.target);
    let leaf = job.part.as_ref().unwrap_or(&job.target);
    let valid = match (configured.map(|run| &run.kind), &job.part) {
        (Some(RunKind::Parts(parts)), Some(part)) => parts.contains(part),
        (Some(RunKind::Parts(_)), None) | (_, Some(_)) => false,
        (Some(_), None) => true,
        (None, _) => false,
    };
    // A worker that runs the shared steps takes their width, not its leaf's, and runs only steps
    // the config has.
    let steps_known = job.steps.as_ref().is_none_or(|steps| {
        !steps.recipe.is_empty()
            && steps
                .recipe
                .iter()
                .all(|name| loaded.config.steps.contains_key(name))
    });
    if !valid
        || !steps_known
        || job.steps.is_none()
            && loaded
                .config
                .runs
                .get(leaf)
                .and_then(|run| run.kind.command_width())
                .is_some_and(|cap| job.threads > cap)
    {
        return Err(machine::fault(
            "the worker could not verify its assigned target and width",
        ));
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn gate_and_native_plans_cannot_be_run_workers() {
    for plan in [
        WorkerPlan::Native {
            binding: "b".into(),
            drawn: Default::default(),
        },
        WorkerPlan::Gate {
            databases: None,
            binding: "b".into(),
            answered: Default::default(),
            drawn: Default::default(),
        },
    ] {
        let mut selection = vec!["t".to_owned()];
        let Err(failure) = Role::select(Some(&plan), &mut selection) else {
            panic!("a non-run plan was accepted");
        };
        assert_eq!(failure.0[0].code.id, code::CANNOT_START.id);
        assert_eq!(
            failure.0[0].cause,
            "selected targets changed while the run waited"
        );
        assert_eq!(selection, ["t"]);
    }
}
