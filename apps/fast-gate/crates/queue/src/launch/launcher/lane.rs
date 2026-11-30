//! Keep the admission guard in the launcher while workers read startup state.

use super::{Call, ExecProof, Pending, Resources, Stage, Store, start_fault};
use crate::{
    bounded_io::MonotonicDeadline,
    launch::{
        ack::{StartNote, StartNotes},
        ack_name, lane_start,
    },
    scope::SliceOwnership,
    store::reservation::Move,
};
use fast_gate_diag::{Result as GateResult, codes::queue as code};
use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

impl Call {
    pub(super) fn prepare_lane(
        &self,
        store: &Store,
        asked: &Arc<AtomicBool>,
        temp_root: Option<&Path>,
        cutoff: MonotonicDeadline,
    ) -> Result<Option<Resources>, String> {
        let a = store.lock_for_lane(cutoff).map_err(|d| d.cause)?;
        let (this, snapshot, signal) = (self.clone(), store.clone(), Arc::clone(asked));
        let inputs = lane_start::read(
            store.root(),
            "checked before lane attachment",
            cutoff,
            move || {
                let Some(record) = this.start_registration(&snapshot, &signal)? else {
                    return Ok(None);
                };
                let owner = this.prepare_owned(&snapshot).map_err(start_fault)?;
                Ok(Some((record, owner)))
            },
        )
        .map_err(|d| d.cause)?;
        a.release().map_err(|e| e.to_string())?;
        let Some((record, owner)) = inputs else {
            return Ok(None);
        };
        let (this, snapshot, signal) = (self.clone(), store.clone(), Arc::clone(asked));
        let temp_root = temp_root.map(Path::to_path_buf);
        let opening = cutoff.instant().ok_or("lane cutoff is out of range")?;
        lane_start::read(
            store.root(),
            "prepared for lane attachment",
            cutoff,
            move || {
                this.prepare_resources(
                    &snapshot,
                    &signal,
                    record,
                    owner,
                    temp_root.as_deref(),
                    opening,
                )
                .map_err(start_fault)
            },
        )
        .map_err(|d| d.cause)
    }

    pub(super) fn grant_lane(
        &self,
        store: &Store,
        asked: &Arc<AtomicBool>,
        pending: Pending,
        scope_owner: &SliceOwnership,
        notes: &mut StartNotes<'_>,
        cutoff: MonotonicDeadline,
    ) -> Result<Option<ExecProof>, String> {
        let limit = self.startup.memory.deadline().map_err(|d| d.cause)?;
        let a = crate::launch::check_start(
            limit,
            true,
            |_| {
                let attempt = self.check_lane(store, asked, scope_owner, notes, cutoff);
                if let Err(d) = &attempt
                    && d.code.id == code::WOULD_WAIT.id
                {
                    notes.blocked(&d.cause)?;
                }
                attempt
            },
            || Ok(()),
        )
        .map_err(|d| d.cause)?;
        let Some(a) = a else { return Ok(None) };
        if asked.load(Ordering::Relaxed) {
            return Ok(None);
        }
        let a = self
            .update_lane_reservation(store, a, Move::Authorize, cutoff)
            .map_err(|d| d.cause)?;
        cutoff.time_left().map_err(|e| e.to_string())?;
        if asked.load(Ordering::Relaxed) {
            return Ok(None);
        }
        let proof = pending.authorize().map_err(|e| e.to_string())?;
        a.release().map_err(|e| e.to_string())?;
        Ok(Some(proof))
    }

    fn check_lane(
        &self,
        store: &Store,
        asked: &Arc<AtomicBool>,
        scope_owner: &SliceOwnership,
        notes: &mut StartNotes<'_>,
        cutoff: MonotonicDeadline,
    ) -> GateResult<Option<lane_start::HeldAdmission>> {
        let (snapshot, registration) = (store.clone(), self.registration.clone());
        let disk = Arc::new(lane_start::read(
            store.root(),
            "sampled before lane start",
            cutoff,
            move || snapshot.disk_observation(&registration),
        )?);
        let deadline = cutoff
            .instant()
            .ok_or_else(super::super::watch::clock_limit)?;
        crate::bounded_io::within_cutoff(Some(cutoff), || {
            store.verify_output_inputs(&self.registration, crate::store::InputCheck::Handoff)
        })?;
        let job = store.stage_job_gate(&self.registration, ack_name(&self.ack), deadline)?;
        let a = store.lock_for_lane(cutoff)?;
        let Some(a) = self.sample_lane_reservation(store, a, &disk, asked, cutoff)? else {
            return Ok(None);
        };
        let (this, snapshot, signal, owner) = (
            self.clone(),
            store.clone(),
            Arc::clone(asked),
            scope_owner.clone(),
        );
        let attempt = lane_start::read(
            store.root(),
            "checked under lane admission",
            cutoff,
            move || {
                let Some(record) = this.start_registration(&snapshot, &signal)? else {
                    return Ok(None);
                };
                let attachment = if record.stage == Stage::Launching {
                    let running = this.attach_record(&snapshot, record, &owner)?;
                    Some(snapshot.launch_update(&this.registration.run, &running)?)
                } else {
                    None
                };
                Ok(Some(attachment))
            },
        )?;
        let Some(attachment) = attempt else {
            return Ok(None);
        };
        notes.publish(StartNote::Authorizing)?;
        let confirm = attachment.is_some();
        let a = if confirm || job.is_some() {
            let (snapshot, ack) = (store.clone(), self.ack.clone());
            let (a, installed) =
                lane_start::write_updates(store.root(), cutoff, attachment, a, move |a| {
                    if confirm {
                        snapshot.confirm_monitor(a, ack_name(&ack))?;
                    }
                    job.map(|job| snapshot.commit_open_handoff(a, job))
                        .transpose()
                })?;
            if let Some(installed) = installed {
                a.release()
                    .map_err(|why| crate::store::io(store.root(), "unlocked", &why))?;
                installed.sync()?;
                store.lock_for_lane(cutoff)?
            } else {
                a
            }
        } else {
            a
        };
        self.sample_lane_reservation(store, a, &disk, asked, cutoff)
    }

    fn sample_lane_reservation(
        &self,
        store: &Store,
        a: lane_start::HeldAdmission,
        disk: &Arc<crate::disk::ProbeSet>,
        asked: &Arc<AtomicBool>,
        cutoff: MonotonicDeadline,
    ) -> GateResult<Option<lane_start::HeldAdmission>> {
        let (snapshot, this, disk, signal) = (
            store.clone(),
            self.clone(),
            Arc::clone(disk),
            Arc::clone(asked),
        );
        let checked = lane_start::read(
            store.root(),
            "sampled for lane handoff",
            cutoff,
            move || {
                if this.start_registration(&snapshot, &signal)?.is_none() {
                    return Ok(None);
                }
                let selection = this
                    .watch
                    .as_ref()
                    .map(|watch| snapshot.assess_handoff(&this.registration, watch, &disk))
                    .transpose()?;
                Ok(Some(selection))
            },
        )?;
        let Some(selection) = checked else {
            return Ok(None);
        };
        let Some(selection) = selection else {
            return Ok(Some(a));
        };
        let a = if let Some(event) = selection.event {
            self.update_lane_reservation(store, a, event, cutoff)?
        } else {
            a
        };
        match selection.wait {
            Some(wait) => Err(wait),
            None => Ok(Some(a)),
        }
    }

    fn update_lane_reservation(
        &self,
        store: &Store,
        a: lane_start::HeldAdmission,
        event: Move,
        cutoff: MonotonicDeadline,
    ) -> GateResult<lane_start::HeldAdmission> {
        let (snapshot, registration) = (store.clone(), self.registration.clone());
        let update = lane_start::read(
            store.root(),
            "checked for lane reservation",
            cutoff,
            move || {
                snapshot
                    .reservation_update(&registration, event, cutoff.instant())?
                    .map(|record| snapshot.launch_update(&registration.run, &record))
                    .transpose()
            },
        )?;
        match update {
            Some(update) => {
                lane_start::write_updates(store.root(), cutoff, [update], a, |_| Ok(()))
                    .map(|(a, ())| a)
            }
            None => Ok(a),
        }
    }
}
