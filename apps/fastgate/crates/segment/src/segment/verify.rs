//! Reading a whole segment once: every record in file order, and the full check that compaction
//! and the tests use. A look-up never needs either.

use super::block::{self, HEAD_LEN, head_pages};
use super::header;
use super::page::{self, Entry, home};
use super::reader::{Fault, Segment};
use super::{MAX_CHAIN, MAX_ENTRIES_PER_KEY, PAGE, Place, Record};
use crate::check::Check;
use crate::{Error, ReadAt};

/// What a full check counted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Summary {
    pub records: u64,
    /// Logical blocks, counting an oversized record's continuation blocks as one extent.
    pub blocks: u64,
    pub index_pages: u64,
    pub bytes: u64,
}

impl<R: ReadAt> Segment<R> {
    /// Visits every record in the order it was pushed, checking each block before its records are
    /// handed out. The first damage stops the visit with an error.
    pub fn scan(&self, mut visit: impl FnMut(Record)) -> Result<(), Error> {
        self.try_scan(|record| {
            visit(record);
            Ok(())
        })
    }

    /// Visits records until the reader detects damage or the visitor returns an error.
    pub fn try_scan(
        &self,
        mut visit: impl FnMut(Record) -> Result<(), Error>,
    ) -> Result<(), Error> {
        self.blocks(|first, pages, bytes| {
            for frame in block::frames(bytes) {
                let frame = frame.map_err(Error::Malformed)?;
                visit(Record {
                    kind: frame.kind,
                    key: *frame.key,
                    bytes: frame.bytes.to_vec(),
                    place: place(first, pages, frame.offset)?,
                })?;
            }
            Ok(())
        })
    }

    /// Reads every byte once and checks all of it: each block and each index page, that the index
    /// holds exactly the stored records with every entry reachable from its home page, the counts
    /// in the table, and the whole-file check in the footer.
    pub fn verify(&self) -> Result<Summary, Error> {
        let mut file = header::file_check();
        let mut stored = Vec::new();
        let mut blocks = 0u64;
        self.blocks(|first, pages, bytes| {
            file.stream(bytes);
            blocks += 1;
            for frame in block::frames(bytes) {
                let frame = frame.map_err(Error::Malformed)?;
                let place = place(first, pages, frame.offset)?;
                stored.push(Entry {
                    key: *frame.key,
                    place,
                });
            }
            Ok(())
        })?;
        let indexed = self.index(|bytes| file.stream(bytes))?;
        let table = *self.table();
        if blocks != table.blocks || stored.len() as u64 != table.records {
            return Err(Error::Malformed(
                "the table's counts differ from the blocks",
            ));
        }
        check_index(stored, indexed)?;
        self.file_check_holds(file)?;
        Ok(Summary {
            records: table.records,
            blocks,
            index_pages: table.index_pages,
            bytes: table.size().unwrap_or(0),
        })
    }

    /// Walks the data blocks from the first page, handing each checked block to `visit`.
    fn blocks(
        &self,
        mut visit: impl FnMut(u64, u16, &[u8]) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let end = self.table().data_pages + 1;
        let mut first = 1u64;
        while first < end {
            let mut head = [0u8; HEAD_LEN];
            self.source()
                .read_exact_at(&mut head, first * PAGE as u64)?;
            let pages = head_pages(&head)
                .and_then(|p| u16::try_from(p).ok())
                .unwrap_or(0);
            if pages == 0 || first + u64::from(pages) > end {
                return Err(Error::Malformed("a block runs past the data section"));
            }
            let bytes = self.read_block(place(first, pages, 0)?).map_err(fault)?;
            visit(first, pages, &bytes)?;
            first += u64::from(pages);
        }
        Ok(())
    }

    /// Reads every index page in order, checks it and the spill rule, and returns its entries.
    fn index(&self, mut stream: impl FnMut(&[u8])) -> Result<Vec<Entry>, Error> {
        let table = *self.table();
        let start = table.index_at().ok_or(Error::Malformed("no index"))?;
        let mut chain_start = 0;
        let mut entries = Vec::new();
        for number in 0..table.index_pages {
            let mut bytes = vec![0u8; PAGE];
            self.source()
                .read_exact_at(&mut bytes, start + number * PAGE as u64)?;
            let page = page::parse(&table.id, number, &bytes).map_err(Error::Malformed)?;
            for entry in page.entries() {
                if !(chain_start..=number).contains(&home(&entry.key, table.home_pages)) {
                    return Err(Error::Malformed("an index entry a reader cannot reach"));
                }
                entries.push(entry);
            }
            if !page.spill() {
                chain_start = number + 1;
            } else if number - chain_start + 1 >= MAX_CHAIN as u64 {
                return Err(Error::Malformed("a spill chain longer than four pages"));
            }
            stream(&bytes);
        }
        if chain_start != table.index_pages {
            return Err(Error::Malformed("the last index page spills"));
        }
        Ok(entries)
    }

    fn file_check_holds(&self, mut file: Check) -> Result<(), Error> {
        let mut head = vec![0u8; PAGE];
        self.source().read_exact_at(&mut head, 0)?;
        file.stream(&head);
        let mut foot = [0u8; header::FOOTER_LEN];
        let at = self
            .table()
            .footer_at()
            .ok_or(Error::Malformed("no footer"))?;
        self.source().read_exact_at(&mut foot, at)?;
        let (_, expected) = header::parse_footer(&foot).map_err(Error::Malformed)?;
        if file.finish() != expected {
            return Err(Error::Malformed("the whole-file check fails"));
        }
        Ok(())
    }
}

fn check_index(mut stored: Vec<Entry>, mut indexed: Vec<Entry>) -> Result<(), Error> {
    stored.sort_unstable();
    // A stable sort keeps each key's index order, which must match the order in the data.
    indexed.sort_by_key(|entry| entry.key);
    if stored != indexed {
        return Err(Error::Malformed(
            "the index differs from the order or contents of the stored records",
        ));
    }
    if indexed
        .chunk_by(|a, b| a.key == b.key)
        .any(|group| group.len() > MAX_ENTRIES_PER_KEY)
    {
        return Err(Error::Malformed("too many places for one key"));
    }
    Ok(())
}

fn place(first: u64, pages: u16, offset: usize) -> Result<Place, Error> {
    let first = u32::try_from(first).map_err(|_| Error::Malformed("a block past page 2^32"))?;
    let offset =
        u16::try_from(offset).map_err(|_| Error::Malformed("a record offset past 64 KiB"))?;
    Ok(Place::new(first, pages, offset))
}

fn fault(fault: Fault) -> Error {
    match fault {
        Fault::Io(e) => Error::Io(e),
        Fault::Damage(why) => Error::Malformed(why),
    }
}
