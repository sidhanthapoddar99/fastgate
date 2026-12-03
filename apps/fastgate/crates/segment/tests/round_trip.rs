//! Every record written is read back, by key, by place and in order.

use std::fs::File;
use std::io::BufWriter;

use fastgate_segment::{Key, Lookup, Place, Segment, SegmentWriter};

use crate::common::rng::Rng;
use crate::common::{ID, Pushed, absent, by_key, records, same, scratch, write};

/// Writes `n` records, then checks the whole file, the scan, a look-up of every `sample`-th key,
/// a look-up by place, and absent keys.
fn round_trip(n: usize, sample: usize) {
    let mut rng = Rng::new(n as u64);
    let pushed = records(n, &mut rng);
    let (bytes, written) = write(&pushed);
    assert_eq!(written.places.len(), n);
    assert_eq!(written.bytes, bytes.len() as u64);
    let segment = Segment::open(bytes).expect("the segment opens");
    let summary = segment.verify().expect("the whole file checks");
    assert_eq!(summary.records, n as u64);
    assert_eq!(segment.records(), n as u64);
    scan_holds(&segment, &pushed, &written.places);
    for (key, indices) in by_key(&pushed).iter().step_by(sample) {
        key_holds(&segment, key, indices, &pushed, &written.places);
    }
    for m in 0..200 {
        assert_eq!(
            segment.find(&absent(m)).expect("no system error"),
            Lookup::Absent
        );
    }
}

/// The scan hands out every record pushed, in push order.
fn scan_holds(segment: &Segment<Vec<u8>>, pushed: &[Pushed], places: &[Place]) {
    let mut scanned = Vec::new();
    segment
        .scan(|record| scanned.push(record))
        .expect("the scan reads every block");
    assert_eq!(scanned.len(), pushed.len());
    for (i, record) in scanned.iter().enumerate() {
        assert!(
            same(record, pushed, places, i),
            "record {i} differs in the scan"
        );
    }
}

/// A look-up finds every entry under `key` in push order, and a kept place finds its record.
fn key_holds(
    segment: &Segment<Vec<u8>>,
    key: &Key,
    indices: &[usize],
    pushed: &[Pushed],
    places: &[Place],
) {
    let Lookup::Found(found) = segment.find(key).expect("no system error") else {
        panic!("a stored key is not found");
    };
    assert_eq!(
        found.len(),
        indices.len(),
        "every entry under the key, no other"
    );
    for (record, &i) in found.iter().zip(indices) {
        assert!(
            same(record, pushed, places, i),
            "entries come back in push order"
        );
    }
    let first = indices[0];
    let at = segment.at(places[first], key).expect("no system error");
    assert!(matches!(&at, Lookup::Found(r) if r.len() == 1 && same(&r[0], pushed, places, first)));
}

#[test]
fn one_record_round_trips() {
    round_trip(1, 1);
}

#[test]
fn a_hundred_records_round_trip() {
    round_trip(100, 1);
}

#[test]
fn ten_thousand_records_round_trip() {
    round_trip(10_000, 1);
}

#[test]
fn two_hundred_thousand_records_round_trip() {
    round_trip(200_000, 37);
}

#[test]
fn an_empty_segment_finds_nothing_and_checks_whole() {
    let (bytes, written) = write(&[]);
    assert!(written.places.is_empty());
    let segment = Segment::open(bytes).expect("the segment opens");
    assert_eq!(segment.verify().expect("checks whole").records, 0);
    assert_eq!(
        segment.find(&absent(1)).expect("no system error"),
        Lookup::Absent
    );
}

#[test]
fn a_place_that_names_another_record_reads_as_absent() {
    let mut rng = Rng::new(3);
    let pushed = records(50, &mut rng);
    let (bytes, written) = write(&pushed);
    let segment = Segment::open(bytes).expect("the segment opens");
    let other = &pushed[12];
    assert_ne!(pushed[10].key, other.key);
    assert_eq!(
        segment
            .at(written.places[10], &other.key)
            .expect("no system error"),
        Lookup::Absent
    );
}

#[test]
fn a_segment_written_to_a_file_reads_back_through_positioned_reads() {
    let folder = scratch();
    let path = folder.path().join("one.seg");
    let mut rng = Rng::new(8);
    let pushed: Vec<Pushed> = records(2_000, &mut rng);
    let file = File::create_new(&path).expect("a new file");
    let mut sink = BufWriter::new(file);
    let mut writer = SegmentWriter::new(&mut sink, ID, 4).expect("a writer");
    for record in &pushed {
        writer
            .push(record.kind, &record.key, &record.bytes)
            .expect("a record");
    }
    let written = writer.finish().expect("a finished segment");
    drop(sink);
    assert_eq!(
        std::fs::metadata(&path).expect("the file").len(),
        written.bytes
    );

    let segment = Segment::open(File::open(&path).expect("opens")).expect("the segment opens");
    assert_eq!((segment.id(), segment.generation()), (ID, 4));
    segment.verify().expect("the whole file checks");
    for (key, indices) in by_key(&pushed) {
        let Ok(Lookup::Found(found)) = segment.find(&key) else {
            panic!("a stored key is not found in the file");
        };
        assert_eq!(found.len(), indices.len());
    }
}
