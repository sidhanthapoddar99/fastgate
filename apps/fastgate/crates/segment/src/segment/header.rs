//! The header and the footer, which both hold the section table.

use super::{PAGE, SegmentId};
use crate::check::Check;
use crate::le;

const MAGIC: [u8; 8] = *b"FGATESEG";
const FOOTER_MAGIC: [u8; 8] = *b"FGSEGEND";
const FORMAT: u32 = 1;
const TABLE_LEN: usize = 8 + 16 + 5 * 8;
const TABLE_AT: usize = 16;
const CHECK_AT: usize = PAGE - 32;
/// The footer: magic, the table, the whole-file check and its own check.
pub(crate) const FOOTER_LEN: usize = 8 + TABLE_LEN + 32 + 32;
const FILE_CHECK_AT: usize = 8 + TABLE_LEN;
const FOOTER_CHECK_AT: usize = FILE_CHECK_AT + 32;

/// The section table: what the segment holds and where each section sits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Table {
    pub generation: u64,
    pub id: SegmentId,
    /// Pages of data blocks, which start at page 1, right after the header.
    pub data_pages: u64,
    /// Pages a key's leading bits address.
    pub home_pages: u64,
    /// Every index page: the home pages and the overflow pages after them.
    pub index_pages: u64,
    pub records: u64,
    pub blocks: u64,
}

impl Table {
    fn encode(&self) -> [u8; TABLE_LEN] {
        let mut out = [0u8; TABLE_LEN];
        out[..8].copy_from_slice(&self.generation.to_le_bytes());
        out[8..24].copy_from_slice(&self.id.0);
        let numbers = [
            self.data_pages,
            self.home_pages,
            self.index_pages,
            self.records,
            self.blocks,
        ];
        for (i, n) in numbers.into_iter().enumerate() {
            out[24 + i * 8..32 + i * 8].copy_from_slice(&n.to_le_bytes());
        }
        out
    }

    fn decode(bytes: &[u8]) -> Option<Table> {
        let number = |i: usize| le::u64_at(bytes, 24 + i * 8);
        Some(Table {
            generation: le::u64_at(bytes, 0)?,
            id: SegmentId(*le::array::<16>(bytes, 8)?),
            data_pages: number(0)?,
            home_pages: number(1)?,
            index_pages: number(2)?,
            records: number(3)?,
            blocks: number(4)?,
        })
    }

    /// The byte offset of the first index page.
    pub(crate) fn index_at(&self) -> Option<u64> {
        self.data_pages.checked_add(1)?.checked_mul(PAGE as u64)
    }

    /// The byte offset of the footer.
    pub(crate) fn footer_at(&self) -> Option<u64> {
        let pages = self.index_pages.checked_mul(PAGE as u64)?;
        self.index_at()?.checked_add(pages)
    }

    /// The file's whole length.
    pub(crate) fn size(&self) -> Option<u64> {
        self.footer_at()?.checked_add(FOOTER_LEN as u64)
    }

    /// Whether the numbers can describe a segment the writer makes.
    fn plausible(&self) -> bool {
        self.home_pages >= 1
            && self.index_pages >= self.home_pages
            && self.blocks <= self.data_pages
            && self.records >= self.blocks
            && self.records <= self.index_pages.saturating_mul(super::PAGE_ENTRIES as u64)
            && self.size().is_some()
    }
}

pub(crate) fn encode_header(table: &Table) -> Vec<u8> {
    let mut out = vec![0u8; PAGE];
    out[..8].copy_from_slice(&MAGIC);
    out[8..12].copy_from_slice(&FORMAT.to_le_bytes());
    out[12..16].copy_from_slice(&(PAGE as u32).to_le_bytes());
    out[TABLE_AT..TABLE_AT + TABLE_LEN].copy_from_slice(&table.encode());
    let check = header_check(&out[..CHECK_AT]);
    out[CHECK_AT..].copy_from_slice(&check);
    out
}

pub(crate) fn parse_header(bytes: &[u8]) -> Result<Table, &'static str> {
    if bytes.len() != PAGE || bytes[..8] != MAGIC {
        return Err("not a segment header");
    }
    if le::array::<32>(bytes, CHECK_AT) != Some(&header_check(&bytes[..CHECK_AT])) {
        return Err("the header fails its check");
    }
    if le::u32_at(bytes, 8) != Some(FORMAT) || le::u32_at(bytes, 12) != Some(PAGE as u32) {
        return Err("a segment format this build does not read");
    }
    let table = Table::decode(&bytes[TABLE_AT..TABLE_AT + TABLE_LEN]).ok_or("a short table")?;
    if !table.plausible() {
        return Err("the section table is out of range");
    }
    Ok(table)
}

pub(crate) fn encode_footer(table: &Table, file_check: &[u8; 32]) -> [u8; FOOTER_LEN] {
    let mut out = [0u8; FOOTER_LEN];
    out[..8].copy_from_slice(&FOOTER_MAGIC);
    out[8..FILE_CHECK_AT].copy_from_slice(&table.encode());
    out[FILE_CHECK_AT..FOOTER_CHECK_AT].copy_from_slice(file_check);
    let check = footer_check(&out[..FOOTER_CHECK_AT]);
    out[FOOTER_CHECK_AT..].copy_from_slice(&check);
    out
}

/// The footer's table and the whole-file check it holds.
pub(crate) fn parse_footer(bytes: &[u8]) -> Result<(Table, [u8; 32]), &'static str> {
    if bytes.len() != FOOTER_LEN || bytes[..8] != FOOTER_MAGIC {
        return Err("not a segment footer");
    }
    if le::array::<32>(bytes, FOOTER_CHECK_AT) != Some(&footer_check(&bytes[..FOOTER_CHECK_AT])) {
        return Err("the footer fails its check");
    }
    let table = Table::decode(&bytes[8..FILE_CHECK_AT]).ok_or("a short table")?;
    let file = *le::array::<32>(bytes, FILE_CHECK_AT).ok_or("a short footer")?;
    Ok((table, file))
}

/// The whole-file check, fed the data and index sections in file order, then the header. The
/// header comes last because the writer knows it only once every section is written.
pub(crate) fn file_check() -> Check {
    Check::new(b"fastgate segment file")
}

fn header_check(body: &[u8]) -> [u8; 32] {
    let mut check = Check::new(b"fastgate segment header");
    check.field(body);
    check.finish()
}

fn footer_check(body: &[u8]) -> [u8; 32] {
    let mut check = Check::new(b"fastgate segment footer");
    check.field(body);
    check.finish()
}
