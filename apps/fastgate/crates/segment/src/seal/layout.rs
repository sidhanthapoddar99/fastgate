//! The seal's header: the counts and the place of each column, and the digest that checks a seal.

use super::records::{LIST, NODE, TARGET, UNIT};
use super::{ANSWER, CASE, STAMP};
use crate::check::Check;
use crate::le;

const MAGIC: [u8; 8] = *b"FGATESEL";
const FORMAT: u32 = 1;
pub(crate) const COLUMNS: usize = 13;
pub(crate) const HEADER: usize = 32 + COLUMNS * 16;
/// The digest and the authentication code at the end of the file.
pub(crate) const TRAILER: usize = 64;

/// The columns, in file order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Column {
    Identity,
    Meta,
    LabelStarts,
    LabelBytes,
    Stamps,
    Answers,
    Nodes,
    NodeAnswers,
    Units,
    Targets,
    Cases,
    Lists,
    Postings,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Counts {
    pub labels: u32,
    pub nodes: u32,
    pub units: u32,
    pub targets: u32,
}

/// Where each column lies in the file, after the header was checked against the counts.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Layout {
    pub counts: Counts,
    columns: [(usize, usize); COLUMNS],
}

impl Layout {
    pub(crate) fn column<'a>(&self, bytes: &'a [u8], column: Column) -> &'a [u8] {
        let (start, end) = self.columns[column as usize];
        bytes.get(start..end).unwrap_or(&[])
    }
}

pub(crate) fn encode_header(counts: &Counts, lens: &[usize; COLUMNS]) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER);
    out.extend_from_slice(&MAGIC);
    out.extend_from_slice(&FORMAT.to_le_bytes());
    out.extend_from_slice(&(COLUMNS as u32).to_le_bytes());
    for n in [counts.labels, counts.nodes, counts.units, counts.targets] {
        out.extend_from_slice(&n.to_le_bytes());
    }
    let mut at = HEADER as u64;
    for &len in lens {
        out.extend_from_slice(&at.to_le_bytes());
        out.extend_from_slice(&(len as u64).to_le_bytes());
        at += len as u64;
    }
    out
}

/// Reads the header of `body`, the seal without its trailer. The columns must follow one another
/// from the header to the end of the body with no gap, and each fixed-width column must hold
/// exactly its count of values.
pub(crate) fn parse_header(body: &[u8]) -> Result<Layout, &'static str> {
    if body.len() < HEADER || body[..8] != MAGIC {
        return Err("not a seal");
    }
    if le::u32_at(body, 8) != Some(FORMAT) || le::u32_at(body, 12) != Some(COLUMNS as u32) {
        return Err("a seal format this build does not read");
    }
    let count = |i: usize| le::u32_at(body, 16 + i * 4).ok_or("a short seal header");
    let counts = Counts {
        labels: count(0)?,
        nodes: count(1)?,
        units: count(2)?,
        targets: count(3)?,
    };
    let mut columns = [(0usize, 0usize); COLUMNS];
    let mut at = HEADER;
    for (i, slot) in columns.iter_mut().enumerate() {
        let start = le::u64_at(body, 32 + i * 16).ok_or("a short seal header")?;
        let len = le::u64_at(body, 40 + i * 16).ok_or("a short seal header")?;
        let len = usize::try_from(len).map_err(|_| "a column past the seal")?;
        if start != at as u64 {
            return Err("the seal's columns do not follow one another");
        }
        let end = at
            .checked_add(len)
            .filter(|&end| end <= body.len())
            .ok_or("a column past the seal")?;
        *slot = (at, end);
        at = end;
    }
    if at != body.len() {
        return Err("bytes after the seal's last column");
    }
    let layout = Layout { counts, columns };
    widths_hold(&layout)?;
    Ok(layout)
}

/// Whether each fixed-width column holds exactly its count of values.
fn widths_hold(layout: &Layout) -> Result<(), &'static str> {
    let len = |c: Column| {
        let (start, end) = layout.columns[c as usize];
        end - start
    };
    let c = layout.counts;
    let exact = [
        (Column::LabelStarts, c.labels as usize, 4),
        (Column::Stamps, c.labels as usize, STAMP),
        (Column::Answers, c.labels as usize, ANSWER),
        (Column::Nodes, c.nodes as usize, NODE),
        (Column::NodeAnswers, c.nodes as usize, ANSWER),
        (Column::Units, c.units as usize, UNIT),
        (Column::Targets, c.targets as usize, TARGET),
    ];
    for (column, count, width) in exact {
        if count.checked_mul(width) != Some(len(column)) {
            return Err("a column's length differs from its count");
        }
    }
    for (column, width) in [
        (Column::Cases, CASE),
        (Column::Lists, LIST),
        (Column::Postings, 2),
    ] {
        if len(column) % width != 0 {
            return Err("a column holds part of a value");
        }
    }
    Ok(())
}

/// The digest that checks a seal's body and that its authentication code signs.
pub(crate) fn digest(body: &[u8]) -> [u8; 32] {
    let mut check = Check::new(b"fastgate seal");
    check.stream(body);
    check.finish()
}
