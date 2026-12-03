//! Damaged files: a flipped bit, a cut or a grown file, and random bytes. A reader returns the
//! record that was written, or nothing, or an error, and never another record or a panic.

use fastgate_segment::{Key, Lookup, Record, Segment};

use crate::common::rng::Rng;
use crate::common::{Pushed, absent, by_key, records, same, write};

const PAGE: usize = 4096;
const FOOTER: usize = 136;

/// A small segment, a few blocks and pages, and the expected records under each key.
fn small() -> (Vec<Pushed>, Vec<u8>, fastgate_segment::Written) {
    let mut rng = Rng::new(31);
    let pushed = records(150, &mut rng);
    let (bytes, written) = write(&pushed);
    (pushed, bytes, written)
}

/// Byte positions to flip: spread through the header, every block, every index page and the
/// footer, with the fields a reader acts on included: page counts and flags, record heads and keys.
fn positions(bytes: &[u8], written: &fastgate_segment::Written) -> Vec<usize> {
    let footer = bytes.len() - FOOTER;
    let index = footer - written.index_pages as usize * PAGE;
    let mut out: Vec<usize> = (0..PAGE).step_by(271).collect();
    out.extend((PAGE..index).step_by(997));
    for page in 0..written.index_pages as usize {
        let start = index + page * PAGE;
        out.extend((start..start + PAGE).step_by(397));
        out.extend([
            start,
            start + 32,
            start + 4000,
            start + 4002,
            start + PAGE - 1,
        ]);
    }
    for place in written.places.iter().step_by(7) {
        let bits = place.to_bits();
        let block = (bits >> 32) as usize * PAGE;
        let record = block + (bits & 0xffff) as usize;
        out.extend([
            block,
            block + 4,
            record,
            record + 4,
            record + 8,
            record + 39,
        ]);
    }
    out.extend((footer..bytes.len()).step_by(5));
    out
}

#[test]
fn a_flipped_bit_gives_the_written_record_or_nothing_never_another_record() {
    let (pushed, bytes, written) = small();
    let keys = by_key(&pushed);
    let positions = positions(&bytes, &written);
    assert!(positions.len() > 250);
    for (n, &at) in positions.iter().enumerate() {
        let mut copy = bytes.clone();
        copy[at] ^= 1 << (n % 8);
        let Ok(segment) = Segment::open(copy) else {
            continue;
        };
        for (key, indices) in &keys {
            match segment.find(key) {
                Ok(Lookup::Found(found)) => {
                    assert_eq!(
                        found.len(),
                        indices.len(),
                        "byte {at}: a partial or padded answer"
                    );
                    for (record, &i) in found.iter().zip(indices) {
                        assert!(
                            same(record, &pushed, &written.places, i),
                            "byte {at}: another record"
                        );
                    }
                }
                Ok(Lookup::Absent) => {
                    panic!("byte {at}: a stored key reads as absent, not damaged")
                }
                Ok(Lookup::Damaged(_)) | Err(_) => {}
            }
        }
        assert!(
            segment.verify().is_err(),
            "byte {at}: the full check misses a flipped bit"
        );
    }
}

#[test]
fn a_cut_or_grown_file_is_refused() {
    let (_, bytes, _) = small();
    let mut cuts: Vec<usize> = (0..bytes.len()).step_by(1999).collect();
    cuts.extend([0, 1, PAGE - 1, PAGE, bytes.len() - FOOTER, bytes.len() - 1]);
    for len in cuts {
        assert!(
            Segment::open(bytes[..len].to_vec()).is_err(),
            "a file cut to {len} bytes opened"
        );
    }
    let mut grown = bytes.clone();
    grown.push(0);
    assert!(
        Segment::open(grown).is_err(),
        "a file one byte longer opened"
    );
}

#[test]
fn random_bytes_never_panic_the_reader() {
    let mut rng = Rng::new(41);
    for _ in 0..300 {
        let len = rng.below(3 * PAGE as u64) as usize;
        assert!(Segment::open(rng.bytes(len)).is_err());
    }
    let (pushed, bytes, _) = small();
    let probe: Vec<Key> = by_key(&pushed).iter().map(|(k, _)| *k).take(50).collect();
    for round in 0..200 {
        let mut copy = bytes.clone();
        let start = PAGE + rng.below((bytes.len() - PAGE - FOOTER) as u64) as usize;
        let end = (start + 1 + rng.below(9000) as usize).min(bytes.len() - FOOTER);
        rng.fill(&mut copy[start..end]);
        let segment = Segment::open(copy).expect("the header and footer are whole");
        for key in probe.iter().chain([&absent(round)]) {
            if let Ok(Lookup::Found(found)) = segment.find(key) {
                assert!(found.iter().all(|r: &Record| &r.key == key));
            }
        }
        assert!(segment.verify().is_err());
        let _ = segment.scan(|_| {});
    }
}
