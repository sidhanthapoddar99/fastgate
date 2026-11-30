//! Reconcile reservations and grants abandoned by a coordinator.

use super::{Admission, Close, Invocation, JobLedger, Phase, boot_id, read_small, refused};
use crate::jobs::lifecycle::{Job, Move, Phase as JobPhase, Recovery};
use crate::model::RunId;
use crate::store::job_record::pristine_launch;
use crate::store::{Liveness, Store, entries};
use fast_gate_diag::Result;

impl JobLedger {
    /// A fresh maintainer closes dead coordinators. Each invocation is checked again under
    /// admission. A damaged record can only stall its own invocation.
    pub(in crate::store) fn recover_closed(&self) {
        let Ok(paths) = entries::list_where(self.root(), |p| {
            p.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("invocation-") && name.ends_with(".json"))
        }) else {
            return;
        };
        for path in paths {
            let Ok(Some(bytes)) = read_small(&path) else {
                continue;
            };
            let Ok(snapshot) = serde_json::from_slice::<Invocation>(&bytes) else {
                continue;
            };
            if path == self.invocation_path(&snapshot.registration.run)
                && self.needs_recovery(&snapshot).unwrap_or(false)
            {
                let _ = self.recover_one(&snapshot);
            }
        }
    }

    pub(in crate::store) fn needs_recovery(&self, invocation: &Invocation) -> Result<bool> {
        match invocation.phase() {
            Phase::Open => Ok(invocation.boot != boot_id()? || !self.coordinator_live(invocation)?),
            Phase::Closing(_) => Ok(true),
            Phase::Drained => Ok(false),
        }
    }

    fn recover_one(&self, snapshot: &Invocation) -> Result<()> {
        let a = self.admission()?;
        let mut invocation = self.stored_invocation(&snapshot.registration)?;
        if self.needs_recovery(&invocation)? {
            if invocation.boot != boot_id()? || !self.coordinator_live(&invocation)? {
                self.close_record(&mut invocation, Close::CoordinatorLost)?;
            }
            self.drain_record(&a, &mut invocation)?;
        }
        Ok(())
    }

    pub(super) fn drain_record(&self, a: &Admission, invocation: &mut Invocation) -> Result<()> {
        let store = self.store()?;
        let mut pending = None;
        for id in invocation.jobs() {
            if !self.settle_member(a, &store, invocation, id)? {
                pending.get_or_insert(id);
            }
        }
        if let Some(id) = pending {
            return Err(refused(
                id,
                "its invocation still owns live or unsettled work",
            ));
        }
        if self.holds_outputs(&invocation.registration)? {
            return Err(refused(
                &invocation.registration.run,
                "its shared outputs still hold backing",
            ));
        }
        if invocation.advance(super::Move::Drained) {
            self.write_invocation(invocation)?;
        }
        Ok(())
    }

    fn settle_member(
        &self,
        a: &Admission,
        store: &Store,
        invocation: &Invocation,
        id: &RunId,
    ) -> Result<bool> {
        let lease = store.lease_path(id);
        match store.lease_liveness(&lease) {
            Liveness::Dead => store.reclaim(a, &[lease])?,
            Liveness::Gone => {}
            Liveness::Alive | Liveness::Retiring | Liveness::Unknown(_) => return Ok(false),
        }
        match entries::liveness(&store.ticket_path(id)) {
            Liveness::Gone | Liveness::Dead => {}
            _ => return Ok(false),
        }
        let registration = &invocation.registration;
        let Some(job) = self.stored_job(id)? else {
            // Membership was published before the job. No payload can exist without its job,
            // a physical grant and a verified launch. Do not infer this across damaged records.
            if invocation.phase() == &Phase::Open || store.launch_record(id)?.is_some() {
                return Ok(false);
            }
            let path = self.job_path(id);
            let mut missing = Job::new(
                id.clone(),
                registration.clone(),
                String::new(),
                invocation.boot.clone(),
                0,
            );
            missing.advance(
                Move::Close("the coordinator stopped before publishing this job".into()),
                0,
            );
            return publish_missing(&path, &missing);
        };
        if job.invocation() != registration || !job.on_boot(&invocation.boot) {
            return Err(refused(id, "its job record belongs to another invocation"));
        }
        if job.result().is_some() {
            return Ok(true);
        }
        if invocation.phase() == &Phase::Open && job.live() {
            return Ok(false);
        }
        self.settle_unpublished(a, store, job)
    }

    fn settle_unpublished(&self, a: &Admission, store: &Store, job: Job) -> Result<bool> {
        let id = job.id();
        let launch = store.launch_record(id)?;
        let publishing;
        let event = match job.phase() {
            JobPhase::Blocked | JobPhase::Waiting if launch.is_none() => {
                Move::Close("its queue wait ended before grant".into())
            }
            JobPhase::Publishing(grant) => {
                if let Some(record) = launch
                    && (!pristine_launch(&record, &grant.registration)
                        || !record
                            .boot_id
                            .as_deref()
                            .is_some_and(|boot| job.on_boot(boot)))
                {
                    return Ok(false);
                }
                publishing = grant.registration.clone();
                Move::Recover(&publishing, Recovery::UnpublishedLaunch)
            }
            _ => return Ok(false),
        };
        self.move_record(a, job, event)?;
        Ok(true)
    }
}

fn publish_missing(path: &std::path::Path, job: &Job) -> Result<bool> {
    super::publish_new(path, &super::encode(path, job)?)?;
    Ok(true)
}
