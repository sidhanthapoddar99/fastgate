//! The protected launch's pre-authorization queue transaction.

use super::{Stage, launched_already};
use crate::{
    bounded_io::{self, MonotonicDeadline},
    lease::Lease,
    model::Registration,
    scope::{Slice, SliceOwnership},
    store::{self, Admission, Store},
};
use fast_gate_diag::Result;
use std::{
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

pub(super) fn cap(lease: &Lease, cutoff: MonotonicDeadline) -> Result<u64> {
    let bounds = lease.record().ticket.bounds.clone();
    let cap = lease.memory();
    #[cfg(test)]
    let stall = bounded_io::stalls::take(bounded_io::stalls::Point::CapProbe);
    read(
        lease.store.root(),
        "checked for its launch cap",
        cutoff,
        move || {
            #[cfg(test)]
            bounded_io::stalls::hold(stall);
            crate::machine::cgroup::verify_grant(&bounds, cap)?;
            Ok(cap)
        },
    )
}

pub(super) type RecordBytes = (PathBuf, Vec<u8>);

#[derive(Clone, Copy)]
pub(super) struct Update<'a> {
    pub store: &'a Store,
    pub registration: &'a Registration,
    pub ack: &'a str,
    pub slice: &'a Slice,
    pub cutoff: MonotonicDeadline,
}

pub(super) enum Phase {
    Mark,
    Monitor(SliceOwnership),
    Confirm(SliceOwnership),
}

impl Update<'_> {
    pub(super) fn apply(self, phase: Phase) -> Result<bool> {
        let Self {
            store,
            registration,
            slice,
            ack,
            cutoff,
        } = self;
        let a = admission(store, cutoff)?;
        let (snapshot, reg, slice, ack) = (
            store.clone(),
            registration.clone(),
            slice.clone(),
            ack.to_owned(),
        );
        #[cfg(test)]
        let stall = bounded_io::stalls::take(match phase {
            Phase::Mark => bounded_io::stalls::Point::AdmissionCheck,
            Phase::Monitor(_) => bounded_io::stalls::Point::SubmissionCheck,
            Phase::Confirm(_) => bounded_io::stalls::Point::ConfirmCheck,
        });
        let updates = read(store.root(), "checked under admission", cutoff, move || {
            #[cfg(test)]
            bounded_io::stalls::hold(stall);
            build_updates(&snapshot, &reg, &slice, &ack, phase)
        })?;
        let Some(updates) = updates else {
            return Ok(false);
        };
        write_updates(
            store.root(),
            cutoff,
            updates.into_iter().flatten(),
            a,
            |_| Ok(()),
        )?
        .release()
        .map_err(|e| store::io(store.root(), "unlocked", &e))?;
        Ok(true)
    }
}

fn build_updates(
    store: &Store,
    registration: &Registration,
    slice: &Slice,
    ack: &str,
    phase: Phase,
) -> Result<Option<[Option<RecordBytes>; 2]>> {
    let mut record = store.registered_launch(registration)?;
    if store.cancelled(registration)? {
        return Ok(None);
    }
    let registered = record.stage == Stage::Launching && record.ack.as_deref() == Some(ack);
    let (update, ownership) = match phase {
        Phase::Mark if record.stage == Stage::Admitted => {
            store.check_lane_registration(registration)?;
            record.stage = Stage::Launching;
            record.ack = Some(ack.to_owned());
            (true, SliceOwnership::claim(ack))
        }
        Phase::Monitor(owned) if registered => (false, owned),
        Phase::Confirm(owned) if registered => {
            record.slice = Some(slice.name.clone());
            record.slice_dir = Some(slice.dir());
            record.scope = Some(slice.scope.clone());
            record.slice_ownership = owned.clone();
            (true, owned)
        }
        _ => return Err(launched_already(&registration.run, record.stage)),
    };
    let launch = update
        .then(|| store.launch_update(&registration.run, &record))
        .transpose()?;
    let monitor = store.monitor_update(registration, ack, slice, ownership)?;
    Ok(Some([launch, Some(monitor)]))
}

pub(super) fn admission(store: &Store, cutoff: MonotonicDeadline) -> Result<HeldAdmission> {
    let saved = store.clone();
    bounded_io::lock_before(cutoff, move || {
        Ok(saved.lock_for_lane(cutoff).map(|a| HeldAdmission(Some(a))))
    })
    .map_err(|e| store::io(store.root(), "locked for launch", &e))?
}

pub(super) struct HeldAdmission(Option<Admission>);

impl HeldAdmission {
    pub(super) fn release(mut self) -> io::Result<()> {
        self.0.take().expect("held admission").release()
    }
}

impl Drop for HeldAdmission {
    fn drop(&mut self) {
        if let Some(a) = self.0.take() {
            let _ = a.release();
        }
    }
}

pub(super) fn read<T: Send + 'static>(
    path: &Path,
    operation: &str,
    cutoff: MonotonicDeadline,
    work: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    bounded_io::read_before(cutoff, || Ok(work())).map_err(|e| store::io(path, operation, &e))?
}

pub(super) fn write_updates(
    root: &Path,
    cutoff: MonotonicDeadline,
    updates: impl IntoIterator<Item = RecordBytes> + Send + 'static,
    admission: HeldAdmission,
    finish: impl FnOnce(&Admission) -> Result<()> + Send + 'static,
) -> Result<HeldAdmission> {
    #[cfg(test)]
    let stall = bounded_io::stalls::take(bounded_io::stalls::Point::StageWrite);
    let stages = bounded_io::write_before(cutoff, move || {
        #[cfg(test)]
        bounded_io::stalls::hold(stall);
        updates
            .into_iter()
            .map(|(path, bytes)| Ok((stage(&path, &bytes, cutoff)?, path)))
            .collect::<io::Result<Vec<_>>>()
    })
    .map_err(|e| store::io(root, "staged for launch", &e))?;
    let admission = Arc::new(Mutex::new(Some(admission)));
    let worker = Arc::clone(&admission);
    let committed = bounded_io::write_before(cutoff, move || {
        // Only an in-flight canonical rename may retain admission after the caller times out.
        let owned = {
            let mut token = worker
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            cutoff.time_left()?;
            token.take().ok_or(io::ErrorKind::TimedOut)?
        };
        for (file, path) in stages {
            cutoff.time_left()?;
            file.persist(path).map_err(|e| e.error)?;
        }
        cutoff.time_left()?;
        let result = finish(owned.0.as_ref().expect("held admission"));
        Ok(result.map(|()| owned))
    });
    let unused = admission
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take();
    drop(unused);
    committed.map_err(|e| store::io(root, "recorded for launch", &e))?
}

fn stage(
    path: &Path,
    bytes: &[u8],
    cutoff: MonotonicDeadline,
) -> io::Result<tempfile::NamedTempFile> {
    cutoff.time_left()?;
    let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let mut file = tempfile::Builder::new()
        .prefix(".launch-")
        .tempfile_in(parent)?;
    cutoff.time_left()?;
    file.write_all(bytes)?;
    Ok(file)
}
