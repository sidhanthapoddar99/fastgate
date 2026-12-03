//! A seal round-trips every value, refuses an index past a column, and refuses a seal whose check
//! or authentication code does not hold.

use std::fs;

use fastgate_segment::seal::CASE;
use fastgate_segment::{Error, Node, Seal, SealBuilder, Span, Unit};

use crate::common::rng::Rng;
use crate::common::sealed::{Fixture, mac};
use crate::common::{Counting, scratch};

fn fixture() -> Fixture {
    Fixture::new(&mut Rng::new(51), 20_421, 10_000, 5_000, 40)
}

#[test]
fn a_seal_with_20_421_labels_round_trips() {
    let fixture = fixture();
    let seal = Seal::open(fixture.seal(), mac).expect("the seal opens");
    assert_eq!(seal.identity(), fixture.identity.as_slice());
    assert_eq!(seal.labels(), 20_421);
    for (id, (name, stamp, answer)) in fixture.labels.iter().enumerate() {
        let id = id as u32;
        assert_eq!(seal.label(id), Some(name.as_slice()));
        assert_eq!(seal.stamp(id), Some(stamp));
        assert_eq!(seal.answer(id), Some(answer));
    }
    assert_eq!(seal.stamps().len(), 20_421 * 80);
    for (id, (node, answer)) in fixture.nodes.iter().enumerate() {
        assert_eq!(seal.node(id as u32).as_ref(), Some(node));
        assert_eq!(seal.node_answer(id as u32), Some(answer));
    }
    for (index, unit) in fixture.units.iter().enumerate() {
        assert_eq!(seal.unit(index as u32).as_ref(), Some(unit));
    }
    check_target(&seal, &fixture);
}

fn check_target(seal: &Seal, fixture: &Fixture) {
    assert_eq!(seal.targets(), 1);
    let target = seal.target(0).expect("the target");
    assert_eq!(target.key(), &fixture.target);
    assert_eq!(target.cases(), 10_000);
    assert_eq!(
        target.blocks(),
        40,
        "blocks of 256 cases, the last one short"
    );
    assert_eq!(target.block(0).map(<[u8]>::len), Some(256 * CASE));
    assert_eq!(
        target.block(39).map(<[u8]>::len),
        Some((10_000 - 39 * 256) * CASE)
    );
    for (number, case) in fixture.cases.iter().enumerate() {
        assert_eq!(target.case(number as u32), Some(case));
    }
    assert_eq!(target.lists(), fixture.lists.len() as u32);
    for (label, postings) in &fixture.lists {
        let read: Vec<u16> = target.postings(*label).iter().collect();
        assert_eq!(&read, postings, "label {label}");
    }
    assert!(
        target.postings(1).is_empty(),
        "a label no case asked has no postings"
    );
    let (label, list) = target.list(3).expect("the fourth list");
    assert_eq!(
        (label, list.len()),
        (fixture.lists[3].0, fixture.lists[3].1.len())
    );
}

#[test]
fn an_index_past_the_end_is_refused() {
    let fixture = Fixture::new(&mut Rng::new(52), 300, 600, 20, 5);
    let seal = Seal::open(fixture.seal(), mac).expect("the seal opens");
    assert_eq!(seal.label(300), None);
    assert_eq!(seal.stamp(300), None);
    assert_eq!(seal.answer(u32::MAX), None);
    assert_eq!(seal.node(seal.nodes()), None);
    assert_eq!(seal.node_answer(seal.nodes()), None);
    assert_eq!(seal.unit(8), None);
    assert!(seal.target(1).is_none());
    let target = seal.target(0).expect("the target");
    assert_eq!(target.case(600), None);
    assert_eq!(target.block(target.blocks()), None);
    assert!(target.list(20).is_none());
}

#[test]
fn a_changed_byte_fails_the_check_and_another_key_fails_authentication() {
    let bytes = Fixture::new(&mut Rng::new(53), 50, 10, 5, 3).seal();
    let mut changed = bytes.clone();
    changed[300] ^= 4;
    assert!(matches!(Seal::open(changed, mac), Err(Error::Malformed(_))));
    let mut forged = bytes.clone();
    let last = forged.len() - 1;
    forged[last] ^= 1;
    assert!(matches!(
        Seal::open(forged, mac),
        Err(Error::Unauthenticated)
    ));
    assert!(matches!(
        Seal::open(bytes.clone(), |_| [0; 32]),
        Err(Error::Unauthenticated)
    ));
    for len in [0, 10, 200, bytes.len() / 2, bytes.len() - 1] {
        assert!(
            Seal::open(bytes[..len].to_vec(), mac).is_err(),
            "a seal cut to {len} bytes opened"
        );
    }
}

#[test]
fn random_bytes_never_panic_the_seal_reader() {
    let mut rng = Rng::new(54);
    for _ in 0..500 {
        let len = rng.below(2_000) as usize;
        assert!(Seal::open(rng.bytes(len), mac).is_err());
    }
}

#[test]
fn a_seal_is_read_from_its_file_in_one_read() {
    let folder = scratch();
    let path = folder.path().join("checkout.seal");
    let fixture = Fixture::new(&mut Rng::new(55), 2_000, 500, 100, 4);
    fs::write(&path, fixture.seal()).expect("the seal is written");
    let source = Counting::new(fs::File::open(&path).expect("opens"));
    let seal = Seal::read(&source, mac).expect("the seal opens");
    assert_eq!(source.reads(), 1);
    assert_eq!(seal.labels(), 2_000);
}

fn builder_with_labels(labels: u32) -> SealBuilder {
    let mut builder = SealBuilder::new(b"checkout", b"");
    for n in 0..labels {
        builder
            .label(format!("l{n}").as_bytes(), &[0; 80], &[0; 32])
            .expect("a label");
    }
    builder
}

fn node(label: u32, entries: (u32, u32), children: (u32, u32)) -> Node {
    Node {
        label,
        entries: Span {
            first: entries.0,
            count: entries.1,
        },
        children: Span {
            first: children.0,
            count: children.1,
        },
    }
}

/// Whether the builder, given four labels and then `build`, refuses to finish.
fn refused(build: impl FnOnce(&mut SealBuilder)) -> bool {
    let mut builder = builder_with_labels(4);
    build(&mut builder);
    matches!(builder.finish(), Err(Error::Malformed(_)))
}

/// Whether a target of three cases with these posting lists is refused.
fn lists_refused(lists: &[(u32, &[u16])]) -> bool {
    refused(|b| drop(b.target(&[0; 32], &[[0u8; CASE]; 3], lists)))
}

#[test]
fn the_builder_refuses_a_tree_a_reader_would_refuse() {
    let bad_node = |n: Node| refused(|b| drop(b.node(&n, &[0; 32])));
    assert!(
        bad_node(node(9, (0, 1), (0, 0))),
        "a node's label past the labels"
    );
    assert!(bad_node(node(0, (2, 3), (0, 0))), "entries past the labels");
    assert!(
        bad_node(node(0, (0, 1), (0, 1))),
        "a node that is its own child"
    );
    let unit = Unit {
        w: [0; 32],
        x: [0; 32],
        k: [0; 32],
        root: 0,
        pass: None,
        flags: 0,
    };
    assert!(
        refused(|b| drop(b.unit(&unit))),
        "a unit whose root node does not exist"
    );
}

#[test]
fn the_builder_refuses_posting_lists_a_reader_would_refuse() {
    assert!(
        lists_refused(&[(2, &[0]), (1, &[0])]),
        "lists out of label order"
    );
    assert!(
        lists_refused(&[(1, &[0]), (1, &[1])]),
        "a label listed twice"
    );
    assert!(lists_refused(&[(1, &[2, 1])]), "postings out of order");
    assert!(lists_refused(&[(1, &[3])]), "a case number past the cases");
    assert!(
        lists_refused(&[(4, &[0])]),
        "a list for a label past the labels"
    );
    assert!(!lists_refused(&[(1, &[0, 2]), (3, &[1])]), "a good target");
}

#[test]
fn a_target_with_too_many_cases_is_refused() {
    let mut builder = builder_with_labels(1);
    let cases = vec![[0u8; CASE]; 65_537];
    assert!(matches!(
        builder.target(&[0; 32], &cases, &[]),
        Err(Error::Limit(_))
    ));
}

#[test]
fn an_empty_posting_list_is_distinct_from_an_absent_label() {
    let mut builder = builder_with_labels(3);
    builder
        .target(&[0; 32], &[[0; CASE]; 5], &[(0, &[]), (2, &[0, 2, 4])])
        .expect("a target");
    let unsealed = builder.finish().expect("a seal");
    let auth = mac(unsealed.digest());
    let seal = Seal::open(unsealed.seal(&auth), mac).expect("opens");
    let target = seal.target(0).expect("the target");
    let empty = target.posting_list(0).expect("an explicit list");
    assert!(empty.is_empty());
    assert!(!empty.contains(0));
    assert!(target.posting_list(1).is_none());
    let list = target.posting_list(2).expect("a list of cases");
    assert!(list.contains(0) && list.contains(4));
    assert!(!list.contains(3) && !list.contains(u16::MAX));
}
