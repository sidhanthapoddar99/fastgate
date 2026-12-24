//! Writing a packed file from an older one and what is new. Blocks in which nothing changed are
//! copied as they are, after their check sum was compared.

use super::block::{BucketOut, Run, bucket};
use super::{ENDS, HEAD, Head, PIECE, Pack, Table};
use crate::Trouble;
use crate::format::disk::Disk;
use crate::format::table::{Keyed, TABLES, Thing, Whole};
use std::path::Path;

/// Buckets are cut so that one takes this many bytes at most, on average.
const BUCKET: u64 = 3 << 10;
/// Written at once.
const PART: usize = 1 << 20;

/// Why a packed file was not written to its end.
pub(crate) enum Halt {
    /// The caller asked to stop.
    Asked,
    Trouble(Trouble),
}

impl From<Trouble> for Halt {
    fn from(trouble: Trouble) -> Self {
        Self::Trouble(trouble)
    }
}

type Done = Result<(), Halt>;

/// New values under their prints. Of two for one print the later one counts.
#[derive(Default)]
pub(crate) struct Changes {
    bytes: Vec<u8>,
    items: Vec<(u128, usize, usize)>,
}

impl Changes {
    pub(crate) fn put(&mut self, key: u128, value: impl FnOnce(&mut Vec<u8>)) {
        let start = self.bytes.len();
        value(&mut self.bytes);
        self.items.push((key, start, self.bytes.len()));
    }

    /// Sorts by print, and leaves the last value that was given for each. Its place in the bytes
    /// does not tell which that is, because an empty value begins where the next one does.
    pub(crate) fn sort(&mut self) {
        self.items.reverse();
        self.items.sort_by_key(|item| item.0);
        self.items.dedup_by_key(|item| item.0);
    }

    fn value(&self, item: &(u128, usize, usize)) -> &[u8] {
        &self.bytes[item.1..item.2]
    }
}

pub(crate) struct Writer<'a> {
    disk: Disk,
    at: u64,
    part: Vec<u8>,
    ends: Vec<u64>,
    tables: [Table; TABLES],
    stop: &'a dyn Fn() -> bool,
}

impl<'a> Writer<'a> {
    pub(crate) fn create(path: &Path, stop: &'a dyn Fn() -> bool) -> Result<Self, Halt> {
        Ok(Self {
            disk: Disk::create(path)?,
            at: HEAD as u64,
            part: Vec::with_capacity(PART + PART / 8),
            ends: Vec::new(),
            tables: [Table::default(); TABLES],
            stop,
        })
    }

    fn flush(&mut self) -> Done {
        if (self.stop)() {
            return Err(Halt::Asked);
        }
        self.disk.write(self.at, &self.part)?;
        self.at += self.part.len() as u64;
        self.part.clear();
        Ok(())
    }

    /// Takes in a block that has its check sum.
    fn raw(&mut self, block: &[u8]) -> Done {
        self.part.extend_from_slice(block);
        self.ends.push(self.at + self.part.len() as u64);
        if self.part.len() >= PART {
            self.flush()?;
        }
        Ok(())
    }

    fn block(&mut self, block: &mut Vec<u8>) -> Done {
        block.extend(crc32fast::hash(block).to_le_bytes());
        self.raw(block)
    }

    fn close(&mut self, place: usize, first_block: usize, first: u32, items: u32) {
        self.tables[place] = Table {
            first_block: first_block as u32,
            blocks: (self.ends.len() - first_block) as u32,
            first,
            items,
        };
    }

    /// Writes the things of `older`, and after them `more`.
    pub(crate) fn things<'b>(
        &mut self,
        thing: Thing,
        older: Option<&Pack>,
        first: u32,
        more: impl Iterator<Item = &'b [u8]>,
    ) -> Done {
        let first_block = self.ends.len();
        let first = older.map_or(first, |pack| pack.numbers(thing).start);
        let mut run = Run::new(thing);
        let mut items = 0;
        if let Some(pack) = older {
            let full = pack.full_blocks(thing);
            for block in full.clone() {
                self.raw(pack.raw(block)?)?;
            }
            items = full.len() as u32 * thing.in_block();
            pack.each_thing(thing, full.len() as u32, |value| run.push(value))?;
        }
        for value in more {
            if run.count == thing.in_block() {
                items += run.count;
                self.block(&mut run.take())?;
            }
            run.push(value);
        }
        if run.count > 0 {
            items += run.count;
            self.block(&mut run.take())?;
        }
        self.close(thing.place(), first_block, first, items);
        Ok(())
    }

    /// Writes the entries of `older` with `changes` on top. `lowest` says that no packed file lies
    /// below this one, so that a value with nothing in it need not hide anything.
    pub(crate) fn keyed(
        &mut self,
        table: Keyed,
        older: Option<&Pack>,
        changes: &Changes,
        lowest: bool,
    ) -> Done {
        let first_block = self.ends.len();
        let (old_items, old_blocks) = older.map_or((0, 0), |pack| pack.keyed_size(table));
        let old_bytes = older.map_or(Ok(0), |pack| pack.bytes_of(table))?;
        let bytes = old_bytes + (changes.items.len() * 20 + changes.bytes.len()) as u64;
        let count = bytes.div_ceil(BUCKET).next_power_of_two() as u32;
        let (mut items, mut at) = (0, 0);
        for b in 0..count {
            let len = changes.items[at..].partition_point(|item| bucket(item.0, count) == b);
            let news = &changes.items[at..at + len];
            at += len;
            match older {
                Some(pack) if news.is_empty() && old_items > 0 && old_blocks == count => {
                    let raw = pack.raw_bucket(table, b)?;
                    items += super::u32_at(raw, 0).unwrap_or(0);
                    self.raw(raw)?;
                }
                _ => {
                    let mut out = BucketOut::default();
                    merge(table, older, changes, (b, count), news, &mut out)?;
                    out.drop_empty(lowest && table.width().is_none());
                    items += out.keys.len() as u32;
                    self.block(&mut out.into_bytes(table))?;
                }
            }
        }
        self.close(table.place(), first_block, 0, items);
        Ok(())
    }

    /// Writes a list that `make` cuts into blocks.
    pub(crate) fn whole(&mut self, list: Whole, make: impl FnOnce(&mut dyn FnMut(&[u8]))) -> Done {
        let (first_block, mut blocks) = (self.ends.len(), Vec::new());
        make(&mut |block| blocks.push(block.to_vec()));
        for mut block in blocks {
            self.block(&mut block)?;
        }
        self.close(list.place(), first_block, 0, 0);
        Ok(())
    }

    /// Writes the directory and the head, and returns when all of it is on the disk. `below` is the
    /// number of the packed file that this one stands on.
    pub(crate) fn finish(mut self, life: u64, number: u32, below: u32) -> Done {
        self.flush()?;
        let directory = self.at;
        for (i, ends) in self.ends.chunks(ENDS).enumerate() {
            let start = match i {
                0 => HEAD as u64,
                _ => self.ends[i * ENDS - 1],
            };
            let from = self.part.len();
            self.part.extend(start.to_le_bytes());
            self.part
                .extend(ends.iter().flat_map(|end| end.to_le_bytes()));
            self.part.resize(from + PIECE - 8, 0);
            let sum = crc32fast::hash(&self.part[from..]);
            self.part.extend(u64::from(sum).to_le_bytes());
        }
        self.flush()?;
        let head = Head {
            life,
            number,
            below,
            blocks: self.ends.len() as u32,
            directory,
            tables: self.tables,
        };
        self.disk.write(0, &head.to_bytes())?;
        Ok(self.disk.sync()?)
    }
}

/// Adds the entries of one bucket: the older ones in it, with the new ones on top.
fn merge(
    table: Keyed,
    older: Option<&Pack>,
    changes: &Changes,
    (b, count): (u32, u32),
    news: &[(u128, usize, usize)],
    out: &mut BucketOut,
) -> Done {
    let bits = count.trailing_zeros();
    let (low, high) = match bits {
        0 => (0, u128::MAX),
        _ => {
            let low = u128::from(b) << (128 - bits);
            (low, low | (u128::MAX >> bits))
        }
    };
    let mut news = news.iter().peekable();
    if let Some(pack) = older {
        pack.each_keyed(table, low..=high, |key, value| {
            while let Some(item) = news.next_if(|item| item.0 < key) {
                out.push(item.0, changes.value(item));
            }
            match news.next_if(|item| item.0 == key) {
                Some(item) => out.push(key, changes.value(item)),
                None => out.push(key, value),
            }
        })?;
    }
    for item in news {
        out.push(item.0, changes.value(item));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_value_for_a_print_counts_also_after_an_empty_one() {
        for values in [["", "red"], ["red", ""], ["old", "new"]] {
            let mut changes = Changes::default();
            for value in values {
                changes.put(7, |out| out.extend(value.bytes()));
            }
            // Enough others that a sort which does not keep the order would show it.
            (100..200).for_each(|key| changes.put(key, |_| {}));
            changes.sort();
            assert_eq!(changes.value(&changes.items[0]), values[1].as_bytes());
            assert_eq!(changes.items.len(), 101);
        }
    }
}
