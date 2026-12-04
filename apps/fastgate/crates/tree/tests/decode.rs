//! The strict decoder: each malformation and each limit is an error, never a smaller shape.

use crate::common::{Bytes, checkout, flat, root_record};
use fastgate_tree::{Ask, Digest, Error, Shape};
use std::collections::HashMap;

const READ: u8 = 1 << 2;
const ENTER: u8 = 1 << 5;

/// Decodes the shape whose root record is `root`, with `nodes` in the store.
fn decode(root: Vec<u8>, nodes: Vec<Vec<u8>>) -> fastgate_tree::Result<Shape> {
    let digest = Digest::of(&root);
    let mut store: HashMap<Digest, Vec<u8>> =
        nodes.into_iter().map(|n| (Digest::of(&n), n)).collect();
    store.insert(digest, root);
    Shape::decode(&digest, |d| store.get(d).cloned())
}

/// A checkout whose one node holds `node`.
fn with_node(node: Vec<u8>) -> fastgate_tree::Result<Shape> {
    let root = root_record(&[(b"checkout", ENTER, Some(Digest::of(&node)))]);
    decode(root, vec![node])
}

fn node_with_ask(ask: &[u8]) -> Vec<u8> {
    let mut node = Bytes::new(b"shape");
    node.u32(1).field(b"a").field(ask).field(&[]);
    node.0
}

#[test]
fn a_well_formed_shape_decodes() {
    let node = flat(&[(b"a.rs", READ, None), (b"b.rs", READ, None)]);
    assert_eq!(with_node(node).map(|s| s.label_count()), Ok(3));
}

#[test]
fn a_stable_directory_question_round_trips() {
    let mut node = Bytes::new(b"shape");
    node.u32(1).field(b"directory").field(&[0, 0, 4]).field(&[]);
    let record = node.0;
    let shape = with_node(record.clone()).expect("decode the pinned directory question");
    assert_eq!(shape.encode()[1].1, record);
}

#[test]
fn trailing_bytes_are_refused() {
    let mut node = flat(&[(b"a.rs", READ, None)]);
    node.push(0);
    assert_eq!(with_node(node), Err(Error::TrailingBytes));
    let mut root = root_record(&[(b"host", READ, None)]);
    root.extend_from_slice(&[0; 8]);
    assert_eq!(decode(root, vec![]), Err(Error::TrailingBytes));
}

#[test]
fn duplicate_and_unsorted_names_are_refused() {
    let dup = flat(&[(b"a.rs", READ, None), (b"a.rs", READ, None)]);
    assert_eq!(with_node(dup), Err(Error::Duplicate("names")));
    let unsorted = flat(&[(b"b.rs", READ, None), (b"a.rs", READ, None)]);
    assert_eq!(with_node(unsorted), Err(Error::Unsorted("names")));
    let roots = root_record(&[(b"host", READ, None), (b"checkout", READ, None)]);
    assert_eq!(decode(roots, vec![]), Err(Error::Unsorted("roots")));
}

#[test]
fn a_nul_or_a_slash_in_a_name_is_refused() {
    assert_eq!(
        with_node(flat(&[(b"a\0b", READ, None)])),
        Err(Error::BadName)
    );
    assert_eq!(
        with_node(flat(&[(b"a/b", READ, None)])),
        Err(Error::BadName)
    );
    assert_eq!(with_node(flat(&[(b"..", READ, None)])), Err(Error::BadName));
}

#[test]
fn unknown_tags_and_noncanonical_asks_are_refused() {
    let mut node = Bytes::new(b"shape2");
    node.u32(0);
    assert_eq!(with_node(node.0), Err(Error::UnknownTag));
    let mut bad_ask = Bytes::new(b"shape");
    bad_ask.u32(1).field(b"a").field(&[1, 0]).field(&[]);
    assert_eq!(with_node(bad_ask.0), Err(Error::BadField("ask")));
    assert_eq!(
        with_node(node_with_ask(&[0, 0, 0x10])),
        Err(Error::BadAsk(0x10_0000))
    );
    assert_eq!(
        with_node(node_with_ask(&[1, 0, 1])),
        Err(Error::BadAsk(0x1_0001))
    );
    assert_eq!(with_node(flat(&[(b"a", 0, None)])), Err(Error::BadAsk(0)));
    let mut root = Bytes::new(b"shape-root");
    root.u32(2).u32(0);
    assert_eq!(decode(root.0, vec![]), Err(Error::BadField("format")));
}

#[test]
fn special_questions_keep_distinct_canonical_bytes() {
    for (bytes, ask) in [
        (&[0x80][..], Ask::FILESYSTEM_KIND),
        (&[0, 0x80][..], Ask::DIRECTORY_ANCHOR),
        (
            &[0, 0x80, 1][..],
            Ask::DIRECTORY_ANCHOR | Ask::LEASE_ANCESTOR_STAT,
        ),
        (&[0, 0, 2][..], Ask::CONTROLLING_TERMINAL_DEVICE),
        (&[0, 0, 4][..], Ask::STABLE_DIRECTORY),
    ] {
        let node = node_with_ask(bytes);
        let shape = with_node(node.clone()).unwrap();
        assert_eq!(shape.ask(shape.find(&checkout("a")).unwrap()), ask);
        assert!(shape.encode().contains(&(Digest::of(&node), node)));
    }
    let child = flat(&[(b"leaf", READ, None)]);
    let mut parent = Bytes::new(b"shape");
    parent
        .u32(1)
        .field(b"a")
        .field(&[ENTER, 0, 8])
        .field(&Digest::of(&child).0);
    let shape = with_node_chain(vec![child, parent.0.clone()]).unwrap();
    assert_eq!(
        shape.ask(shape.find(&checkout("a")).unwrap()),
        Ask::ENTER | Ask::HOST_PSEUDO_PARENT
    );
    assert!(shape.encode().contains(&(parent.digest(), parent.0)));

    for bytes in [&[0x80, 0][..], &[0, 0x80, 0][..], &[0, 0, 1, 0][..]] {
        assert_eq!(with_node(node_with_ask(bytes)), Err(Error::BadField("ask")));
    }
}

#[test]
fn lengths_and_counts_past_the_bytes_are_refused() {
    let mut huge_field = Bytes::new(b"shape");
    huge_field.u32(1);
    huge_field.0.extend_from_slice(&u64::MAX.to_le_bytes());
    assert_eq!(with_node(huge_field.0), Err(Error::Truncated));
    let mut huge_count = Bytes::new(b"shape");
    huge_count.u32(u32::MAX);
    assert_eq!(with_node(huge_count.0), Err(Error::Truncated));
    let mut short = flat(&[(b"a.rs", READ, None)]);
    short.pop();
    assert_eq!(with_node(short), Err(Error::Truncated));
}

/// A chain of `depth` directories, each holding the next, the last holding one file.
fn chain(depth: usize) -> fastgate_tree::Result<Shape> {
    let mut nodes = vec![flat(&[(b"leaf", READ, None)])];
    for _ in 1..depth {
        let child = Digest::of(nodes.last().unwrap());
        nodes.push(flat(&[(b"d", ENTER, Some(child))]));
    }
    with_node_chain(nodes)
}

fn with_node_chain(nodes: Vec<Vec<u8>>) -> fastgate_tree::Result<Shape> {
    let top = Digest::of(nodes.last().unwrap());
    decode(root_record(&[(b"checkout", ENTER, Some(top))]), nodes)
}

#[test]
fn depth_over_64_is_refused() {
    assert_eq!(chain(64).map(|s| s.label_count()), Ok(65));
    assert_eq!(chain(65), Err(Error::TooDeep));
}

#[test]
fn a_node_over_1_mib_is_refused_before_it_is_read() {
    let blob = vec![7; (1 << 20) + 1];
    assert_eq!(with_node(blob), Err(Error::NodeTooLarge((1 << 20) + 1)));
}

#[test]
fn a_plan_past_100_000_labels_is_refused_however_few_nodes_hold_it() {
    let names: Vec<Vec<u8>> = (0..64).map(|i| format!("n{i:02}").into_bytes()).collect();
    let level = |ask: u8, child: Option<Digest>| {
        let entries: Vec<_> = names.iter().map(|n| (n.as_slice(), ask, child)).collect();
        flat(&entries)
    };
    let leaf = level(READ, None);
    let middle = level(ENTER, Some(Digest::of(&leaf)));
    let top = level(ENTER, Some(Digest::of(&middle)));
    assert_eq!(
        with_node_chain(vec![leaf, middle, top]),
        Err(Error::TooManyLabels)
    );
}

#[test]
fn a_missing_or_damaged_node_is_refused() {
    let node = flat(&[(b"a.rs", READ, None)]);
    let root = root_record(&[(b"checkout", ENTER, Some(Digest::of(&node)))]);
    assert_eq!(
        decode(root.clone(), vec![]),
        Err(Error::MissingNode(Digest::of(&node)))
    );
    let digest = Digest::of(&root);
    let wrong = flat(&[(b"b.rs", READ, None)]);
    let fetch = |d: &Digest| {
        Some(if *d == digest {
            root.clone()
        } else {
            wrong.clone()
        })
    };
    assert_eq!(
        Shape::decode(&digest, fetch),
        Err(Error::DigestMismatch(Digest::of(&node)))
    );
}

#[test]
fn bytes_that_are_not_the_one_encoding_are_refused() {
    let file = flat(&[(b"a", READ, None)]);
    let child_without_enter = flat(&[(b"d", READ, Some(Digest::of(&file)))]);
    assert!(matches!(
        with_node_chain(vec![file.clone(), child_without_enter]),
        Err(Error::NonCanonical(_))
    ));
    let enter_without_child = flat(&[(b"d", ENTER, None)]);
    assert!(matches!(
        with_node(enter_without_child),
        Err(Error::NonCanonical(_))
    ));
    let names: Vec<Vec<u8>> = (0..65).map(|i| format!("n{i:02}").into_bytes()).collect();
    let entries: Vec<_> = names.iter().map(|n| (n.as_slice(), READ, None)).collect();
    assert!(matches!(
        with_node(flat(&entries)),
        Err(Error::NonCanonical(_))
    ));
}

#[test]
fn a_split_with_too_few_names_or_a_name_in_the_wrong_part_is_refused() {
    let empty = flat(&[]);
    let mut part = Bytes::new(b"shape-part");
    part.u32(0);
    let empty_part = part.0;
    let mut head = Bytes::new(b"shape-split");
    for _ in 0..16 {
        head.field(&Digest::of(&empty_part).0);
    }
    assert!(matches!(
        with_node_chain(vec![empty_part.clone(), head.0]),
        Err(Error::NonCanonical(_))
    ));
    let mut misplaced = Bytes::new(b"shape-part");
    misplaced.u32(1).field(b"a").field(&[READ]).field(&[]);
    let mut head = Bytes::new(b"shape-split");
    let digests: Vec<Digest> = (0..16).map(|_| Digest::of(&misplaced.0)).collect();
    for digest in &digests {
        head.field(&digest.0);
    }
    let result = decode(
        root_record(&[(b"checkout", ENTER, Some(head.digest()))]),
        vec![misplaced.0.clone(), head.0, empty],
    );
    assert!(matches!(result, Err(Error::NonCanonical(_))));
}
