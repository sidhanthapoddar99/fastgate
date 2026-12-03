//! Writing one segment: records stream out in blocks as they arrive, then the index, the footer
//! and, last, the header in the first page, which the writer kept free.

use std::io::{Seek, SeekFrom, Write};

use super::block::Filling;
use super::header::{self, Table};
use super::page::{self, Entry};
use super::plan;
use super::{Key, MAX_RECORD, PAGE, Place, SegmentId};
use crate::Error;
use crate::check::Check;

/// Writes one segment into a sink the caller owns, such as a temporary file it will sync and
/// rename into place. Nothing is readable until [`SegmentWriter::finish`] has written the header.
pub struct SegmentWriter<W: Write + Seek> {
    sink: W,
    id: SegmentId,
    generation: u64,
    // Taken while flushing. A failed flush leaves the writer without a usable buffer.
    block: Option<Filling>,
    next_page: u64,
    entries: Vec<Entry>,
    places: Vec<Place>,
    blocks: u64,
    file: Check,
}

/// What a finished segment holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Written {
    /// Each record's place, in the order the records were pushed.
    pub places: Vec<Place>,
    /// Logical blocks, counting an oversized record's continuation blocks as one extent.
    pub blocks: u64,
    pub index_pages: u64,
    /// The file's length in bytes.
    pub bytes: u64,
}

impl<W: Write + Seek> SegmentWriter<W> {
    /// Starts a segment at the start of `sink`, which should be empty.
    pub fn new(mut sink: W, id: SegmentId, generation: u64) -> Result<Self, Error> {
        sink.seek(SeekFrom::Start(0))?;
        sink.write_all(&[0u8; PAGE])?;
        Ok(SegmentWriter {
            sink,
            id,
            generation,
            block: Some(Filling::empty()),
            next_page: 1,
            entries: Vec::new(),
            places: Vec::new(),
            blocks: 0,
            file: header::file_check(),
        })
    }

    /// Adds one record. Records are stored in the order they are pushed, so a caller that pushes a
    /// parent before its children reads a whole tree front to back. A failed block write prevents
    /// any further push or finish.
    pub fn push(&mut self, kind: u32, key: &Key, bytes: &[u8]) -> Result<(), Error> {
        if bytes.len() > MAX_RECORD {
            return Err(Error::Limit("a record over 16 MiB"));
        }
        if !self
            .block
            .as_ref()
            .ok_or_else(incomplete_write)?
            .takes(bytes.len())
        {
            self.flush()?;
        }
        self.block
            .as_mut()
            .ok_or_else(incomplete_write)?
            .push(kind, key, bytes)
            .map_err(Error::Limit)
    }

    /// Writes the last block, the index pages, the footer and the header.
    pub fn finish(mut self) -> Result<Written, Error> {
        self.flush()?;
        let index = plan::plan(std::mem::take(&mut self.entries))?;
        for (number, span) in index.pages.iter().enumerate() {
            let entries = &index.entries[span.start..span.end];
            let bytes = page::encode(&self.id, number as u64, entries, span.spill);
            self.emit(&bytes)?;
        }
        let table = Table {
            generation: self.generation,
            id: self.id,
            data_pages: self.next_page - 1,
            home_pages: index.home_pages,
            index_pages: index.pages.len() as u64,
            records: index.entries.len() as u64,
            blocks: self.blocks,
        };
        let head = header::encode_header(&table);
        self.file.stream(&head);
        let footer = header::encode_footer(&table, &self.file.finish());
        self.sink.write_all(&footer)?;
        self.sink.seek(SeekFrom::Start(0))?;
        self.sink.write_all(&head)?;
        self.sink.flush()?;
        Ok(Written {
            places: self.places,
            blocks: table.blocks,
            index_pages: table.index_pages,
            bytes: table.size().ok_or(Error::Limit("a segment past 16 EiB"))?,
        })
    }

    fn flush(&mut self) -> Result<(), Error> {
        let block = self.block.take().ok_or_else(incomplete_write)?;
        if block.is_empty() {
            self.block = Some(block);
            return Ok(());
        }
        let first =
            u32::try_from(self.next_page).map_err(|_| Error::Limit("a segment over 16 TiB"))?;
        let pages =
            u16::try_from(block.pages()).map_err(|_| Error::Limit("a block over 256 MiB"))?;
        for &(key, offset) in block.frames() {
            let place = Place::new(first, pages, offset);
            self.entries.push(Entry { key, place });
            self.places.push(place);
        }
        let bytes = block.finish(&self.id, self.next_page);
        self.emit(&bytes)?;
        self.next_page += u64::from(pages);
        self.blocks += 1;
        self.block = Some(Filling::empty());
        Ok(())
    }

    fn emit(&mut self, bytes: &[u8]) -> Result<(), Error> {
        self.sink.write_all(bytes)?;
        self.file.stream(bytes);
        Ok(())
    }
}

fn incomplete_write() -> Error {
    Error::Io(std::io::Error::other(
        "a previous block write did not finish",
    ))
}
