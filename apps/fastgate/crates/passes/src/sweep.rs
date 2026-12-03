//! Reading the pass keys a current checkout's seal protects, and removing stale seals.

use crate::compact::{Maintained, Maintenance, remove, try_lock};
use crate::disk::layout::is_seal_name;
use crate::key::Domain;
use crate::{Checkout, Store};
use fastgate_segment::Seal;
use fastgate_tree::Digest;
use rustix::fs::FlockOperation;
use std::collections::HashMap;
use std::fs::{File, Metadata};
use std::io;
use std::os::unix::fs::MetadataExt;
use std::time::{Duration, SystemTime};

const KEEP: Duration = Duration::from_secs(14 * 24 * 60 * 60);
const AUTOMATIC_SEAL_MAX: u64 = 4 << 20;

pub(crate) type Names = HashMap<Digest, SystemTime>;

pub(crate) fn collect(
    store: &Store,
    mode: Maintenance,
    now: SystemTime,
    out: &mut Maintained,
) -> io::Result<Option<Names>> {
    let folder = &store.live.seals;
    let mut keys = Names::new();
    for name in folder.names_checked(|| mode.checkpoint())? {
        mode.checkpoint()?;
        if !is_seal_name(&name) {
            continue;
        }
        let Some(file) = folder.open_file(&name)? else {
            continue;
        };
        let meta = file.metadata()?;
        match examine(store, &name, &file, &meta, mode, now)? {
            Status::Unused => {}
            Status::Current(seal) => protect(&seal, &mut keys, meta.modified()?, mode)?,
            Status::Stale if retire(store, &name, &meta, mode, out)? => {}
            Status::Stale => return Ok(None),
        }
    }
    Ok(Some(keys))
}

enum Status {
    Unused,
    Current(Box<Seal>),
    Stale,
}

fn examine(
    store: &Store,
    name: &str,
    file: &File,
    meta: &Metadata,
    mode: Maintenance,
    now: SystemTime,
) -> io::Result<Status> {
    if now
        .duration_since(meta.modified()?)
        .is_ok_and(|age| age > KEEP)
    {
        return Ok(Status::Stale);
    }
    if matches!(mode, Maintenance::Automatic(_)) && meta.len() > AUTOMATIC_SEAL_MAX {
        return Err(io::ErrorKind::TimedOut.into());
    }
    let seal = match Seal::read(file, |digest| store.signer().sign(Domain::Seal, digest)) {
        Ok(seal) => seal,
        Err(fastgate_segment::Error::Io(error)) => return Err(error),
        Err(_) => return Ok(Status::Unused),
    };
    let Some(checkout) = Checkout::from_identity(seal.identity()) else {
        return Ok(Status::Unused);
    };
    if checkout.file_name() != name || !checkout.path().is_absolute() {
        return Ok(Status::Unused);
    }
    if checkout.exists()? {
        Ok(Status::Current(Box::new(seal)))
    } else {
        Ok(Status::Stale)
    }
}

fn protect(
    seal: &Seal,
    keys: &mut Names,
    modified: SystemTime,
    mode: Maintenance,
) -> io::Result<()> {
    for index in 0..seal.units() {
        mode.checkpoint()?;
        if let Some(unit) = seal.unit(index) {
            keys.entry(Digest(unit.k))
                .and_modify(|time| *time = (*time).max(modified))
                .or_insert(modified);
        }
    }
    Ok(())
}

fn retire(
    store: &Store,
    name: &str,
    expected: &Metadata,
    mode: Maintenance,
    out: &mut Maintained,
) -> io::Result<bool> {
    let folder = &store.live.seals;
    let Some(_lock) = try_lock(folder, FlockOperation::NonBlockingLockExclusive)? else {
        out.busy = true;
        return Ok(false);
    };
    let Some(file) = folder.open_file(name)? else {
        return Ok(true);
    };
    let current = file.metadata()?;
    if (current.dev(), current.ino()) != (expected.dev(), expected.ino()) {
        out.busy = true;
        return Ok(false);
    }
    if remove(folder, name, mode)? {
        out.seals_removed += 1;
        out.bytes_reclaimed += current.len();
    }
    Ok(true)
}
