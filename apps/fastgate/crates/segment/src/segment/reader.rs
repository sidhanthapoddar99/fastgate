//! Reading one segment: open reads the header and the footer, and a look-up reads the key's index
//! page, any pages its spill chain adds, and the block of each record it names.

use std::io;

use super::block;
use super::header::{self, FOOTER_LEN, Table};
use super::page::{self, home};
use super::{Key, MAX_CHAIN, MAX_ENTRIES_PER_KEY, PAGE, Place, Record, SegmentId};
use crate::{Error, ReadAt};

/// An open segment. It holds the source and the section table, and nothing it has read since, so
/// two threads may look keys up in one segment at once.
pub struct Segment<R> {
    source: R,
    table: Table,
}

/// The answer to a look-up.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Lookup {
    /// Every record stored under the key, in the order they were pushed.
    Found(Vec<Record>),
    /// No record is stored under the key.
    Absent,
    /// A page or a block on the way failed its check, or the index broke a rule of the layout.
    /// The key reads as not found; the words say what was wrong.
    Damaged(&'static str),
}

/// What stopped a look-up: the system, or bytes that break the layout.
pub(crate) enum Fault {
    Io(io::Error),
    Damage(&'static str),
}

impl From<io::Error> for Fault {
    fn from(e: io::Error) -> Self {
        Fault::Io(e)
    }
}

impl<R: ReadAt> Segment<R> {
    /// Opens a segment: two reads, the header and the footer, which must agree and match the
    /// file's length, so a truncated or extended file is refused here.
    pub fn open(source: R) -> Result<Self, Error> {
        let size = source.size()?;
        if size < (PAGE + FOOTER_LEN) as u64 {
            return Err(Error::Malformed("shorter than a header and a footer"));
        }
        let mut head = vec![0u8; PAGE];
        source.read_exact_at(&mut head, 0)?;
        let table = header::parse_header(&head).map_err(Error::Malformed)?;
        if table.size() != Some(size) {
            return Err(Error::Malformed(
                "the file's length differs from its header",
            ));
        }
        let mut foot = [0u8; FOOTER_LEN];
        let footer_at = table
            .footer_at()
            .ok_or(Error::Malformed("no room for a footer"))?;
        source.read_exact_at(&mut foot, footer_at)?;
        let (again, _) = header::parse_footer(&foot).map_err(Error::Malformed)?;
        if again != table {
            return Err(Error::Malformed(
                "the footer's table differs from the header's",
            ));
        }
        Ok(Segment { source, table })
    }

    pub fn id(&self) -> SegmentId {
        self.table.id
    }

    pub fn generation(&self) -> u64 {
        self.table.generation
    }

    pub fn records(&self) -> u64 {
        self.table.records
    }

    /// Every record stored under `key`. An absent key whose page did not spill costs one read.
    pub fn find(&self, key: &Key) -> Result<Lookup, Error> {
        let found = self
            .places(key)
            .and_then(|places| self.resolve(key, &places));
        settle(found)
    }

    /// The record stored at `place`, when its key is `key`: one read, for a caller that kept the
    /// place from an earlier look-up. A place that names another record reads as absent.
    pub fn at(&self, place: Place, key: &Key) -> Result<Lookup, Error> {
        let found = self.read_block(place).and_then(|block| {
            let frame =
                block::record_at(&block, usize::from(place.offset())).map_err(Fault::Damage)?;
            if frame.key != key {
                return Ok(Lookup::Absent);
            }
            Ok(Lookup::Found(vec![record(&frame, place)]))
        });
        settle(found)
    }

    /// The places the index holds for `key`, following the spill chain from its home page.
    fn places(&self, key: &Key) -> Result<Vec<Place>, Fault> {
        let mut places = Vec::new();
        for number in (home(key, self.table.home_pages)..).take(MAX_CHAIN) {
            let bytes = self.read_page(number)?;
            let page = page::parse(&self.table.id, number, &bytes).map_err(Fault::Damage)?;
            for entry in page.entries().filter(|entry| &entry.key == key) {
                if places.len() == MAX_ENTRIES_PER_KEY {
                    return Err(Fault::Damage("too many places for one key"));
                }
                if places.last().is_some_and(|&last| last >= entry.place) {
                    return Err(Fault::Damage("a key's places are not strictly ascending"));
                }
                places.push(entry.place);
            }
            if !page.spill() {
                return Ok(places);
            }
        }
        Err(Fault::Damage("a spill chain longer than four pages"))
    }

    /// The records at `places`, reading each block once.
    fn resolve(&self, key: &Key, places: &[Place]) -> Result<Lookup, Fault> {
        if places.is_empty() {
            return Ok(Lookup::Absent);
        }
        let mut records = Vec::with_capacity(places.len());
        let mut held: Option<(Place, Vec<u8>)> = None;
        for &place in places {
            if held
                .as_ref()
                .is_none_or(|(last, _)| last.page() != place.page())
            {
                held = Some((place, self.read_block(place)?));
            }
            let Some((last, block)) = &held else {
                return Err(Fault::Damage("a block that was not read"));
            };
            if place.pages() != last.pages() {
                return Err(Fault::Damage("inconsistent lengths for one block"));
            }
            let frame =
                block::record_at(block, usize::from(place.offset())).map_err(Fault::Damage)?;
            if frame.key != key {
                return Err(Fault::Damage("an index entry names another record"));
            }
            records.push(record(&frame, place));
        }
        Ok(Lookup::Found(records))
    }

    fn read_page(&self, number: u64) -> Result<Vec<u8>, Fault> {
        if number >= self.table.index_pages {
            return Err(Fault::Damage("a spill chain runs past the last index page"));
        }
        let at = self
            .table
            .index_at()
            .and_then(|start| start.checked_add(number * PAGE as u64));
        let mut bytes = vec![0u8; PAGE];
        self.source.read_exact_at(
            &mut bytes,
            at.ok_or(Fault::Damage("an index page out of range"))?,
        )?;
        Ok(bytes)
    }

    /// Reads and checks the whole block a place names.
    pub(crate) fn read_block(&self, place: Place) -> Result<Vec<u8>, Fault> {
        let (first, pages) = (u64::from(place.page()), u64::from(place.pages()));
        if !block::allowed_pages(pages as usize) {
            return Err(Fault::Damage(
                "a block or continued extent of an invalid size",
            ));
        }
        if first == 0 || first + pages > self.table.data_pages + 1 {
            return Err(Fault::Damage("a place outside the data blocks"));
        }
        let mut bytes = vec![0u8; pages as usize * PAGE];
        self.source.read_exact_at(&mut bytes, first * PAGE as u64)?;
        block::verify(&self.table.id, first, &bytes).map_err(Fault::Damage)?;
        Ok(bytes)
    }

    pub(crate) fn table(&self) -> &Table {
        &self.table
    }

    /// The source the segment reads from.
    pub fn source(&self) -> &R {
        &self.source
    }
}

fn record(frame: &block::Frame<'_>, place: Place) -> Record {
    Record {
        kind: frame.kind,
        key: *frame.key,
        bytes: frame.bytes.to_vec(),
        place,
    }
}

fn settle(found: Result<Lookup, Fault>) -> Result<Lookup, Error> {
    match found {
        Ok(lookup) => Ok(lookup),
        Err(Fault::Damage(why)) => Ok(Lookup::Damaged(why)),
        Err(Fault::Io(e)) => Err(Error::Io(e)),
    }
}
