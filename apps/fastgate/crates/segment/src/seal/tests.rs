//! Seals whose digest and authentication code hold but whose columns a writer never makes. Only a
//! holder of the key can make one, but the reader still refuses or reads inside its columns, and
//! never panics.

use super::layout::{self, COLUMNS, Counts};
use super::records::{LIST, NODE, TARGET, UNIT};
use super::{ANSWER, CASE, Node, STAMP, Seal, SealBuilder, Span, Unit};
use crate::rng::Rng;
use crate::segment::{Place, SegmentId};

/// A stand-in for the home key's HMAC: any fixed function of the digest serves the reader.
fn mac(digest: &[u8; 32]) -> [u8; 32] {
    let mut out = *digest;
    out.reverse();
    out
}

fn signed(mut body: Vec<u8>) -> Vec<u8> {
    let digest = layout::digest(&body);
    body.extend_from_slice(&digest);
    body.extend_from_slice(&mac(&digest));
    body
}

/// A body whose header is consistent with its column lengths and whose columns are random, with
/// small numbers often written where an ID goes, so the range checks see in-range and
/// out-of-range values alike.
fn hostile(rng: &mut Rng) -> Vec<u8> {
    let counts = Counts {
        labels: rng.below(40) as u32,
        nodes: rng.below(12) as u32,
        units: rng.below(4) as u32,
        targets: rng.below(4) as u32,
    };
    let (l, n) = (counts.labels as usize, counts.nodes as usize);
    let lens: [usize; COLUMNS] = [
        rng.below(16) as usize,
        rng.below(16) as usize,
        l * 4,
        rng.below(300) as usize,
        l * STAMP,
        l * ANSWER,
        n * NODE,
        n * ANSWER,
        counts.units as usize * UNIT,
        counts.targets as usize * TARGET,
        rng.below(20) as usize * CASE,
        rng.below(20) as usize * LIST,
        rng.below(60) as usize * 2,
    ];
    let mut body = layout::encode_header(&counts, &lens);
    for len in lens {
        let mut column = rng.bytes(len);
        for word in column.as_chunks_mut::<4>().0 {
            if rng.below(3) != 0 {
                word.copy_from_slice(&(rng.below(24) as u32).to_le_bytes());
            }
        }
        body.extend_from_slice(&column);
    }
    body
}

fn exercise(seal: &Seal, rng: &mut Rng) {
    let _ = (seal.identity(), seal.meta(), seal.stamps(), seal.digest());
    for id in 0..seal.labels() + 2 {
        let _ = (seal.label(id), seal.stamp(id), seal.answer(id));
    }
    for id in 0..seal.nodes() + 2 {
        let _ = (seal.node(id), seal.node_answer(id));
    }
    for id in 0..seal.units() + 2 {
        let _ = seal.unit(id);
    }
    for id in 0..seal.targets() + 2 {
        let Some(target) = seal.target(id) else {
            continue;
        };
        for case in 0..target.cases() + 2 {
            let _ = target.case(case);
        }
        for block in 0..target.blocks() + 2 {
            let _ = target.block(block);
        }
        for list in 0..target.lists() + 2 {
            let _ = target.list(list).map(|(_, p)| p.iter().count());
        }
        let _ = target.postings(rng.below(48) as u32).iter().count();
    }
}

#[test]
fn authentic_but_hostile_seals_never_panic_the_reader() {
    let mut rng = Rng::new(5);
    let mut opened = 0;
    for _ in 0..4000 {
        if let Ok(seal) = Seal::open(signed(hostile(&mut rng)), mac) {
            opened += 1;
            exercise(&seal, &mut rng);
        }
    }
    assert!(
        opened > 0,
        "some forged seals pass every rule, so the accessors ran"
    );
}

#[test]
fn authentic_changes_to_a_real_seal_are_refused_or_read_in_bounds() {
    let mut rng = Rng::new(6);
    let mut opened = 0;
    for _ in 0..2000 {
        let mut body = real(&mut rng);
        for _ in 0..1 + rng.below(3) {
            let at = if rng.below(2) == 0 {
                rng.below(layout::HEADER as u64) as usize
            } else {
                rng.below(body.len() as u64) as usize
            };
            body[at] ^= 1 << rng.below(8);
        }
        if let Ok(seal) = Seal::open(signed(body), mac) {
            opened += 1;
            exercise(&seal, &mut rng);
        }
    }
    assert!(
        opened > 200,
        "changes inside opaque bytes keep a seal readable"
    );
}

/// The body of a seal the builder made from random but consistent values.
fn real(rng: &mut Rng) -> Vec<u8> {
    let mut builder = SealBuilder::new(&rng.bytes(9), &rng.bytes(5));
    let labels = 1 + rng.below(30) as u32;
    for _ in 0..labels {
        let len = rng.below(20) as usize;
        let name = rng.bytes(len);
        builder
            .label(&name, &rng.array(), &rng.array())
            .expect("a label");
    }
    add_tree(&mut builder, labels, rng);
    let cases: Vec<[u8; CASE]> = (0..rng.below(300)).map(|_| rng.array()).collect();
    let postings: Vec<u16> = (0..cases.len() as u16).filter(|n| n % 3 == 0).collect();
    let lists: Vec<(u32, &[u16])> = (0..labels)
        .step_by(2)
        .map(|l| (l, postings.as_slice()))
        .collect();
    builder
        .target(&rng.array(), &cases, &lists)
        .expect("a target");
    let unsealed = builder.finish().expect("consistent values");
    let mut bytes = unsealed.seal(&[0; 32]);
    bytes.truncate(bytes.len() - layout::TRAILER);
    bytes
}

/// A chain of nodes, each the only child of the one before, and one unit rooted at the first.
fn add_tree(builder: &mut SealBuilder, labels: u32, rng: &mut Rng) {
    let nodes = 1 + rng.below(6) as u32;
    for id in 0..nodes {
        let first = rng.below(u64::from(labels)) as u32;
        let count = rng.below(u64::from(labels - first) + 1) as u32;
        let node = Node {
            label: rng.below(u64::from(labels)) as u32,
            entries: Span { first, count },
            children: Span {
                first: id + 1,
                count: u32::from(id + 1 < nodes),
            },
        };
        builder.node(&node, &rng.array()).expect("a node");
    }
    let pass =
        (rng.below(2) == 0).then(|| (SegmentId(rng.array()), Place::from_bits(rng.next() | 1)));
    let unit = Unit {
        w: rng.array(),
        x: rng.array(),
        k: rng.array(),
        root: 0,
        pass,
        flags: 3,
    };
    builder.unit(&unit).expect("a unit");
}
