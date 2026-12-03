//! What the writer refuses rather than write wrong, and the spill chain it builds for a crowded
//! key.

use std::io::Cursor;

use fastgate_segment::segment::{BLOCK_MAX, BLOCK_TARGET, MAX_ENTRIES_PER_KEY, MAX_RECORD, PAGE};
use fastgate_segment::{Error, Key, Lookup, Segment, SegmentWriter};

use crate::common::{Counting, ID, Pushed, key, write};

fn write_keys(keys: &[Key]) -> Result<Vec<u8>, Error> {
    let mut sink = Cursor::new(Vec::new());
    let mut writer = SegmentWriter::new(&mut sink, ID, 1)?;
    for (i, key) in keys.iter().enumerate() {
        writer.push(1, key, &(i as u32).to_le_bytes())?;
    }
    writer.finish()?;
    Ok(sink.into_inner())
}

#[test]
fn keys_that_share_their_leading_bits_are_refused() {
    let keys: Vec<Key> = (0..1_000u64)
        .map(|n| {
            let mut k = key(n);
            k[..8].copy_from_slice(&[0x42; 8]);
            k
        })
        .collect();
    assert!(matches!(write_keys(&keys), Err(Error::Limit(_))));
}

#[test]
fn more_entries_than_one_key_may_hold_are_refused() {
    let keys = vec![key(1); MAX_ENTRIES_PER_KEY + 1];
    assert!(matches!(write_keys(&keys), Err(Error::Limit(_))));
}

#[test]
fn a_crowded_key_spills_and_reads_back_whole_and_in_order() {
    let mut keys = vec![key(1); MAX_ENTRIES_PER_KEY];
    keys.extend((2..60).map(key));
    let bytes = write_keys(&keys).expect("128 entries under one key fit");
    let segment = Segment::open(Counting::new(bytes)).expect("the segment opens");
    segment.verify().expect("the whole file checks");
    let before = segment.source().reads();
    let Ok(Lookup::Found(found)) = segment.find(&key(1)) else {
        panic!("the crowded key is not found");
    };
    let order: Vec<u32> = found
        .iter()
        .map(|r| u32::from_le_bytes(r.bytes[..4].try_into().unwrap()))
        .collect();
    assert_eq!(order, (0..MAX_ENTRIES_PER_KEY as u32).collect::<Vec<_>>());
    assert!(
        segment.source().reads() - before >= 3,
        "two index pages at least, then the block"
    );
}

#[test]
fn a_record_over_the_limit_is_refused() {
    let mut sink = Cursor::new(Vec::new());
    let mut writer = SegmentWriter::new(&mut sink, ID, 1).expect("a writer");
    let big = vec![0u8; MAX_RECORD + 1];
    assert!(matches!(
        writer.push(1, &key(1), &big),
        Err(Error::Limit(_))
    ));
}

#[test]
fn the_short_tail_still_occupies_a_full_ordinary_block() {
    let (_, written) = write(&[
        Pushed {
            kind: 0,
            key: key(1),
            bytes: vec![0; BLOCK_TARGET - 80],
        },
        Pushed {
            kind: 0,
            key: key(2),
            bytes: Vec::new(),
        },
    ]);
    assert_eq!(written.blocks, 2);
    let tail_pages = (written.places[1].to_bits() >> 16) as u16;
    assert_eq!(usize::from(tail_pages) * PAGE, BLOCK_TARGET);
}

#[test]
fn an_oversized_record_spans_full_blocks_and_one_padded_tail_in_one_read() {
    let (bytes, written) = write(&[
        Pushed {
            kind: 0,
            key: key(1),
            bytes: vec![9; BLOCK_MAX],
        },
        Pushed {
            kind: 0,
            key: key(2),
            bytes: Vec::new(),
        },
    ]);
    let big = written.places[0];
    assert_eq!(written.blocks, 2, "the next record has its own block");
    let pages = (big.to_bits() >> 16) as u16;
    assert_eq!(usize::from(pages) * PAGE, BLOCK_MAX + BLOCK_TARGET);
    let segment = Segment::open(Counting::new(bytes)).expect("a segment");
    let before = segment.source().reads();
    let Ok(Lookup::Found(found)) = segment.at(big, &key(1)) else {
        panic!("the oversized record is missing");
    };
    assert_eq!(found[0].bytes, vec![9; BLOCK_MAX]);
    assert_eq!(segment.source().reads() - before, 1);
}
