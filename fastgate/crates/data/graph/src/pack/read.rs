//! Reading a packed file. A block is read and checked when it is first asked for, and kept.

use super::block::{Bucket, bucket, next_thing};
use super::{ENDS, HEAD, Head, PIECE, RUN, Table, u32_at, u64_at};
use crate::format::bytes::Bytes;
use crate::format::disk::Disk;
use crate::format::table::{Keyed, Thing, Whole};
use crate::{Answer, Trouble};
use std::borrow::Cow;
use std::cell::OnceCell;
use std::ops::Range;
use std::path::Path;

type Kept = Vec<OnceCell<Box<[u8]>>>;

pub(crate) struct Pack {
    disk: Disk,
    head: Head,
    directory: Kept,
    blocks: Kept,
}

/// Blocks that lie this close are read at once.
const GAP: u64 = 8 << 10;
const AT_ONCE: u64 = 512 << 10;

/// Blocks that are read at once.
struct Near {
    all: Range<u64>,
    blocks: Vec<(u32, Range<u64>)>,
}

impl Near {
    fn len(&self) -> usize {
        (self.all.end - self.all.start) as usize
    }

    fn reaches(&self, next: &Range<u64>) -> bool {
        next.start < self.all.end + GAP && next.end < self.all.start + AT_ONCE
    }
}

fn empty(count: usize) -> Kept {
    let mut kept = Vec::new();
    kept.resize_with(count, OnceCell::new);
    kept
}

impl Pack {
    /// The packed file at `path`, or `None` when there is none.
    pub(crate) fn open(path: &Path, life: u64, number: u32) -> Answer<Option<Self>> {
        let Some(disk) = Disk::open(path)? else {
            return Ok(None);
        };
        let head = Head::read(&disk.read(0, HEAD)?);
        // One is older than what stands on it, so the way down has an end.
        let ours = |head: &Head| head.life == life && head.number == number && head.below < number;
        let Some(head) = head.filter(ours) else {
            return Err(disk.spoiled("its head"));
        };
        Ok(Some(Self {
            directory: empty((head.blocks as usize).div_ceil(ENDS)),
            blocks: empty(head.blocks as usize),
            disk,
            head,
        }))
    }

    pub(crate) fn number(&self) -> u32 {
        self.head.number
    }

    /// The number of the packed file that this one stands on, 0 for none.
    pub(crate) fn below(&self) -> u32 {
        self.head.below
    }

    /// All its bytes.
    pub(crate) fn len(&self) -> u64 {
        self.head.directory + (self.directory.len() * PIECE) as u64
    }

    fn spoiled(&self) -> Trouble {
        self.disk.spoiled("a block")
    }

    fn table(&self, place: usize) -> &Table {
        &self.head.tables[place]
    }

    fn piece(&self, at: usize) -> Answer<&[u8]> {
        if let Some(piece) = self.directory[at].get() {
            return Ok(piece);
        }
        let from = self.head.directory + (at * PIECE) as u64;
        let piece = self.disk.read(from, PIECE)?;
        let sum = piece.get(..PIECE - 8).map(crc32fast::hash).map(u64::from);
        if sum.is_none() || sum != u64_at(&piece, PIECE - 8) {
            return Err(self.disk.spoiled("its directory"));
        }
        Ok(self.directory[at].get_or_init(|| piece.into()))
    }

    /// Where a block lies.
    fn span(&self, block: u32) -> Answer<Range<u64>> {
        let block = block as usize;
        let piece = self.piece(block / ENDS)?;
        let at = |i: usize| u64_at(piece, i * 8).ok_or_else(|| self.spoiled());
        Ok(at(block % ENDS)?..at(block % ENDS + 1)?)
    }

    fn keep(&self, block: u32, bytes: &[u8]) -> Answer<()> {
        let (content, sum) = bytes
            .split_last_chunk::<4>()
            .ok_or_else(|| self.spoiled())?;
        if crc32fast::hash(content).to_le_bytes() != *sum {
            return Err(self.spoiled());
        }
        self.blocks[block as usize].get_or_init(|| bytes.into());
        Ok(())
    }

    /// A block with its check sum, which fits.
    pub(super) fn raw(&self, block: u32) -> Answer<&[u8]> {
        let kept = &self.blocks[block as usize];
        if kept.get().is_none() {
            self.load(vec![block])?;
        }
        kept.get().map(|b| &**b).ok_or_else(|| self.spoiled())
    }

    fn block(&self, block: u32) -> Answer<&[u8]> {
        let raw = self.raw(block)?;
        Ok(&raw[..raw.len() - 4])
    }

    /// Reads all the blocks that are asked for, near ones at once, and far ones side by side when
    /// they must come from the disk.
    fn load(&self, mut wanted: Vec<u32>) -> Answer<()> {
        wanted.retain(|&block| self.blocks[block as usize].get().is_none());
        wanted.sort_unstable();
        wanted.dedup();
        let mut reads: Vec<Near> = Vec::new();
        for block in wanted {
            let span = self.span(block)?;
            match reads.last_mut() {
                Some(near) if near.reaches(&span) => {
                    near.all.end = span.end;
                    near.blocks.push((block, span));
                }
                _ => reads.push(Near {
                    all: span.clone(),
                    blocks: vec![(block, span)],
                }),
            }
        }
        let several = reads.len() > 1;
        let mut slow = Vec::new();
        for near in reads {
            match several.then(|| self.disk.read_or_ask(near.all.start, near.len())) {
                Some(Some(bytes)) => self.keep_all(&near, &bytes)?,
                _ => slow.push(near),
            }
        }
        for near in slow {
            let bytes = self.disk.read(near.all.start, near.len())?;
            self.keep_all(&near, &bytes)?;
        }
        Ok(())
    }

    fn keep_all(&self, near: &Near, bytes: &[u8]) -> Answer<()> {
        for (block, span) in &near.blocks {
            let at = |place: u64| (place - near.all.start) as usize;
            let part = at(span.start)..at(span.end);
            let part = bytes.get(part).ok_or_else(|| self.spoiled())?;
            self.keep(*block, part)?;
        }
        Ok(())
    }

    /// The numbers of the first thing here and of the one after the last.
    pub(crate) fn numbers(&self, thing: Thing) -> Range<u32> {
        let table = self.table(thing.place());
        table.first..table.first + table.items
    }

    /// One thing by its number, which must be one of [`Self::numbers`].
    pub(crate) fn thing(&self, thing: Thing, number: u32) -> Answer<Cow<'_, [u8]>> {
        let table = self.table(thing.place());
        let at = number - table.first;
        let block = self.block(table.first_block + at / thing.in_block())?;
        let at = (at % thing.in_block()) as usize;
        let found = u32_at(block, at / RUN * 4).and_then(|start| {
            let mut run = Bytes(block.get(start as usize..)?);
            let mut value = Cow::Borrowed(&[][..]);
            for _ in 0..=at % RUN {
                value = next_thing(&mut run, thing, value)?;
            }
            Some(value)
        });
        found.ok_or_else(|| self.spoiled())
    }

    /// Every thing from the `skip`th block on, in order.
    pub(crate) fn each_thing(
        &self,
        thing: Thing,
        skip: u32,
        mut each: impl FnMut(&[u8]),
    ) -> Answer<()> {
        let table = self.table(thing.place());
        for i in skip..table.blocks {
            let block = self.block(table.first_block + i)?;
            let count = (table.items - i * thing.in_block()).min(thing.in_block()) as usize;
            let read = |each: &mut dyn FnMut(&[u8])| {
                let mut run = Bytes(block.get(count.div_ceil(RUN) * 4..)?);
                let mut value = Cow::Borrowed(&[][..]);
                for n in 0..count {
                    if n % RUN == 0 {
                        value = Cow::Borrowed(&[]);
                    }
                    value = next_thing(&mut run, thing, value)?;
                    each(&value);
                }
                run.is_empty().then_some(())
            };
            read(&mut each).ok_or_else(|| self.spoiled())?;
        }
        Ok(())
    }

    /// The blocks of a thing that hold as many as they can, with their check sums.
    pub(super) fn full_blocks(&self, thing: Thing) -> Range<u32> {
        let table = self.table(thing.place());
        table.first_block..table.first_block + table.items / thing.in_block()
    }

    fn bucket(&self, table: Keyed, key: u128) -> Option<u32> {
        let table = self.table(table.place());
        (table.items > 0).then(|| table.first_block + bucket(key, table.blocks))
    }

    /// What is kept under a print.
    pub(crate) fn keyed(&self, table: Keyed, key: u128) -> Answer<Option<&[u8]>> {
        let Some(block) = self.bucket(table, key) else {
            return Ok(None);
        };
        let bucket = self.open_bucket(table, block)?;
        Ok(match bucket.search(key) {
            Ok(at) => Some(bucket.value(at).ok_or_else(|| self.spoiled())?),
            Err(_) => None,
        })
    }

    fn open_bucket(&self, table: Keyed, block: u32) -> Answer<Bucket<'_>> {
        Bucket::open(self.block(block)?, table.width()).ok_or_else(|| self.spoiled())
    }

    /// Makes sure that the blocks for these prints are in memory.
    pub(crate) fn load_keyed(&self, table: Keyed, keys: impl Iterator<Item = u128>) -> Answer<()> {
        self.load(keys.filter_map(|key| self.bucket(table, key)).collect())
    }

    /// Everything in a table whose print lies in `keys`, by print.
    pub(crate) fn each_keyed(
        &self,
        table: Keyed,
        keys: std::ops::RangeInclusive<u128>,
        mut each: impl FnMut(u128, &[u8]),
    ) -> Answer<()> {
        let ends = (
            self.bucket(table, *keys.start()),
            self.bucket(table, *keys.end()),
        );
        let (Some(first), Some(last)) = ends else {
            return Ok(());
        };
        for block in first..=last {
            let bucket = self.open_bucket(table, block)?;
            let from = bucket.search(*keys.start()).unwrap_or_else(|at| at);
            for at in from..bucket.count {
                let key = bucket.key(at);
                if key > *keys.end() {
                    return Ok(());
                }
                each(key, bucket.value(at).ok_or_else(|| self.spoiled())?);
            }
        }
        Ok(())
    }

    /// How many entries a table has, and in how many blocks.
    pub(super) fn keyed_size(&self, table: Keyed) -> (u32, u32) {
        let table = self.table(table.place());
        (table.items, table.blocks)
    }

    /// The bytes that a table takes.
    pub(super) fn bytes_of(&self, table: Keyed) -> Answer<u64> {
        let table = self.table(table.place());
        if table.blocks == 0 {
            return Ok(0);
        }
        let last = self.span(table.first_block + table.blocks - 1)?;
        Ok(last.end - self.span(table.first_block)?.start)
    }

    pub(super) fn raw_bucket(&self, table: Keyed, at: u32) -> Answer<&[u8]> {
        self.raw(self.table(table.place()).first_block + at)
    }

    /// The blocks of a list that is read as a whole.
    pub(crate) fn whole(
        &self,
        list: Whole,
        mut each: impl FnMut(&[u8]) -> Option<()>,
    ) -> Answer<()> {
        let table = self.table(list.place());
        self.load((table.first_block..table.first_block + table.blocks).collect())?;
        for block in table.first_block..table.first_block + table.blocks {
            each(self.block(block)?).ok_or_else(|| self.spoiled())?;
        }
        Ok(())
    }
}
