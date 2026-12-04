//! Publishing: one writer's batch becomes one new segment in the generation the store opened. The
//! segment is written under a temporary name, flushed, renamed in without replacing anything, and
//! its folder flushed. A batch that imports evidence can serialize its final cut with mark writes.

use super::batch::{Batch, Entry};
use crate::disk::file::{self, Step};
use crate::disk::ids;
use crate::disk::layout::segment_name;
use crate::error::{At, not_stored};
use crate::{Attempt, Store};
use fastgate_segment::{SegmentId, SegmentWriter};
use std::cell::Cell;
use std::collections::HashSet;
use std::fs::File;
use std::io::{self, BufWriter};

/// What a publication wrote.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Published {
    pub id: SegmentId,
    /// The segment's file name in `seg/`.
    pub name: String,
    pub records: u64,
    pub bytes: u64,
}

impl Store {
    /// Publishes `batch` as one new segment when there is room. Empty batches and pressure skip it.
    ///
    /// Begin each attempt before running the work. Each pass in `batch` must have a matching
    /// active attempt from this store. Borrowing the attempts keeps them open through publication.
    /// End them after publication or after their refusals are durable. A batch of candidate
    /// shapes alone needs no attempts.
    pub fn publish(
        &self,
        batch: &Batch,
        attempts: &[&Attempt<'_>],
    ) -> fastgate_diag::Result<Option<Published>> {
        self.publish_stepped(batch, attempts, &mut |_| {})
    }

    /// [`Store::publish`], calling `step` at each point of the write, so a test can stop a writer
    /// there and prove what a reader then sees.
    #[doc(hidden)]
    pub fn publish_stepped(
        &self,
        batch: &Batch,
        attempts: &[&Attempt<'_>],
        step: &mut dyn FnMut(Step),
    ) -> fastgate_diag::Result<Option<Published>> {
        self.publish_checked(batch, attempts, step, None)
    }

    /// When supplied, checks imported evidence after flushing the segment and under
    /// the same mark lock that covers installing its final name.
    pub fn publish_checked(
        &self,
        batch: &Batch,
        attempts: &[&Attempt<'_>],
        step: &mut dyn FnMut(Step),
        check: Option<&mut dyn FnMut() -> fastgate_diag::Result<()>>,
    ) -> fastgate_diag::Result<Option<Published>> {
        if batch.is_empty() {
            return Ok(None);
        }
        self.check_attempts(batch, attempts)?;
        if !self.segment_fits(1)? {
            return Ok(None);
        }
        self.publish_entries(
            &batch.entries(self.signer(), self.generation())?,
            step,
            check,
        )
    }

    fn publish_entries(
        &self,
        entries: &[Entry],
        step: &mut dyn FnMut(Step),
        check: Option<&mut dyn FnMut() -> fastgate_diag::Result<()>>,
    ) -> fastgate_diag::Result<Option<Published>> {
        let folder = &self.live.segments;
        let random = ids::random_id().at(folder.path(), "given a segment ID")?;
        let id = SegmentId(random);
        let name = || segment_name(ids::now_ms(), &random);
        let bytes = Cell::new(0);
        let fill = |file: &mut File| {
            bytes.set(write_segment(file, id, self.generation(), entries)?);
            Ok(())
        };
        let admit = || {
            if !storage_io(self.segment_fits(bytes.get()))? {
                return Ok(None);
            }
            let guard = if let Some(check) = check {
                let guard = storage_io(self.lock_marks())?;
                storage_io(check())?;
                Some(guard)
            } else {
                None
            };
            Ok(Some(guard))
        };
        let name = file::publish_new_if(folder, name, fill, admit, step)
            .at(folder.path(), "published to")?;
        if name.is_some() {
            crate::cap::request_segment_maintenance();
        }
        Ok(name.map(|name| Published {
            id,
            name,
            records: entries.len() as u64,
            bytes: bytes.get(),
        }))
    }

    fn check_attempts(
        &self,
        batch: &Batch,
        attempts: &[&Attempt<'_>],
    ) -> fastgate_diag::Result<()> {
        let mut active = HashSet::with_capacity(attempts.len());
        for attempt in attempts {
            if !attempt.belongs_to(self) {
                return Err(not_stored("an attempt belongs to a different store handle"));
            }
            active.insert(*attempt.weak());
        }
        for pass in batch.passes() {
            if !active.contains(&pass.weak) {
                return Err(not_stored(format!(
                    "recipe {} has no active attempt",
                    pass.weak
                )));
            }
        }
        for event in batch.clean_events() {
            if !attempts
                .iter()
                .any(|attempt| attempt.weak() == &event.weak && attempt.id() == event.attempt)
            {
                return Err(not_stored("a clean hedge has no matching active attempt"));
            }
        }
        Ok(())
    }
}

fn storage_io<T>(result: fastgate_diag::Result<T>) -> io::Result<T> {
    result.map_err(|error| io::Error::other(error.cause))
}

fn write_segment(
    file: &mut File,
    id: SegmentId,
    generation: u64,
    entries: &[Entry],
) -> io::Result<u64> {
    let sink = BufWriter::with_capacity(1 << 16, file);
    let mut writer = SegmentWriter::new(sink, id, generation).map_err(super::io_error)?;
    for entry in entries {
        writer
            .push(entry.kind, entry.key.as_bytes(), &entry.bytes)
            .map_err(super::io_error)?;
    }
    Ok(writer.finish().map_err(super::io_error)?.bytes)
}
