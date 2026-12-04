//! The question tree: building, finding, splitting wide directories, and round trips.

use crate::common::{checkout, label, shape};
use fastgate_tree::{
    Ask, Digest, Error, Label, MAX_DEPTH, MAX_LABELS, Name, Root, Shape, ShapeBuilder,
};
use std::collections::{HashMap, HashSet};

fn names(count: usize) -> Vec<(Label, Ask)> {
    (0..count)
        .map(|i| (checkout(&format!("src/file-{i:03}.rs")), Ask::READ))
        .collect()
}

fn decode(shape: &Shape) -> fastgate_tree::Result<Shape> {
    let nodes: HashMap<Digest, Vec<u8>> = shape.encode().into_iter().collect();
    Shape::decode(&shape.digest(), |d| nodes.get(d).cloned())
}

#[test]
fn every_directory_on_the_way_is_entered_and_asks_add_up() {
    let q = shape(&[
        (checkout("src/main.rs"), Ask::READ),
        (checkout("src/main.rs"), Ask::STAT),
        (checkout("src"), Ask::LIST),
    ]);
    let ask = |path: &str| q.ask(q.find(&checkout(path)).expect("asked"));
    assert_eq!(ask(""), Ask::ENTER);
    assert_eq!(ask("src"), Ask::ENTER | Ask::LIST);
    assert_eq!(ask("src/main.rs"), Ask::READ | Ask::STAT);
    assert_eq!(q.label_count(), 3);
    assert!(q.find(&checkout("src/other.rs")).is_none());
    assert!(q.find(&label(Root::Host, "")).is_none());
}

#[test]
fn every_label_is_found_again_by_its_path() {
    let mut questions = names(80);
    questions.push((
        label(Root::up(2).unwrap(), "node_modules/a/index.js"),
        Ask::READ,
    ));
    questions.push((label(Root::tool("bun").unwrap(), "bin/bun"), Ask::EXEC));
    let q = shape(&questions);
    for id in q.labels() {
        assert_eq!(q.find(&q.label(id)), Some(id));
    }
    assert_eq!(
        q.roots(),
        &[
            Root::Checkout,
            Root::up(2).unwrap(),
            Root::tool("bun").unwrap()
        ]
    );
}

#[test]
fn the_order_questions_come_in_does_not_change_the_shape() {
    let mut questions = names(70);
    let forward = shape(&questions);
    questions.reverse();
    assert_eq!(shape(&questions).digest(), forward.digest());
}

#[test]
fn a_65_name_directory_splits_16_ways_and_one_more_name_changes_one_part() {
    assert_eq!(
        shape(&names(64)).node_count(),
        2,
        "root's node and src, unsplit"
    );
    let wide = shape(&names(65));
    assert_eq!(
        wide.node_count(),
        1 + 1 + 16,
        "root's node, src's head and its 16 parts"
    );
    let wider = shape(&names(66));
    let parts = |q: &Shape| -> HashSet<Digest> {
        let head = q.child(q.find(&checkout("src")).unwrap()).unwrap().index();
        (head + 1..head + 17)
            .map(|i| q.node_digest(q.nodes().nth(i).unwrap()))
            .collect()
    };
    let shared = parts(&wide).intersection(&parts(&wider)).count();
    assert_eq!(shared, 15, "one part of sixteen changes");
}

#[test]
fn a_shape_decodes_to_itself() {
    let mut questions = names(100);
    questions.push((checkout("README.md"), Ask::EXISTS));
    questions.push((checkout("docs"), Ask::LIST | Ask::STAT));
    questions.push((label(Root::Host, "usr/lib/libc.so.6"), Ask::READ));
    let q = shape(&questions);
    let back = decode(&q).expect("decodes");
    assert_eq!(back.digest(), q.digest());
    let labels = |q: &Shape| {
        q.labels()
            .map(|id| (q.label(id), q.ask(id)))
            .collect::<Vec<_>>()
    };
    assert_eq!(labels(&back), labels(&q));
}

#[test]
fn scratch_round_trips_after_the_existing_roots() {
    let scratch = Root::parse(b"scratch").expect("scratch root");
    assert_eq!(scratch.class(), "scratch");
    for bad in [b"Scratch" as &[u8], b"scratch:", b"scratch:private"] {
        assert_eq!(Root::parse(bad), Err(Error::BadRoot));
    }
    let roots = [
        Root::Checkout,
        Root::up(1).unwrap(),
        Root::tool("bun").unwrap(),
        Root::Home,
        Root::Host,
        Root::artifact("cargo").unwrap(),
        scratch,
    ];
    let questions: Vec<_> = roots
        .iter()
        .rev()
        .map(|root| (label(root.clone(), "input"), Ask::READ))
        .collect();
    let shape = shape(&questions);
    let decoded = decode(&shape).expect("decodes scratch alongside the older roots");
    assert_eq!(decoded.roots(), roots);
    assert_eq!(decoded.digest(), shape.digest());
}

#[test]
fn encoding_names_the_root_first_and_each_node_once() {
    let questions: Vec<_> = ["a/x", "b/x"]
        .iter()
        .map(|p| (checkout(p), Ask::READ))
        .collect();
    let q = shape(&questions);
    let records = q.encode();
    assert_eq!(records[0].0, q.digest());
    assert_eq!(q.node_count(), 3);
    assert_eq!(records.len(), 3, "a/ and b/ are equal nodes, stored once");
    for (digest, bytes) in &records {
        assert_eq!(Digest::of(bytes), *digest);
    }
}

#[test]
fn names_and_roots_are_checked() {
    let long = vec![b'a'; 256];
    for bad in [&b""[..], b".", b"..", b"a/b", b"a\0b", &long] {
        assert_eq!(Name::new(bad), Err(Error::BadName));
    }
    assert!(Name::new(&long[..255]).is_ok());
    for bad in [
        "up:0", "up:65", "up:02", "tool:", "tool:a b", "artifact", "bogus", "Home",
    ] {
        assert_eq!(Root::parse(bad.as_bytes()), Err(Error::BadRoot), "{bad}");
    }
    assert!(Root::up(0).is_err() && Root::up(65).is_err() && Root::up(256).is_err());
    assert!(matches!(Root::up(64), Ok(Root::Up(steps)) if steps.get() == 64));
    for root in [
        Root::Checkout,
        Root::up(64).unwrap(),
        Root::tool("node-22.1").unwrap(),
    ] {
        assert_eq!(Root::parse(root.class().as_bytes()), Ok(root));
    }
    assert_eq!(Label::new(Root::Checkout, b"a//b"), Err(Error::BadName));
    assert_eq!(Label::new(Root::Checkout, b"/a"), Err(Error::BadName));
}

#[test]
fn past_64_directories_is_too_deep() {
    let path = |depth: usize| vec!["d"; depth].join("/");
    assert_eq!(
        Label::new(Root::Checkout, path(65).as_bytes()),
        Err(Error::TooDeep)
    );
    let deepest = checkout(&path(MAX_DEPTH));
    let mut builder = ShapeBuilder::new();
    builder
        .ask(&deepest, Ask::READ)
        .expect("64 deep is allowed");
    assert_eq!(builder.ask(&deepest, Ask::LIST), Err(Error::TooDeep));
    let q = builder.finish().expect("valid");
    assert_eq!(decode(&q).map(|s| s.digest()), Ok(q.digest()));
}

#[test]
fn a_plan_past_100_000_labels_is_refused() {
    let mut builder = ShapeBuilder::new();
    let mut result = Ok(());
    for i in 0..MAX_LABELS {
        result = builder.ask(&checkout(&format!("f{i}")), Ask::EXISTS);
        if result.is_err() {
            break;
        }
    }
    assert_eq!(
        result,
        Err(Error::TooManyLabels),
        "the root and 100,000 names"
    );
}

#[test]
fn a_node_over_1_mib_is_refused() {
    let mut builder = ShapeBuilder::new();
    for i in 0..64_000 {
        let long = format!("{i:0>255}");
        builder.ask(&checkout(&long), Ask::EXISTS).expect("valid");
    }
    assert!(matches!(builder.finish(), Err(Error::NodeTooLarge(len)) if len > 1 << 20));
}
