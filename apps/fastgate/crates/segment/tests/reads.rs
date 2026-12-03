//! How many reads a look-up costs, counted at the source.

use fastgate_segment::{Lookup, Segment};

use crate::common::rng::Rng;
use crate::common::{Counting, absent, by_key, records, uniform, write};

#[test]
fn an_absent_key_costs_exactly_one_page_read() {
    let mut rng = Rng::new(21);
    let (bytes, _) = write(&uniform(10_000, &mut rng));
    let segment = Segment::open(Counting::new(bytes)).expect("the segment opens");
    for m in 0..2_000 {
        let before = segment_reads(&segment);
        assert_eq!(
            segment.find(&absent(m)).expect("no system error"),
            Lookup::Absent
        );
        assert_eq!(
            segment_reads(&segment) - before,
            1,
            "absent key {m} read more than its page"
        );
    }
}

#[test]
fn a_key_with_one_record_costs_a_page_read_and_a_block_read() {
    let mut rng = Rng::new(22);
    let pushed = uniform(10_000, &mut rng);
    let (bytes, written) = write(&pushed);
    let segment = Segment::open(Counting::new(bytes)).expect("the segment opens");
    for (key, indices) in by_key(&pushed)
        .iter()
        .filter(|(_, i)| i.len() == 1)
        .take(2_000)
    {
        let before = segment_reads(&segment);
        assert!(matches!(segment.find(key), Ok(Lookup::Found(r)) if r.len() == 1));
        assert_eq!(
            segment_reads(&segment) - before,
            2,
            "one page, then one block"
        );
        let before = segment_reads(&segment);
        assert!(matches!(
            segment.at(written.places[indices[0]], key),
            Ok(Lookup::Found(_))
        ));
        assert_eq!(
            segment_reads(&segment) - before,
            1,
            "a kept place is one read"
        );
    }
}

#[test]
fn a_page_crowded_by_one_key_adds_reads_only_to_its_own_chain() {
    let mut rng = Rng::new(24);
    let (bytes, _) = write(&records(10_000, &mut rng));
    let segment = Segment::open(Counting::new(bytes)).expect("the segment opens");
    let before = segment_reads(&segment);
    for m in 0..2_000 {
        assert_eq!(
            segment.find(&absent(m)).expect("no system error"),
            Lookup::Absent
        );
    }
    let reads = segment_reads(&segment) - before;
    assert!(
        reads < 2_000 + 2_000 / 50,
        "{reads} reads for 2,000 absent keys"
    );
}

#[test]
fn opening_reads_the_header_and_the_footer_only() {
    let mut rng = Rng::new(23);
    let (bytes, _) = write(&records(1_000, &mut rng));
    let segment = Segment::open(Counting::new(bytes)).expect("the segment opens");
    assert_eq!(segment_reads(&segment), 2);
}

fn segment_reads(segment: &Segment<Counting<Vec<u8>>>) -> usize {
    segment.source().reads()
}
