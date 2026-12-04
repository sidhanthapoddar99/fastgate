//! Bounded maintenance of the project's immutable segment and seal files.

mod graph;
mod inventory;
mod merge;
#[cfg(test)]
mod tests;
mod transaction;

pub(crate) use transaction::MergeCut;

use crate::disk::Folder;
use crate::disk::layout::{SEALS, SEGMENTS, generation_folder, is_seal_name, is_segment_name};
use crate::disk::{generation, layout};
use crate::error::At;
use crate::{PROJECT_CAP_BYTES, Store, sweep};
use rustix::fs::{self, AtFlags, FlockOperation};
use rustix::io::Errno;
use std::io;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

const GROUP: usize = 8;
pub(crate) const SEGMENT_PRESSURE: usize = crate::MAX_SEGMENTS / 2;
const SMALL: u64 = 4 << 20;
const MEDIUM: u64 = 32 << 20;
use crate::cap::MAX_SEGMENT_BYTES as LARGE;

/// A preview, an explicit prune, or the bounded work allowed at the end of a real run.
#[derive(Clone, Copy)]
pub enum Maintenance {
    Preview,
    Apply,
    Automatic(Instant),
    /// Give a publishing gate room before the next scheduled prune.
    SegmentPressure(Instant),
}

/// What a maintenance pass did, or what it would do in a preview.
#[derive(Default, Debug)]
pub struct Maintained {
    pub segments_removed: u64,
    pub segments_written: u64,
    pub seals_removed: u64,
    pub bytes_reclaimed: u64,
    /// Recognized shared cache bytes above the cap, when maintenance could measure them.
    pub excess_bytes: Option<u64>,
    pub busy: bool,
}

impl Maintenance {
    pub(crate) fn applies(self) -> bool {
        !matches!(self, Self::Preview)
    }

    pub(crate) fn checkpoint(self) -> io::Result<()> {
        if self.deadline().is_some_and(|until| Instant::now() >= until) {
            return Err(io::ErrorKind::TimedOut.into());
        }
        Ok(())
    }

    pub(crate) fn deadline(self) -> Option<Instant> {
        match self {
            Self::Automatic(until) | Self::SegmentPressure(until) => Some(until),
            Self::Preview | Self::Apply => None,
        }
    }
}

impl Store {
    /// Sweeps stale seals and compacts the project tree using the caller's retained results bytes.
    /// If another maintenance operation owns the project lock, returns immediately.
    pub fn maintain(
        &self,
        results_bytes: u64,
        mode: Maintenance,
        now: SystemTime,
    ) -> fastgate_diag::Result<Maintained> {
        let mut outcome = Maintained::default();
        match maintain(self, results_bytes, mode, now, &mut outcome) {
            Err(e) if e.kind() == io::ErrorKind::TimedOut => Ok(outcome),
            result => result.at(self.path(), "maintained").map(|()| outcome),
        }
    }
}

fn maintain(
    store: &Store,
    results_bytes: u64,
    mode: Maintenance,
    now: SystemTime,
    out: &mut Maintained,
) -> io::Result<()> {
    mode.checkpoint()?;
    let Some(_lock) = try_lock(&store.tree, FlockOperation::NonBlockingLockExclusive)? else {
        out.busy = true;
        return Ok(());
    };
    if store.live_generation().map_err(io::Error::other)? != store.generation() {
        out.busy = true;
        return Ok(());
    }
    if matches!(mode, Maintenance::SegmentPressure(_)) {
        return compact_segment_count(store, mode, now, out);
    }
    retire_inactive(store, mode, out)?;
    transaction::recover(store, mode, out)?;
    let Some(seals) = sweep::collect(store, mode, now, out)? else {
        return Ok(());
    };
    let context = merge::Context {
        store,
        mode,
        now_ms: millis(now),
        seals: &seals,
    };
    compact(&context, results_bytes, out)
}

fn compact(context: &merge::Context<'_>, results: u64, out: &mut Maintained) -> io::Result<()> {
    let mode = context.mode;
    let store = context.store;
    let segments = inventory::list(store, mode)?;
    let bytes = store.bytes_with(|| mode.checkpoint())?;
    let before = if mode.applies() {
        bytes
    } else {
        bytes.saturating_sub(out.bytes_reclaimed)
    };
    let target = PROJECT_CAP_BYTES.saturating_sub(results);
    let reclaimed = out.bytes_reclaimed;
    if before > target && !segments.is_empty() {
        let fixed = before.saturating_sub(inventory::bytes(&segments));
        merge::under_pressure(context, &segments, target.saturating_sub(fixed), LARGE, out)?;
    } else if let Some(group) = inventory::select(&segments, mode) {
        merge::run(context, &group, LARGE, out)?;
    }
    let after = match mode {
        Maintenance::Apply => store.bytes().map_err(io::Error::other)?,
        _ => before.saturating_sub(out.bytes_reclaimed.saturating_sub(reclaimed)),
    };
    out.excess_bytes = Some(
        results
            .saturating_add(after)
            .saturating_sub(PROJECT_CAP_BYTES),
    );
    Ok(())
}

fn compact_segment_count(
    store: &Store,
    mode: Maintenance,
    now: SystemTime,
    out: &mut Maintained,
) -> io::Result<()> {
    if !store.has_segments(SEGMENT_PRESSURE, || mode.checkpoint())? {
        return Ok(());
    }
    transaction::recover(store, mode, out)?;
    // This merge keeps every unexpired pass and its candidate history. Checkout seals are only
    // needed when policy can evict those records, so large seals do not delay a count repair.
    let context = merge::Context {
        store,
        mode,
        now_ms: millis(now),
        seals: &sweep::Names::new(),
    };
    let mut segments = inventory::list(store, mode)?;
    while segments.len() >= SEGMENT_PRESSURE {
        let Some(group) = inventory::select(&segments, mode) else {
            break;
        };
        let before = segments.len();
        merge::run(&context, &group, LARGE, out)?;
        segments = inventory::list(store, mode)?;
        if segments.len() >= before {
            break;
        }
    }
    Ok(())
}

fn retire_inactive(store: &Store, mode: Maintenance, out: &mut Maintained) -> io::Result<()> {
    for number in generation::folders(&store.tree).map_err(io::Error::other)? {
        mode.checkpoint()?;
        if number >= store.generation() {
            continue;
        }
        if let Some(retired) = store.tree.child_if_present(&generation_folder(number))? {
            retire_known(&retired, SEGMENTS, is_segment_name, mode, out)?;
            retire_known(&retired, SEALS, is_seal_name, mode, out)?;
        }
    }
    Ok(())
}

fn retire_known(
    retired: &Folder,
    kind: &str,
    known: fn(&str) -> bool,
    mode: Maintenance,
    out: &mut Maintained,
) -> io::Result<()> {
    let Some(folder) = retired.child_if_present(kind)? else {
        return Ok(());
    };
    for name in folder.names_checked(|| mode.checkpoint())? {
        mode.checkpoint()?;
        if known(&name)
            && let Some(bytes) = folder.file_size(&name)?
            && remove(&folder, &name, mode)?
        {
            out.bytes_reclaimed += bytes;
            if kind == layout::SEGMENTS {
                out.segments_removed += 1;
            } else {
                out.seals_removed += 1;
            }
        }
    }
    Ok(())
}

pub(crate) fn try_lock(folder: &Folder, op: FlockOperation) -> io::Result<Option<Folder>> {
    let held = folder.child(".")?;
    match fs::flock(held.fd(), op) {
        Ok(()) => Ok(Some(held)),
        Err(Errno::WOULDBLOCK) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

pub(crate) fn remove(folder: &Folder, name: &str, mode: Maintenance) -> io::Result<bool> {
    if !mode.applies() {
        return Ok(true);
    }
    match fs::unlinkat(folder.fd(), name, AtFlags::empty()) {
        Ok(()) => Ok(true),
        Err(Errno::NOENT) => Ok(false),
        Err(error) => Err(error.into()),
    }
}

fn millis(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH).map_or(0, |duration| {
        u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
    })
}
