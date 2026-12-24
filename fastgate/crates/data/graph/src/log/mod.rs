//! The log: every piece that was written since the last fold, one frame for each. A frame's check
//! sum goes over the frame before it too, so the log ends at the first one that is not whole, and
//! nothing old behind that end can come back.
//!
//! ```text
//! 0      head       written once
//! 4096   marks      `Used`, `Synced`, `Left`: each says that the frames up to a place are there
//! 8192   frames     length, check sum, payload; a length of 0 is the end
//!        zeros      made ahead, so that a sync has no new length to write
//! ```
//!
//! A fold makes the next log beside this one and gives it all frames that are not in its packed
//! file. One write of `Used` then makes it the graph. No sync is needed at that moment: after a
//! power cut the next log is either whole up to that mark, or nobody was told anything that only
//! stands in it, and then the older log is still there.

mod head;
pub(crate) mod news;
pub(crate) mod payload;

use crate::format::disk::Disk;
use crate::{Answer, Trouble};
use head::HEAD;
pub(crate) use head::Head;
use std::path::Path;

const FRAMES: u64 = 8192;
/// Room that is made ahead at once.
const STEP: u64 = 256 << 10;
/// Room that only takes what ends proofs, for the day on which the disk is full.
const KEPT: u64 = 64 << 10;
/// Read at once after the known end.
const AHEAD: usize = 16 << 10;

/// What is noted of a log after its head was written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mark {
    /// It is the graph, and what the log before it had is here up to this place.
    Used = 0,
    /// Up to here all is on the disk, and somebody may have been told so.
    Synced = 1,
    /// The next log is on the disk, and this one is about to be removed.
    Left = 2,
}

impl Mark {
    /// Each has a sector of its own.
    fn place(self) -> u64 {
        4096 + 512 * self as u64
    }
}

pub(crate) struct Log {
    disk: Disk,
    pub(crate) head: Head,
    /// Where the next frame goes.
    pub(crate) end: u64,
    chain: u32,
}

enum Next<'a> {
    Whole(&'a [u8], u32),
    /// It is as long as this, and only a part was read.
    Longer(usize),
    End,
}

fn next_frame(bytes: &[u8], chain: u32) -> Next<'_> {
    let Some((head, rest)) = bytes.split_at_checked(8) else {
        return Next::Longer(8);
    };
    let (len, sum) = head.split_at(4);
    let size = u32::from_le_bytes([len[0], len[1], len[2], len[3]]) as usize;
    if size == 0 {
        return Next::End;
    }
    let Some(payload) = rest.get(..size) else {
        return Next::Longer(8 + size);
    };
    let found = frame_sum(chain, len, payload);
    match found.to_le_bytes() == sum {
        true => Next::Whole(payload, found),
        false => Next::End,
    }
}

fn frame_sum(chain: u32, len: &[u8], payload: &[u8]) -> u32 {
    let mut sum = crc32fast::Hasher::new_with_initial(chain);
    sum.update(len);
    sum.update(payload);
    sum.finalize()
}

impl Log {
    /// A log with nothing in it, which is not in use and not synced.
    pub(crate) fn create(path: &Path, head: Head) -> Answer<Self> {
        let disk = Disk::create(path)?;
        let mut first = head.to_bytes();
        first.resize(FRAMES as usize, 0);
        disk.write(0, &first)?;
        let log = Self {
            disk,
            head,
            end: FRAMES,
            chain: head.chain(),
        };
        log.make_room(FRAMES, KEPT)?;
        Ok(log)
    }

    /// The log at `path`, of which no frame has been read. `None` when there is no file, and
    /// `Some(None)` when it is not in use: a fold is at it, or did not end.
    pub(crate) fn open(path: &Path) -> Answer<Option<Option<Self>>> {
        let Some(disk) = Disk::open(path)? else {
            return Ok(None);
        };
        // The head came to the disk before the mark was made, so without a mark it says nothing.
        if disk.read(Mark::Used.place(), 12)?.iter().all(|b| *b == 0) {
            return Ok(Some(None));
        }
        let Some(head) = Head::read(&disk.read(0, HEAD)?) else {
            return Err(disk.spoiled("its head"));
        };
        Ok(Some(Some(Self {
            disk,
            head,
            end: FRAMES,
            chain: head.chain(),
        })))
    }

    pub(crate) fn path(&self) -> &Path {
        self.disk.path()
    }

    pub(crate) fn spoiled(&self, what: &'static str) -> Trouble {
        self.disk.spoiled(what)
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.end == FRAMES
    }

    pub(crate) fn len(&self) -> u64 {
        self.end - FRAMES
    }

    /// Gives the payload of each frame that was not read yet to `each`.
    ///
    /// Others may be writing. Their frame is not whole until they are done, and then the log simply
    /// ends before it. Only what lies before the mark must be there.
    pub(crate) fn read_on(&mut self, mut each: impl FnMut(&[u8]) -> Option<()>) -> Answer<()> {
        let known = match self.is_empty() {
            true => self.mark(Mark::Used)?.max(self.mark(Mark::Synced)?),
            false => self.mark(Mark::Synced)?,
        };
        let known = known.unwrap_or(FRAMES);
        let mut want = known.saturating_sub(self.end) as usize + AHEAD;
        loop {
            let bytes = self.disk.read(self.end, want)?;
            let mut at = 0;
            let longer = loop {
                match next_frame(&bytes[at..], self.chain) {
                    Next::Whole(payload, chain) => {
                        each(payload).ok_or_else(|| self.disk.spoiled("a piece in the log"))?;
                        at += 8 + payload.len();
                        self.chain = chain;
                    }
                    Next::Longer(len) => break Some(len),
                    Next::End => break None,
                }
            };
            self.end += at as u64;
            // A length can be nonsense from a write that was cut off.
            let whole = |len: &usize| self.disk.len().map(|all| self.end + *len as u64 <= all);
            match longer {
                Some(len) if whole(&len)? => want = len + AHEAD,
                _ => break,
            }
        }
        match self.end < known {
            true => Err(self.disk.spoiled("a piece that was on the disk is gone")),
            false => Ok(()),
        }
    }

    /// Writes one frame for each payload. The caller holds the write lock and has read to the end.
    pub(crate) fn append(&mut self, payloads: &[&[u8]]) -> Answer<()> {
        self.write_frames(payloads, KEPT)
    }

    /// The same, into the room that is kept for a full disk.
    pub(crate) fn append_to_kept_room(&mut self, payload: &[u8]) -> Answer<()> {
        self.write_frames(&[payload], 0)
    }

    fn write_frames(&mut self, payloads: &[&[u8]], kept: u64) -> Answer<()> {
        let (mut out, mut chain) = (Vec::new(), self.chain);
        for payload in payloads {
            let len = u32::try_from(payload.len()).map_err(|_| Trouble::Full)?;
            let len = len.to_le_bytes();
            chain = frame_sum(chain, &len, payload);
            out.extend(len);
            out.extend(chain.to_le_bytes());
            out.extend_from_slice(payload);
        }
        let end = self.end + out.len() as u64;
        // An end behind it, in case that a write that was cut off had come further.
        out.extend([0; 8]);
        self.make_room(end + 8, kept)?;
        self.disk.write(self.end, &out)?;
        (self.end, self.chain) = (end, chain);
        Ok(())
    }

    fn make_room(&self, end: u64, kept: u64) -> Answer<()> {
        let have = self.disk.len()?;
        if end + kept <= have {
            return Ok(());
        }
        if kept == 0 {
            return Err(Trouble::Full);
        }
        let zeros = [0; 64 << 10];
        let want = (end + kept + STEP).next_multiple_of(4096);
        let mut at = have;
        while at < want {
            let part = zeros.len().min((want - at) as usize);
            self.disk.write(at, &zeros[..part])?;
            at += part as u64;
        }
        Ok(())
    }

    fn mark_bytes(&self, end: u64) -> [u8; 12] {
        let mut out = [0; 12];
        out[..8].copy_from_slice(&end.to_le_bytes());
        let sum = frame_sum(self.head.chain(), &[], &out[..8]);
        out[8..].copy_from_slice(&sum.to_le_bytes());
        out
    }

    /// The place that a mark names, or `None` when it was not made.
    pub(crate) fn mark(&self, mark: Mark) -> Answer<Option<u64>> {
        // The reader may meet the writer of the mark in the middle of its twelve bytes.
        for _ in 0..100 {
            let bytes = self.disk.read(mark.place(), 12)?;
            if bytes == [0; 12] || bytes.is_empty() {
                return Ok(None);
            }
            let end = bytes.first_chunk().map_or(0, |b| u64::from_le_bytes(*b));
            if bytes == self.mark_bytes(end) {
                return Ok(Some(end));
            }
            std::thread::yield_now();
        }
        Err(self.disk.spoiled("a mark"))
    }

    /// Whether anything in it was ever confirmed.
    pub(crate) fn is_synced(&self) -> Answer<bool> {
        Ok(self.mark(Mark::Synced)?.is_some())
    }

    /// Notes something about all that was read or written so far.
    pub(crate) fn set(&self, mark: Mark) -> Answer<()> {
        self.disk.write(mark.place(), &self.mark_bytes(self.end))
    }

    /// Brings all that was read or written so far to the disk.
    pub(crate) fn sync(&self) -> Answer<()> {
        if self.disk.sync().is_ok() {
            return Ok(());
        }
        // The system may have dropped what it could not write, and it says so only once. So the
        // frames are written again, and only a sync after that counts.
        self.write_again()?;
        self.disk.sync()
    }

    fn write_again(&self) -> Answer<()> {
        let bytes = self.disk.read(0, self.end as usize)?;
        let (mut at, mut chain) = (FRAMES as usize, self.head.chain());
        while let Some(Next::Whole(payload, sum)) = bytes.get(at..).map(|b| next_frame(b, chain)) {
            at += 8 + payload.len();
            chain = sum;
        }
        if at as u64 != self.end || Head::read(&bytes) != Some(self.head) {
            return Err(self.disk.spoiled("what a failed sync left"));
        }
        self.disk.write(0, &bytes)
    }
}
