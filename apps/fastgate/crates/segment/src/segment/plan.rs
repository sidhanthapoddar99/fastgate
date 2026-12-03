//! Laying the index out: how many home pages, which entries go in which page, and which pages
//! spill, so that no reader follows a chain longer than four pages.

use std::collections::HashMap;

use super::page::{Entry, home};
use super::{MAX_CHAIN, MAX_ENTRIES_PER_KEY, PAGE_ENTRIES};
use crate::Error;

/// Entries a home page holds on average, about 70 % of a page, so overflow stays rare.
const FILL: usize = 70;
/// How many times the writer adds pages before it gives up on keys that bunch together.
const GROWTH_STEPS: usize = 16;

/// The laid-out index: entries in page order, and each page's slice of them with its spill flag.
pub(crate) struct Index {
    pub home_pages: u64,
    pub entries: Vec<Entry>,
    pub pages: Vec<Span>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Span {
    pub start: usize,
    pub end: usize,
    pub spill: bool,
}

/// Lays out `entries`, which are in push order. Entries under one key keep that order, so a reader
/// returns them as they were pushed.
pub(crate) fn plan(mut entries: Vec<Entry>) -> Result<Index, Error> {
    refuse_crowded_keys(&entries)?;
    let mut home_pages = entries.len().div_ceil(FILL).max(1) as u64;
    for _ in 0..GROWTH_STEPS {
        entries.sort_by_key(|e| home(&e.key, home_pages));
        if let Some(pages) = fill(&entries, home_pages) {
            return Ok(Index {
                home_pages,
                entries,
                pages,
            });
        }
        home_pages += home_pages / 4 + 1;
    }
    Err(Error::Limit(
        "the keys bunch on too few pages to keep every spill chain within four pages",
    ))
}

fn refuse_crowded_keys(entries: &[Entry]) -> Result<(), Error> {
    let mut counts: HashMap<&[u8; 32], usize> = HashMap::new();
    for entry in entries {
        let count = counts.entry(&entry.key).or_default();
        *count += 1;
        if *count > MAX_ENTRIES_PER_KEY {
            return Err(Error::Limit("more than 128 entries under one key"));
        }
    }
    Ok(())
}

/// Fills pages in order from entries sorted by home page. A page takes the waiting entries whose
/// home is at or before it; when more wait than fit, it spills into the next page. `None` when a
/// chain would be longer than the reader follows.
fn fill(entries: &[Entry], home_pages: u64) -> Option<Vec<Span>> {
    let mut pages = Vec::new();
    let (mut next, mut homed) = (0, 0);
    let mut number = 0u64;
    while number < home_pages || next < entries.len() {
        while homed < entries.len() && home(&entries[homed].key, home_pages) <= number {
            homed += 1;
        }
        let end = homed.min(next + PAGE_ENTRIES);
        pages.push(Span {
            start: next,
            end,
            spill: homed > end,
        });
        next = end;
        number += 1;
    }
    chains_fit(&pages).then_some(pages)
}

/// Whether every chain, counted from each page to the first page without the spill flag, is at
/// most four pages long.
fn chains_fit(pages: &[Span]) -> bool {
    let mut run = 0;
    for span in pages.iter().rev() {
        run = if span.spill { run + 1 } else { 1 };
        if run > MAX_CHAIN {
            return false;
        }
    }
    true
}
