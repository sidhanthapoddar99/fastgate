//! The seal's tests column: what the builder writes, what the index reads back, and what each
//! refuses.

use fastgate_cut::{Asked, CaseId, Error, RecordedCase, SplitMix64, TargetIndex, TestsColumn};
use fastgate_segment::seal::CASE;
use fastgate_segment::{Node, Seal, SealBuilder, Span, Unit};

use crate::common::{self, FRESH, case, id, ids, mac, row};

#[test]
fn the_tests_column_round_trips() {
    let cases = vec![
        case(4, 9, &[7, 5, 5], Some(1_700_000_004)),
        case(0, 1, &[5, 7, 2], FRESH),
        case(2, 1, &[7, 2, 5], None),
        case(3, 9, &[5, 7], FRESH),
        case(1, 6, &[2, 3], FRESH),
        case(5, 6, &[3, 2, 3], None),
    ];
    let column = TestsColumn::build(cases, &[2, 0]).expect("a column");
    assert_eq!(column.cases(), 6);
    assert_eq!(column.classes(), [[1; 32], [6; 32], [9; 32]]);
    let classes: Vec<_> = (0..6)
        .map(|n| column.class_of(n).expect("a case"))
        .collect();
    assert_eq!(classes, [0, 1, 0, 2, 2, 1]);
    let passed: Vec<Vec<CaseId>> = column
        .pass_sets()
        .iter()
        .map(|s| s.ids().to_vec())
        .collect();
    assert_eq!(passed, [ids(&[0]), ids(&[1]), ids(&[3, 4])]);

    let seal = common::seal(10, &column);
    let index = TargetIndex::read(&seal, 0).expect("an index");
    assert_case_rows(&index, &column, &classes);
    assert_postings(&index);
}

fn assert_case_rows(index: &TargetIndex<'_>, column: &TestsColumn, classes: &[u32]) {
    assert_eq!(index.key(), &[7; 32]);
    assert_eq!(index.cases(), 6);
    for n in 0..6 {
        assert_eq!(index.id(n), Some(id(n)));
        assert_eq!(index.class(n), Some(row(classes[n as usize])));
        assert_eq!(index.find(&id(n)), Some(n));
        let digest = column.classes()[classes[n as usize] as usize];
        assert_eq!(index.class_unit(n).map(|unit| unit.w), Some(digest));
    }
    assert_eq!(index.find(&id(6)), None);
    assert_eq!(index.id(6), None);
    let times: Vec<_> = (0..6).map(|n| index.pass(n)).collect();
    assert_eq!(
        times,
        [FRESH, FRESH, None, FRESH, Some(1_700_000_004), None]
    );
    assert_eq!(common::ones(index.passed()), [0, 1, 3, 4]);
}

fn assert_postings(index: &TargetIndex<'_>) {
    let asked = |label| match index.asked(label) {
        Asked::Not => "not".to_string(),
        Asked::Every => "every".to_string(),
        Asked::Cases(cases) => format!("{:?}", cases.iter().collect::<Vec<_>>()),
    };
    let labels: Vec<_> = (0..10).map(asked).collect();
    let expected = [
        "every",
        "not",
        "every",
        "[1, 5]",
        "not",
        "[0, 2, 3, 4]",
        "not",
        "[0, 2, 3, 4]",
        "not",
        "not",
    ];
    assert_eq!(labels, expected);
}

#[test]
fn a_large_column_round_trips_through_its_blocks() {
    let mut random = SplitMix64::new(11);
    let cases: Vec<RecordedCase> = (0..1_000)
        .map(|n| {
            let class = (n % 37) as u8;
            let asked = vec![3 + u32::from(class), 50 + u32::from(class) % 5];
            let pass = (n % 3 != 0).then_some(1_000 + u64::from(n));
            case(n, class, &asked, pass)
        })
        .collect();
    let column = TestsColumn::build(shuffled(cases, &mut random), &[0, 1]).expect("a column");
    let seal = common::seal(64, &column);
    let index = TargetIndex::read(&seal, 0).expect("an index");
    assert_eq!(index.cases(), 1_000);
    for n in 0..1_000u32 {
        let class = column.class_of(n).expect("a case");
        assert_eq!(column.classes()[class as usize], [(n % 37) as u8; 32]);
        assert_eq!(index.class(n), Some(row(class)));
        assert_eq!(index.pass(n), (n % 3 != 0).then_some(1_000 + u64::from(n)));
    }
    let Asked::Cases(cases) = index.asked(3) else {
        panic!("label 3 is asked by class 0");
    };
    let expected: Vec<u16> = (0..1_000u16).filter(|n| n % 37 == 0).collect();
    assert_eq!(cases.iter().collect::<Vec<_>>(), expected);
}

fn shuffled(mut cases: Vec<RecordedCase>, random: &mut SplitMix64) -> Vec<RecordedCase> {
    use fastgate_cut::Random;
    for i in (1..cases.len()).rev() {
        let j = (random.next_u64() % (i as u64 + 1)) as usize;
        cases.swap(i, j);
    }
    cases
}

#[test]
fn the_builder_refuses_what_it_cannot_write_truthfully() {
    let twice = vec![case(0, 0, &[], FRESH), case(0, 1, &[], FRESH)];
    assert!(matches!(
        TestsColumn::build(twice, &[]),
        Err(Error::Invalid(_))
    ));
    let split = vec![case(0, 0, &[3], FRESH), case(1, 0, &[4], FRESH)];
    assert!(matches!(
        TestsColumn::build(split, &[]),
        Err(Error::Invalid(_))
    ));
    let at_zero = vec![case(0, 0, &[], Some(0))];
    assert!(matches!(
        TestsColumn::build(at_zero, &[]),
        Err(Error::Invalid(_))
    ));
    let many = (0..65_537).map(|n| case(n, 0, &[], None)).collect();
    assert!(matches!(
        TestsColumn::build(many, &[]),
        Err(Error::Limit(_))
    ));

    let column = TestsColumn::build(vec![case(0, 0, &[], FRESH)], &[]).expect("a column");
    let mut builder = SealBuilder::new(b"", b"");
    assert!(matches!(
        column.write(&mut builder, &[0; 32], &[]),
        Err(Error::Invalid(_))
    ));
}

#[test]
fn a_common_label_asked_by_one_case_stays_common() {
    let cases = vec![case(0, 0, &[1, 2], FRESH), case(1, 1, &[2], FRESH)];
    let column = TestsColumn::build(cases, &[1]).expect("a column");
    assert_eq!(
        column.classes().len(),
        2,
        "label 1 is common, so the classes differ by digest"
    );
    let seal = common::seal(4, &column);
    let index = TargetIndex::read(&seal, 0).expect("an index");
    assert!(matches!(index.asked(1), Asked::Every));
    let Asked::Cases(cases) = index.asked(2) else {
        panic!("label 2 is asked by both cases");
    };
    assert_eq!(cases.iter().collect::<Vec<_>>(), [0, 1]);
}

/// A seal whose one target holds `records` as its case records, written past the column builder,
/// with `units` unit rows.
fn raw_seal(records: &[[u8; CASE]], units: u32) -> Seal {
    raw_seal_with_postings(records, units, &[])
}

fn raw_seal_with_postings(records: &[[u8; CASE]], units: u32, lists: &[(u32, &[u16])]) -> Seal {
    let mut builder = SealBuilder::new(b"", b"");
    builder.label(b"root", &[0; 80], &[0; 32]).expect("a label");
    let root = Node {
        label: 0,
        entries: Span::default(),
        children: Span::default(),
    };
    builder.node(&root, &[0; 32]).expect("a node");
    for _ in 0..units {
        let unit = Unit {
            w: [0; 32],
            x: [0; 32],
            k: [0; 32],
            root: 0,
            pass: None,
            flags: 0,
        };
        builder.unit(&unit).expect("a unit");
    }
    builder.target(&[1; 32], records, lists).expect("a target");
    let unsealed = builder.finish().expect("a seal");
    let code = mac(unsealed.digest());
    Seal::open(unsealed.seal(&code), mac).expect("an open seal")
}

#[test]
fn a_posting_cannot_include_only_part_of_one_class() {
    let records = [record(0, 0), record(1, 0)];
    let seal = raw_seal_with_postings(&records, 1, &[(0, &[0])]);
    assert!(matches!(
        TargetIndex::read(&seal, 0),
        Err(Error::Malformed(_))
    ));
}

#[test]
fn a_seal_can_address_its_last_supported_case() {
    let limit = fastgate_segment::seal::MAX_CASES as u32;
    let cases = (0..limit)
        .map(|number| case(number, 0, &[1], FRESH))
        .collect();
    let column = TestsColumn::build(cases, &[]).expect("a column");
    let seal = common::seal(2, &column);
    let index = TargetIndex::read(&seal, 0).expect("an index");
    assert_eq!(index.id(limit - 1), Some(id(limit - 1)));
    assert_eq!(index.id(limit), None);
    let Asked::Cases(cases) = index.asked(1) else {
        panic!("extra label")
    };
    assert_eq!(cases.iter().last(), Some(u16::MAX));
    assert_eq!(cases.len(), limit as usize);
}

/// A well-formed record for case `n` of class unit `class`, passed at time 5.
fn record(n: u32, class: u32) -> [u8; CASE] {
    let mut bytes = [0u8; CASE];
    bytes[..32].copy_from_slice(&id(n).0);
    bytes[32..36].copy_from_slice(&class.to_le_bytes());
    bytes[36..40].copy_from_slice(&1u32.to_le_bytes());
    bytes[40..48].copy_from_slice(&5u64.to_le_bytes());
    bytes
}

#[test]
fn the_index_refuses_case_records_that_break_the_layout() {
    let good = [record(0, 0), record(1, 1)];
    assert!(TargetIndex::read(&raw_seal(&good, 2), 0).is_ok());
    assert!(matches!(
        TargetIndex::read(&raw_seal(&good, 2), 1),
        Err(Error::Invalid(_))
    ));

    let mut damaged: Vec<(&str, [[u8; CASE]; 2])> = Vec::new();
    let mut flag = good;
    flag[1][37] = 1;
    damaged.push(("an unknown flag", flag));
    let mut late = good;
    late[1][40..48].fill(0);
    damaged.push(("a pass with no time", late));
    let mut timed = good;
    timed[0][36] = 0;
    damaged.push(("a time with no pass", timed));
    let mut spare = good;
    spare[0][63] = 1;
    damaged.push(("a spare byte", spare));
    damaged.push(("cases out of order", [record(1, 0), record(0, 0)]));
    damaged.push(("one ID twice", [record(1, 0), record(1, 1)]));
    damaged.push(("a class outside the units", [record(0, 0), record(1, 2)]));
    for (what, records) in damaged {
        let seal = raw_seal(&records, 2);
        assert!(
            matches!(TargetIndex::read(&seal, 0), Err(Error::Malformed(_))),
            "{what} must be refused"
        );
    }
}

#[test]
fn authentic_random_case_records_never_panic_the_index() {
    use fastgate_cut::Random;
    let mut random = SplitMix64::new(5);
    for round in 0..200 {
        let count = (random.next_u64() % 6) as usize;
        let mut records = vec![[0u8; CASE]; count];
        for record in &mut records {
            for chunk in record.chunks_mut(8) {
                let n = random.next_u64().to_le_bytes();
                chunk.copy_from_slice(&n[..chunk.len()]);
            }
            if round % 2 == 0 {
                record[32..36].copy_from_slice(&0u32.to_le_bytes());
                record[48..].fill(0);
            }
        }
        let seal = raw_seal(&records, 1);
        if let Ok(index) = TargetIndex::read(&seal, 0) {
            for n in 0..=index.cases() {
                let _ = (index.id(n), index.class(n), index.pass(n));
            }
        }
    }
}
