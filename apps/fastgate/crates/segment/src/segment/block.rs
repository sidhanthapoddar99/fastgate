//! A data span: one ordinary block or one oversized record in contiguous continuation blocks.
//!
//! ```text
//! pages u32, count u32
//! count records: kind u32, length u32, key [32], bytes
//! zero padding
//! check [32] over everything before it, salted with the segment ID and the block's first page
//! ```
//!
//! For an oversized record, every continuation except the last is 64 KiB. The last is padded
//! to a page and is at least 16 KiB. The head and check frame the whole span, so one positioned
//! read still returns the record and checks every continuation.

use super::{BLOCK_MAX, BLOCK_TARGET, Key, MAX_RECORD, PAGE, SegmentId};
use crate::check::Check;
use crate::le;

/// The block's head: its length in pages and its record count.
pub(crate) const HEAD_LEN: usize = 8;
pub(crate) const FRAME_HEAD: usize = 40;
const CHECK: usize = 32;
const MIN_BLOCK_PAGES: usize = BLOCK_TARGET / PAGE;
const ORDINARY_MAX_PAGES: usize = BLOCK_MAX / PAGE;
const MAX_SPAN_PAGES: usize = span_pages(HEAD_LEN + FRAME_HEAD + MAX_RECORD + CHECK);

/// A page count with space for ordinary or continuation blocks, within the writer's bound.
pub(crate) fn allowed_pages(pages: usize) -> bool {
    (MIN_BLOCK_PAGES..=MAX_SPAN_PAGES).contains(&pages) && pages == span_pages(pages * PAGE)
}

const fn span_pages(bytes: usize) -> usize {
    let pages = bytes.div_ceil(PAGE);
    let tail = pages % ORDINARY_MAX_PAGES;
    if tail > 0 && tail < MIN_BLOCK_PAGES {
        pages + MIN_BLOCK_PAGES - tail
    } else {
        pages
    }
}

/// A block being filled: its body so far and each record's key and offset.
pub(crate) struct Filling {
    body: Vec<u8>,
    frames: Vec<(Key, u16)>,
}

impl Filling {
    pub(crate) fn empty() -> Self {
        Filling {
            body: vec![0u8; HEAD_LEN],
            frames: Vec::new(),
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }

    /// An empty block takes any record. A filled block takes only records that fit in its
    /// original pages and never grows past the ordinary maximum, keeping offsets in 16 bits.
    pub(crate) fn takes(&self, len: usize) -> bool {
        if self.is_empty() {
            return true;
        }
        let need = self.body.len() + CHECK + FRAME_HEAD + len;
        need <= BLOCK_MAX && need <= self.pages() * PAGE
    }

    /// Appends a record. The caller asked [`Filling::takes`] first, which keeps every offset in
    /// 16 bits; an offset past that is refused rather than stored wrong.
    pub(crate) fn push(&mut self, kind: u32, key: &Key, bytes: &[u8]) -> Result<(), &'static str> {
        let offset = u16::try_from(self.body.len()).map_err(|_| "a record offset past 64 KiB")?;
        self.body.extend_from_slice(&kind.to_le_bytes());
        self.body
            .extend_from_slice(&(bytes.len() as u32).to_le_bytes());
        self.body.extend_from_slice(key);
        self.body.extend_from_slice(bytes);
        self.frames.push((*key, offset));
        Ok(())
    }

    pub(crate) fn pages(&self) -> usize {
        span_pages(self.body.len() + CHECK)
    }

    pub(crate) fn frames(&self) -> &[(Key, u16)] {
        &self.frames
    }

    /// The finished block, padded and checked, for a block that starts at page `first`.
    pub(crate) fn finish(self, id: &SegmentId, first: u64) -> Vec<u8> {
        let pages = self.pages();
        let len = pages * PAGE;
        let mut out = self.body;
        out[..4].copy_from_slice(&(pages as u32).to_le_bytes());
        out[4..8].copy_from_slice(&(self.frames.len() as u32).to_le_bytes());
        out.resize(len - CHECK, 0);
        let check = check(id, first, &out);
        out.extend_from_slice(&check);
        out
    }
}

/// The page count a block's head claims, read before the block itself.
pub(crate) fn head_pages(head: &[u8]) -> Option<u32> {
    le::u32_at(head, 0)
}

/// Checks a whole block read from page `first`.
pub(crate) fn verify(id: &SegmentId, first: u64, block: &[u8]) -> Result<(), &'static str> {
    let body_len = block
        .len()
        .checked_sub(CHECK)
        .ok_or("a block shorter than its check")?;
    if le::array::<32>(block, body_len) != Some(&check(id, first, &block[..body_len])) {
        return Err("a data block fails its check");
    }
    let pages = block.len() / PAGE;
    if head_pages(block).map(|p| p as usize) != Some(pages) {
        return Err("a data block's length differs from its head");
    }
    if pages > ORDINARY_MAX_PAGES {
        verify_extent(&block[..body_len], pages)?;
    }
    Ok(())
}

fn verify_extent(body: &[u8], pages: usize) -> Result<(), &'static str> {
    if le::u32_at(body, 4) != Some(1) {
        return Err("a continued extent must hold exactly one record");
    }
    let record = frame_at(body, HEAD_LEN)?;
    let used = HEAD_LEN + FRAME_HEAD + record.bytes.len();
    if record.bytes.len() > MAX_RECORD || span_pages(used + CHECK) != pages {
        return Err("a continued extent has the wrong size for its record");
    }
    if body[used..].iter().any(|&byte| byte != 0) {
        return Err("a continued extent has nonzero padding");
    }
    Ok(())
}

/// One record inside a checked block.
pub(crate) struct Frame<'a> {
    pub offset: usize,
    pub kind: u32,
    pub key: &'a Key,
    pub bytes: &'a [u8],
}

/// Every record of a checked block, in order. A record that runs past the body ends the walk with
/// an error, so a caller never reads bytes that are not a record.
pub(crate) fn frames(block: &[u8]) -> impl Iterator<Item = Result<Frame<'_>, &'static str>> {
    let body = &block[..block.len().saturating_sub(CHECK)];
    let count = le::u32_at(body, 4).unwrap_or(0);
    let mut offset = HEAD_LEN;
    let mut broken = false;
    (0..count).map_while(move |_| {
        if broken {
            return None;
        }
        let frame = frame_at(body, offset);
        match &frame {
            Ok(f) => offset = f.offset + FRAME_HEAD + f.bytes.len(),
            Err(_) => broken = true,
        }
        Some(frame)
    })
}

/// The record that starts exactly at `offset` in a checked block, found by walking the records
/// from the start, so an offset inside another record's bytes never reads as a record.
pub(crate) fn record_at(block: &[u8], offset: usize) -> Result<Frame<'_>, &'static str> {
    for frame in frames(block) {
        let frame = frame?;
        if frame.offset == offset {
            return Ok(frame);
        }
        if frame.offset > offset {
            break;
        }
    }
    Err("an index entry points between records")
}

fn frame_at(body: &[u8], offset: usize) -> Result<Frame<'_>, &'static str> {
    let short = "a record runs past its block";
    let kind = le::u32_at(body, offset).ok_or(short)?;
    let len = le::u32_at(body, offset + 4).ok_or(short)? as usize;
    let key = le::array::<32>(body, offset + 8).ok_or(short)?;
    let start = offset + FRAME_HEAD;
    let bytes = body
        .get(start..start.checked_add(len).ok_or(short)?)
        .ok_or(short)?;
    Ok(Frame {
        offset,
        kind,
        key,
        bytes,
    })
}

/// `body` with a valid check appended, as if the writer had made it, for tests that hand the
/// reader well-checked but hostile blocks.
#[cfg(test)]
pub(crate) fn forge(id: &SegmentId, first: u64, body: &[u8]) -> Vec<u8> {
    let mut out = body.to_vec();
    out.extend_from_slice(&check(id, first, body));
    out
}

fn check(id: &SegmentId, first: u64, body: &[u8]) -> [u8; 32] {
    let mut check = Check::new(b"fastgate segment block");
    check.field(&id.0);
    check.field(&first.to_le_bytes());
    check.field(body);
    check.finish()
}
