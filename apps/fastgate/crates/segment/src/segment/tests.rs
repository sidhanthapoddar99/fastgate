//! Segments whose every check holds but whose contents a writer never makes: the reader must
//! refuse or miss, and never panic. A check is no secret, so these are what a hostile file holds.

use super::block;
use super::header::{self, Table};
use super::page::{self, Entry};
use super::{BLOCK_MAX, Key, Lookup, PAGE, Place, Segment, SegmentId};

use std::io;

use crate::{ReadAt, rng::Rng};

const ID: SegmentId = SegmentId([7; 16]);

/// A file from its parts, with valid header, footer and whole-file checks.
fn assemble(table: &Table, data: &[u8], pages: &[Vec<u8>]) -> Vec<u8> {
    let mut out = header::encode_header(table);
    let mut check = header::file_check();
    check.stream(data);
    out.extend_from_slice(data);
    for page in pages {
        check.stream(page);
        out.extend_from_slice(page);
    }
    check.stream(&out[..PAGE]);
    out.extend_from_slice(&header::encode_footer(table, &check.finish()));
    out
}

fn with_same_key_places(count: usize, order: &[usize]) -> Segment<Vec<u8>> {
    let key = [1; 32];
    let mut block = block::Filling::empty();
    for _ in 0..count {
        block.push(1, &key, b"").expect("a short record");
    }
    let pages = block.pages() as u16;
    let entries: Vec<_> = order
        .iter()
        .map(|&n| Entry {
            key,
            place: Place::new(1, pages, block.frames()[n].1),
        })
        .collect();
    let index: Vec<_> = entries
        .chunks(super::PAGE_ENTRIES)
        .enumerate()
        .map(|(n, entries)| {
            let more = (n + 1) * super::PAGE_ENTRIES < order.len();
            page::encode(&ID, n as u64, entries, more)
        })
        .collect();
    let table = Table {
        generation: 1,
        id: ID,
        data_pages: u64::from(pages),
        home_pages: 1,
        index_pages: index.len() as u64,
        records: order.len() as u64,
        blocks: 1,
    };
    Segment::open(assemble(&table, &block.finish(&ID, 1), &index)).expect("the tables hold")
}

#[test]
fn duplicate_same_key_places_are_damaged() {
    let segment = with_same_key_places(1, &[0, 0]);
    assert!(matches!(segment.find(&[1; 32]), Ok(Lookup::Damaged(_))));
    assert!(segment.verify().is_err());
}

#[test]
fn reordered_same_key_places_are_damaged() {
    let segment = with_same_key_places(2, &[1, 0]);
    let lookup = segment.find(&[1; 32]);
    let verified = segment.verify();
    assert!(
        matches!(lookup, Ok(Lookup::Damaged(_))) && verified.is_err(),
        "look-up: {lookup:?}, verify: {verified:?}"
    );
}

#[test]
fn too_many_same_key_places_are_damaged() {
    let count = super::MAX_ENTRIES_PER_KEY + 1;
    let order: Vec<_> = (0..count).collect();
    let segment = with_same_key_places(count, &order);
    assert!(matches!(segment.find(&[1; 32]), Ok(Lookup::Damaged(_))));
    assert!(segment.verify().is_err());
}

#[test]
fn a_spill_chain_over_four_pages_reads_as_damage() {
    let table = Table {
        generation: 1,
        id: ID,
        data_pages: 0,
        home_pages: 1,
        index_pages: 6,
        records: 0,
        blocks: 0,
    };
    let pages: Vec<_> = (0..6).map(|n| page::encode(&ID, n, &[], n < 5)).collect();
    let segment = Segment::open(assemble(&table, &[], &pages)).expect("the header and footer hold");
    assert_eq!(
        segment.find(&[0u8; 32]).expect("no system error"),
        Lookup::Damaged("a spill chain longer than four pages")
    );
    assert!(segment.verify().is_err(), "verification accepts the chain");
}

#[test]
fn inconsistent_places_in_a_block_are_damaged() {
    let key = [1; 32];
    let mut block = block::Filling::empty();
    block.push(1, &key, b"first").expect("record fits");
    block.push(1, &key, b"second").expect("record fits");
    let pages = block.pages() as u16;
    let entries = [
        Entry {
            key,
            place: Place::new(1, pages, block.frames()[0].1),
        },
        Entry {
            key,
            place: Place::new(1, pages + 1, block.frames()[1].1),
        },
    ];
    let table = Table {
        generation: 1,
        id: ID,
        data_pages: u64::from(pages),
        home_pages: 1,
        index_pages: 1,
        records: 2,
        blocks: 1,
    };
    let bytes = assemble(
        &table,
        &block.finish(&ID, 1),
        &[page::encode(&ID, 0, &entries, false)],
    );
    let segment = Segment::open(bytes).expect("a segment to look up");
    assert!(matches!(
        segment.at(entries[1].place, &key),
        Ok(Lookup::Damaged(_))
    ));
    assert!(matches!(segment.find(&key), Ok(Lookup::Damaged(_))));
}

/// A large claimed segment that only serves its header and footer. The test checks whether the
/// reader tries to fill a buffer for a block the writer could never make.
struct EmptyData(Table);

impl ReadAt for EmptyData {
    fn read_exact_at(&self, buf: &mut [u8], offset: u64) -> io::Result<()> {
        if offset == 0 {
            buf.copy_from_slice(&header::encode_header(&self.0));
        } else if self.0.footer_at() == Some(offset) {
            buf.copy_from_slice(&header::encode_footer(&self.0, &[0; 32]));
        } else {
            return Err(io::Error::other("unexpected data read"));
        }
        Ok(())
    }

    fn size(&self) -> io::Result<u64> {
        Ok(self.0.size().expect("a segment size"))
    }
}

#[test]
fn a_block_larger_than_the_writer_can_make_is_refused_before_reading() {
    let segment = Segment::open(EmptyData(Table {
        generation: 1,
        id: ID,
        data_pages: u64::from(u16::MAX),
        home_pages: 1,
        index_pages: 1,
        records: 1,
        blocks: 1,
    }))
    .expect("a large segment");
    let place = Place::new(1, u16::MAX, 8);
    assert!(matches!(
        segment.at(place, &[0; 32]),
        Ok(Lookup::Damaged(_))
    ));
}

#[test]
fn an_oversized_extent_with_two_records_is_damaged() {
    let key = [2; 32];
    let mut block = block::Filling::empty();
    block.push(1, &key, b"first").expect("record fits");
    block
        .push(1, &key, &vec![1; BLOCK_MAX])
        .expect("record starts in range");
    let pages = block.pages() as u16;
    let table = Table {
        generation: 1,
        id: ID,
        data_pages: u64::from(pages),
        home_pages: 1,
        index_pages: 1,
        records: 2,
        blocks: 1,
    };
    let place = Place::new(1, pages, block.frames()[0].1);
    let bytes = assemble(
        &table,
        &block.finish(&ID, 1),
        &[page::encode(&ID, 0, &[], false)],
    );
    let segment = Segment::open(bytes).expect("a segment header and footer");
    assert!(matches!(segment.at(place, &key), Ok(Lookup::Damaged(_))));
}

#[test]
fn a_chain_that_runs_past_the_last_page_reads_as_damage() {
    let table = Table {
        generation: 1,
        id: ID,
        data_pages: 0,
        home_pages: 2,
        index_pages: 2,
        records: 0,
        blocks: 0,
    };
    let pages: Vec<_> = (0..2).map(|n| page::encode(&ID, n, &[], true)).collect();
    let segment = Segment::open(assemble(&table, &[], &pages)).expect("the header and footer hold");
    let last_home = [0xff; 32];
    assert!(matches!(segment.find(&last_home), Ok(Lookup::Damaged(_))));
    assert!(segment.verify().is_err(), "the last page spills");
}

#[test]
fn checked_but_hostile_segments_never_panic_the_reader() {
    let mut rng = Rng::new(11);
    let pool: Vec<Key> = (0..12).map(|_| rng.array()).collect();
    let mut opened = 0;
    for _ in 0..400 {
        let Ok(segment) = Segment::open(hostile(&mut rng, &pool)) else {
            continue;
        };
        opened += 1;
        for key in pool.iter().chain([&rng.array()]) {
            let _ = segment.find(key);
            let _ = segment.at(Place::from_bits(rng.next()), key);
            let _ = segment.at(random_place(&mut rng, segment.table().data_pages), key);
        }
        let _ = segment.verify();
        let _ = segment.scan(|_| {});
    }
    assert!(
        opened > 300,
        "most forged files pass open, so the look-ups ran"
    );
}

fn hostile(rng: &mut Rng, pool: &[Key]) -> Vec<u8> {
    let data_pages = rng.below(24);
    let home_pages = 1 + rng.below(4);
    let index_pages = home_pages + rng.below(3);
    let blocks = rng.below(data_pages + 1);
    let table = Table {
        generation: rng.next(),
        id: ID,
        data_pages,
        home_pages,
        index_pages,
        records: blocks + rng.below(100),
        blocks,
    };
    let data = hostile_data(rng, data_pages, pool);
    let pages: Vec<_> = (0..index_pages)
        .map(|n| hostile_page(rng, n, data_pages, pool))
        .collect();
    assemble(&table, &data, &pages)
}

/// Blocks with valid checks over random bodies, heads that often tell the truth, and records whose
/// keys come from the pool, so look-ups reach the record walk.
fn hostile_data(rng: &mut Rng, data_pages: u64, pool: &[Key]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut first = 1u64;
    while first <= data_pages {
        let pages = 1 + rng.below((data_pages + 1 - first).min(4));
        let mut body = rng.bytes(pages as usize * PAGE - 32);
        let claimed = if rng.below(4) == 0 {
            rng.next() as u32
        } else {
            pages as u32
        };
        body[..4].copy_from_slice(&claimed.to_le_bytes());
        body[4..8].copy_from_slice(&(rng.below(40) as u32).to_le_bytes());
        let mut at = 8;
        while at + 40 + 200 < body.len() && rng.below(8) != 0 {
            let len = rng.below(200) as usize;
            body[at + 4..at + 8].copy_from_slice(&(len as u32).to_le_bytes());
            body[at + 8..at + 40].copy_from_slice(&pool[rng.below(pool.len() as u64) as usize]);
            at += 40 + len;
        }
        out.extend_from_slice(&block::forge(&ID, first, &body));
        first += pages;
    }
    out
}

fn hostile_page(rng: &mut Rng, number: u64, data_pages: u64, pool: &[Key]) -> Vec<u8> {
    let count = rng.below(101) as usize;
    let entries: Vec<Entry> = (0..count)
        .map(|_| Entry {
            key: pool[rng.below(pool.len() as u64) as usize],
            place: random_place(rng, data_pages),
        })
        .collect();
    page::encode(&ID, number, &entries, rng.below(2) == 0)
}

/// A place that usually lands in or near the data blocks.
fn random_place(rng: &mut Rng, data_pages: u64) -> Place {
    let page = rng.below(data_pages + 2) as u32;
    let pages = rng.below(5) as u16;
    let offset = if rng.below(2) == 0 {
        8
    } else {
        rng.below(1 << 16) as u16
    };
    Place::new(page, pages, offset)
}
