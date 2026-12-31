//! A run worker must verify its full selection before it can narrow to one target.

use super::super::machine;
use crate::frame::spec::Failure;
use crate::frame::worker::{Coordinator, LeafWork, Recipe, rust_scope_digest};
use crate::frame::{TargetJob, WorkerPlan};
use fastgate_diag::{Diagnostic, codes::lint as lint_code, codes::run as code};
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
        leaf: &'a LeafWork,
    },
}

impl<'a> Role<'a> {
    pub(super) fn select(
        plan: Option<&'a WorkerPlan>,
        selected: &mut Vec<String>,
        warnings: &mut Vec<Diagnostic>,
    ) -> Result<Self, Failure> {
        let Some(plan) = plan else {
            return Ok(Self::Starter);
        };
        let changed = || {
            Diagnostic::error(
                &code::CANNOT_START,
                "the selected checks changed while the run waited",
            )
        };
        if !plan.matches_run_selection(selected) {
            if let WorkerPlan::Target { job, .. } = plan
                && !plan.of_gate()
            {
                return Err(target_changed(job.leaf(), "it is no longer selected"));
            }
            return Err(changed().into());
        }
        match plan {
            WorkerPlan::Run { coordinator, .. } => Ok(Self::Worker {
                plan,
                coordinator: coordinator.as_ref(),
            }),
            WorkerPlan::Target { job, leaf } => {
                if !plan.of_gate() {
                    warn_extra_selected(job, selected, warnings);
                }
                selected.retain(|name| name == &job.target);
                Ok(Self::Target { plan, job, leaf })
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
        self.assigned().map(|(job, _)| job)
    }

    /// The job of this worker, and what it was handed for its leaf.
    pub(super) fn assigned(self) -> Option<(&'a TargetJob, &'a LeafWork)> {
        match self {
            Self::Target { job, leaf, .. } => Some((job, leaf)),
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
        let bound = match self {
            Self::Starter => return Ok(()),
            Self::Target { plan, job, leaf } => {
                verify_job(job, leaf, work.loaded, lease)?;
                let recipe = if plan.of_gate() {
                    Recipe::new(work.loaded, limits, &work.picked.rust_scopes)
                } else {
                    Recipe::for_job(work.loaded, limits, job, &work.picked.rust_scopes)
                };
                return recipe
                    .bind(plan)
                    .map_err(machine::output_fault)?
                    .verify_report()
                    .map_err(|_| {
                        if plan.of_gate() {
                            recipe_mismatch()
                        } else {
                            target_recipe_changed(job, leaf, &work.picked.rust_scopes)
                        }
                    });
            }
            Self::Worker { plan, coordinator } => {
                if coordinator.is_some_and(|c| !c.is_parent()) {
                    return Err(machine::unleased());
                }
                Recipe::new(work.loaded, limits, &work.picked.rust_scopes).bind(plan)
            }
        }
        .map_err(machine::output_fault)?;
        bound.verify_report().map_err(|_| recipe_mismatch())?;
        Ok(())
    }
}

fn recipe_mismatch() -> Failure {
    Diagnostic::error(
        &code::CANNOT_START,
        "the job could not verify the coordinator's execution recipe",
    )
    .into()
}

fn target_changed(check: &str, why: &str) -> Failure {
    Diagnostic::error(
        &lint_code::INPUT_CHANGED,
        format!("`{check}` was changed while it waited in this run: {why}. It did not run."),
    )
    .into()
}

fn target_recipe_changed(
    job: &TargetJob,
    leaf: &LeafWork,
    rust_scopes: &std::collections::BTreeMap<String, fastgate_workspace::config::RustScope>,
) -> Failure {
    let what = match rust_scope_digest(rust_scopes.get(job.leaf())) != leaf.rust_scope_digest {
        true => "its Rust packages",
        false => "its settings",
    };
    target_changed(job.leaf(), what)
}

fn warn_extra_selected(job: &TargetJob, selected: &[String], warnings: &mut Vec<Diagnostic>) {
    let extra: Vec<_> = selected
        .iter()
        .filter(|name| !job.selection.contains(name))
        .map(|name| format!("`{name}`"))
        .collect();
    if !extra.is_empty() {
        warnings.push(Diagnostic::warning(
            &lint_code::INPUT_CHANGED,
            format!(
                "changed files now also select {}; run again for them",
                extra.join(", ")
            ),
        ));
    }
}

fn verify_job(
    job: &TargetJob,
    leaf: &LeafWork,
    loaded: &Loaded,
    lease: &Lease,
) -> Result<(), Failure> {
    if !job.coordinator.is_parent()
        || lease.registration() != job.registration
        || !(1..=lease.threads()).contains(&job.threads)
        || leaf
            .build
            // It is told the most threads the run may get. The run's table holds its builds and cases
            // to those the run has at any moment.
            .is_some_and(|build| !(job.threads..=lease.width_ceiling()).contains(&build.threads))
    {
        return Err(machine::unleased());
    }
    let configured = loaded.config.runs.get(&job.target);
    let valid = match (configured.map(|run| &run.kind), &job.part) {
        (Some(RunKind::Parts(parts)), Some(part)) => parts.contains(part),
        (Some(RunKind::Parts(_)), None) | (_, Some(_)) => false,
        (Some(_), None) => true,
        (None, _) => false,
    };
    if !valid || !loaded.config.runs.contains_key(job.leaf()) {
        return Err(machine::fault(
            "the worker could not verify its assigned target and width",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::worker::{BuildFolder, LogDirectory};
    use crate::selection::unseen::Seen;
    use fastgate_base::RunId;
    use fastgate_schedule::model::Registration;
    use fastgate_schedule::run_table::Allowance;

    fn target_plan(gate_run_began_ms: Option<u64>) -> WorkerPlan {
        WorkerPlan::Target {
            job: Box::new(TargetJob {
                selection: vec!["a.unit".into(), "b.unit".into()],
                target: "b.unit".into(),
                part: None,
                registration: Registration {
                    run: RunId::new("test").unwrap(),
                    seq: 1,
                    ledger_root: None,
                },
                coordinator: Coordinator {
                    run: RunId::new("coord").unwrap(),
                    supervisor: (1, 2),
                },
                run: RunId::new("leaf").unwrap(),
                threads: 1,
                builds: BuildFolder::Disk("no budget".into()),
                allowance: Allowance {
                    memory: 1 << 30,
                    most: None,
                },
                logs: LogDirectory((1, 2)),
                seen: Seen::default(),
            }),
            leaf: Box::new(LeafWork {
                gate_run_began_ms,
                ..LeafWork::default()
            }),
        }
    }

    #[test]
    fn gate_and_native_plans_cannot_be_run_workers() {
        for plan in [
            WorkerPlan::Native {
                binding: "b".into(),
                drawn: Default::default(),
                seen: None,
            },
            WorkerPlan::Gate {
                commands: None,
                binding: "b".into(),
                answered: Default::default(),
                drawn: Default::default(),
                seen: None,
                files: None,
            },
        ] {
            let mut selection = vec!["t".to_owned()];
            let mut warnings = Vec::new();
            let Err(failure) = Role::select(Some(&plan), &mut selection, &mut warnings) else {
                panic!("a non-run plan was accepted");
            };
            assert_eq!(failure.0[0].code.id, code::CANNOT_START.id);
            assert_eq!(
                failure.0[0].cause,
                "the selected checks changed while the run waited"
            );
            assert_eq!(selection, ["t"]);
        }
    }

    #[test]
    fn an_extra_selected_check_warns_in_run_and_refuses_in_gate() {
        let run_plan = target_plan(None);
        let mut selection = vec!["a.unit".into(), "b.unit".into(), "c.unit".into()];
        let mut warnings = Vec::new();
        assert!(Role::select(Some(&run_plan), &mut selection, &mut warnings).is_ok());
        assert_eq!(selection, ["b.unit"]);
        assert_eq!(warnings.len(), 1);
        assert_eq!(warnings[0].code.id, lint_code::INPUT_CHANGED.id);
        assert!(
            warnings[0].cause.contains("c.unit"),
            "{}",
            warnings[0].cause
        );

        let gate_plan = target_plan(Some(1000));
        let mut selection = vec!["a.unit".into(), "b.unit".into(), "c.unit".into()];
        let mut warnings = Vec::new();
        let Err(failure) = Role::select(Some(&gate_plan), &mut selection, &mut warnings) else {
            panic!("a gate worker accepted an extra selected check");
        };
        assert_eq!(failure.0[0].code.id, code::CANNOT_START.id);
        assert!(warnings.is_empty());

        let mut missing = vec!["a.unit".into()];
        let Err(failure) = Role::select(Some(&run_plan), &mut missing, &mut warnings) else {
            panic!("a run worker accepted a missing target");
        };
        assert_eq!(failure.0[0].code.id, lint_code::INPUT_CHANGED.id);
        assert!(
            failure.0[0].cause.contains("b.unit")
                && failure.0[0].cause.contains("no longer selected"),
            "{}",
            failure.0[0].cause
        );
    }
}
