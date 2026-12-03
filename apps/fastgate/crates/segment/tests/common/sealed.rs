//! A seal's values held apart from its bytes, so a test can build the seal and compare every value
//! read back.

use fastgate_segment::seal::CASE;
use fastgate_segment::{Node, Place, SealBuilder, SegmentId, Span, Unit};
use sha2::{Digest, Sha256};

use super::rng::Rng;

/// Labels per directory node in the fixture's tree.
const PER_DIRECTORY: usize = 100;

pub struct Fixture {
    pub identity: Vec<u8>,
    pub labels: Vec<(Vec<u8>, [u8; 80], [u8; 32])>,
    pub nodes: Vec<(Node, [u8; 32])>,
    pub units: Vec<Unit>,
    pub target: [u8; 32],
    pub cases: Vec<[u8; CASE]>,
    pub lists: Vec<(u32, Vec<u16>)>,
}

/// A stand-in for the home key's HMAC of a seal's digest.
pub fn mac(digest: &[u8; 32]) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update(b"a test home key");
    hash.update(digest);
    hash.finalize().into()
}

impl Fixture {
    /// `labels` labels under a root with one directory node per hundred, eight units, and one test
    /// target of `cases` cases with `lists` posting lists of about `per_list` cases each.
    pub fn new(rng: &mut Rng, labels: usize, cases: usize, lists: usize, per_list: usize) -> Self {
        let labels: Vec<_> = (0..labels)
            .map(|i| {
                let name = format!("checkout/dir{}/file{i}.rs", i / PER_DIRECTORY).into_bytes();
                (name, rng.array(), rng.array())
            })
            .collect();
        let units = (0..8)
            .map(|i| Unit {
                w: rng.array(),
                x: rng.array(),
                k: rng.array(),
                root: 0,
                pass: (i % 2 == 0).then(|| {
                    (
                        SegmentId(rng.array()),
                        Place::from_bits(rng.next() | 1 << 32),
                    )
                }),
                flags: i,
            })
            .collect();
        Fixture {
            identity: b"/work/checkout dev 2049 ino 77".to_vec(),
            nodes: tree(rng, labels.len()),
            labels,
            units,
            target: rng.array(),
            cases: (0..cases).map(|_| rng.array()).collect(),
            lists: posting_lists(rng, cases, lists, per_list),
        }
    }

    /// The fixture's seal, signed with [`mac`].
    pub fn seal(&self) -> Vec<u8> {
        let mut builder = SealBuilder::new(&self.identity, b"boot 1 epoch 1");
        for (name, stamp, answer) in &self.labels {
            builder.label(name, stamp, answer).expect("a label");
        }
        for (node, answer) in &self.nodes {
            builder.node(node, answer).expect("a node");
        }
        for unit in &self.units {
            builder.unit(unit).expect("a unit");
        }
        let lists: Vec<(u32, &[u16])> =
            self.lists.iter().map(|(l, p)| (*l, p.as_slice())).collect();
        builder
            .target(&self.target, &self.cases, &lists)
            .expect("a target");
        let unsealed = builder.finish().expect("consistent values");
        let code = mac(unsealed.digest());
        unsealed.seal(&code)
    }
}

/// A root node whose children are one node per hundred labels.
fn tree(rng: &mut Rng, labels: usize) -> Vec<(Node, [u8; 32])> {
    let directories = labels.div_ceil(PER_DIRECTORY) as u32;
    let root = Node {
        label: 0,
        entries: Span::default(),
        children: Span {
            first: 1,
            count: directories,
        },
    };
    let mut nodes = vec![(root, rng.array())];
    for d in 0..directories {
        let first = d * PER_DIRECTORY as u32;
        let count = (labels as u32 - first).min(PER_DIRECTORY as u32);
        let node = Node {
            label: first,
            entries: Span { first, count },
            children: Span::default(),
        };
        nodes.push((node, rng.array()));
    }
    nodes
}

/// `lists` posting lists on evenly spaced labels, each a sorted set of case numbers.
fn posting_lists(
    rng: &mut Rng,
    cases: usize,
    lists: usize,
    per_list: usize,
) -> Vec<(u32, Vec<u16>)> {
    if cases == 0 {
        return Vec::new();
    }
    (0..lists)
        .map(|l| {
            let mut postings: Vec<u16> = (0..per_list)
                .map(|_| rng.below(cases as u64) as u16)
                .collect();
            postings.sort_unstable();
            postings.dedup();
            (l as u32 * 2, postings)
        })
        .collect()
}
