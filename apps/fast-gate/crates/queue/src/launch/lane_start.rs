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

pub(super) struct Update<'a> {
    pub store: &'a Store,
    pub registration: &'a Registration,
    pub ack: &'a str,
    pub slice: &'a Slice,
    pub cutoff: MonotonicDeadline,
}

impl Update<'_> {
    pub(super) fn apply(self, owned: Option<SliceOwnership>) -> Result<bool> {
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
        let stall = bounded_io::stalls::take(if owned.is_some() {
            bounded_io::stalls::Point::ConfirmCheck
        } else {
            bounded_io::stalls::Point::AdmissionCheck
        });
        let updates = read(store.root(), "checked under admission", cutoff, move || {
            #[cfg(test)]
            bounded_io::stalls::hold(stall);
            build_updates(&snapshot, &reg, &slice, &ack, owned)
        })?;
        let Some(updates) = updates else {
            return Ok(false);
        };
        write_updates(store.root(), cutoff, updates, a, |_| Ok(()))?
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
    owned: Option<SliceOwnership>,
) -> Result<Option<[RecordBytes; 2]>> {
    let mut record = store.registered_launch(registration)?;
    if store.cancelled(registration)? {
        return Ok(None);
    }
    let ownership = match owned {
        None if record.stage == Stage::Admitted => {
            store.check_lane_registration(registration)?;
            record.stage = Stage::Launching;
            record.ack = Some(ack.to_owned());
            SliceOwnership::claim(ack)
        }
        Some(owned) if record.stage == Stage::Launching && record.ack.as_deref() == Some(ack) => {
            record.slice = Some(slice.name.clone());
            record.slice_dir = Some(slice.dir());
            record.scope = Some(slice.scope.clone());
            record.slice_ownership = owned.clone();
            owned
        }
        _ => return Err(launched_already(&registration.run, record.stage)),
    };
    Ok(Some([
        store.launch_update(&registration.run, &record)?,
        store.monitor_update(registration, ack, slice, ownership)?,
    ]))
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

pub(super) fn write_updates<const N: usize>(
    root: &Path,
    cutoff: MonotonicDeadline,
    updates: [RecordBytes; N],
    admission: HeldAdmission,
    finish: impl FnOnce(&Admission) -> Result<()> + Send + 'static,
) -> Result<HeldAdmission> {
    #[cfg(test)]
    let stall = bounded_io::stalls::take(bounded_io::stalls::Point::StageWrite);
    let stages = bounded_io::write_before(cutoff, move || {
        #[cfg(test)]
        bounded_io::stalls::hold(stall);
        let mut stages = Vec::with_capacity(updates.len());
        for (path, bytes) in updates {
            stages.push((stage(&path, &bytes, cutoff)?, path));
        }
        Ok(stages)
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
