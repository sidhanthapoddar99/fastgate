//! The dated memo: from a stamp to the content digest a guarded read proved for it, with the
//! moment the entry was made on this boot's clock.
//!
//! A file is credited to a run when its stamp after the run has an entry made before the run
//! started: the stamp was settled when the entry was made, so an equal stamp later means no
//! change in between, and the run lies inside that span.

use crate::{GuardedRead, Kind, LeaseProof, Moment, Refused, Stamp};
use std::collections::{HashMap, HashSet};

/// Size of a stored digest and its time on this boot.
pub const MEMO_ENTRY_LEN: usize = 56;

/// One memo entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemoEntry {
    digest: [u8; 32],
    made: Moment,
    lease: LeaseProof,
}

impl MemoEntry {
    pub fn digest(&self) -> &[u8; 32] {
        &self.digest
    }

    /// When the guarded read behind the entry was proved.
    pub fn made(&self) -> Moment {
        self.made
    }

    /// The digest and when it was observed. Stored entries do not carry a live read lease.
    pub fn encode(&self) -> [u8; MEMO_ENTRY_LEN] {
        let mut bytes = [0; MEMO_ENTRY_LEN];
        bytes[..32].copy_from_slice(&self.digest);
        bytes[32..].copy_from_slice(&self.made.encode());
        bytes
    }

    /// Whether a lease guarded that read. Without one, credit from this entry is operational.
    pub fn lease(&self) -> LeaseProof {
        self.lease
    }
}

/// Entries come only from guarded reads, so each one names a settled stamp.
#[derive(Debug, Default)]
pub struct Memo {
    entries: HashMap<Stamp, MemoEntry>,
    poisoned: HashSet<Stamp>,
}

impl Memo {
    pub fn new() -> Self {
        Self::default()
    }

    /// Records a guarded read. The earliest entry for a stamp is kept, because it credits the
    /// most runs. Two reads of one stamp that gave different bytes mean the stamp did not track
    /// the content, so the stamp is dropped for good and the second read is refused as changed.
    pub fn record(&mut self, read: &GuardedRead) -> Result<(), Refused> {
        self.insert(
            *read.stamp(),
            MemoEntry {
                digest: *read.digest(),
                made: read.made(),
                lease: read.lease(),
            },
        )
    }

    /// Load a prior guarded read from an authenticated store. An old boot or a future
    /// date cannot establish this stamp's contents. Conflicting digests poison the stamp.
    pub fn restore(
        &mut self,
        stamp: Stamp,
        bytes: &[u8; MEMO_ENTRY_LEN],
        before: &Moment,
    ) -> Result<(), Refused> {
        let made = Moment::decode(bytes[32..].try_into().expect("memo moment"));
        if stamp.kind() != Kind::File || !made.is_before(before) {
            return Ok(());
        }
        self.insert(
            stamp,
            MemoEntry {
                digest: bytes[..32].try_into().expect("memo digest"),
                made,
                lease: LeaseProof::Unavailable,
            },
        )
    }

    fn insert(&mut self, stamp: Stamp, entry: MemoEntry) -> Result<(), Refused> {
        if self.poisoned.contains(&stamp) {
            return Err(Refused::Changed);
        }
        match self.entries.get(&stamp) {
            Some(known) if known.digest != entry.digest => {
                self.entries.remove(&stamp);
                self.poisoned.insert(stamp);
                Err(Refused::Changed)
            }
            Some(known) if !entry.made.is_before(&known.made) => Ok(()),
            _ => {
                self.entries.insert(stamp, entry);
                Ok(())
            }
        }
    }

    pub fn get(&self, stamp: &Stamp) -> Option<&MemoEntry> {
        self.entries.get(stamp)
    }

    /// The entry for `stamp` when it was made strictly before `start` on the same boot: the
    /// credit rule for a file read during a run that started at `start`.
    pub fn made_before(&self, stamp: &Stamp, start: &Moment) -> Option<&MemoEntry> {
        self.get(stamp).filter(|entry| entry.made.is_before(start))
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stamp() -> Stamp {
        Stamp::of(std::fs::File::open("/proc/self/exe").unwrap()).unwrap()
    }

    #[test]
    fn two_reads_of_one_stamp_with_different_bytes_poison_it() {
        let stamp = stamp();
        let made = Moment::at([1; 16], 5);
        let mut memo = Memo::new();
        memo.record(&GuardedRead::with(stamp, [1; 32], made))
            .unwrap();
        assert_eq!(
            memo.record(&GuardedRead::with(stamp, [2; 32], made)),
            Err(Refused::Changed)
        );
        assert!(memo.get(&stamp).is_none());
        assert_eq!(
            memo.record(&GuardedRead::with(stamp, [1; 32], made)),
            Err(Refused::Changed),
            "a poisoned stamp never comes back"
        );
    }

    #[test]
    fn a_stored_digest_requires_the_same_boot_and_an_earlier_date() {
        let stamp = stamp();
        let mut saved = Memo::new();
        saved
            .record(&GuardedRead::with(stamp, [1; 32], Moment::at([4; 16], 6)))
            .unwrap();
        let bytes = saved.get(&stamp).unwrap().encode();
        let mut loaded = Memo::new();
        for now in [Moment::at([5; 16], 9), Moment::at([4; 16], 6)] {
            loaded.restore(stamp, &bytes, &now).unwrap();
            assert!(loaded.is_empty());
        }
        loaded
            .restore(stamp, &bytes, &Moment::at([4; 16], 7))
            .unwrap();
        let entry = loaded.get(&stamp).unwrap();
        assert_eq!(entry.digest(), &[1; 32]);
        assert_eq!(entry.lease(), LeaseProof::Unavailable);
    }

    #[test]
    fn the_earliest_entry_is_kept_and_credit_needs_the_same_boot() {
        let stamp = stamp();
        let mut memo = Memo::new();
        memo.record(&GuardedRead::with(stamp, [1; 32], Moment::at([1; 16], 5)))
            .unwrap();
        memo.record(&GuardedRead::with(stamp, [1; 32], Moment::at([1; 16], 50)))
            .unwrap();
        assert_eq!(memo.get(&stamp).unwrap().made(), Moment::at([1; 16], 5));
        assert!(memo.made_before(&stamp, &Moment::at([1; 16], 6)).is_some());
        assert!(memo.made_before(&stamp, &Moment::at([1; 16], 5)).is_none());
        assert!(memo.made_before(&stamp, &Moment::at([2; 16], 60)).is_none());
    }
}
