//! Lays a set of questions out in the shape's one order and works out every node's digest. The
//! builder and the decoder both end here, so a decoded shape is laid out exactly as a built one.

use super::build::{Dir, Entry};
use super::codec::{encode_node, encode_root};
use super::{LabelRec, NONE, NodeRec, Shape, bucket};
use crate::{Digest, Error, MAX_LABELS, MAX_NODE_BYTES, Name, PARTS, Result, Root, SPLIT_ABOVE};
use std::collections::BTreeMap;
use std::ops::Range;

type Children = Vec<(u32, Option<Dir>)>;

pub(crate) fn lay_out(roots: BTreeMap<Root, Entry>) -> Result<Shape> {
    let mut shape = Shape {
        roots: Vec::with_capacity(roots.len()),
        labels: Vec::new(),
        nodes: Vec::new(),
        digests: Vec::new(),
        digest: Digest::default(),
    };
    let mut children = Children::new();
    for (root, entry) in roots {
        children.push((shape.labels.len() as u32, entry.child));
        shape.roots.push(root);
        shape.labels.push(LabelRec {
            name: None,
            ask: entry.ask,
            node: NONE,
            child: NONE,
        });
    }
    place_children(&mut shape, children);
    if shape.labels.len() > MAX_LABELS {
        return Err(Error::TooManyLabels);
    }
    work_out_digests(&mut shape)?;
    Ok(shape)
}

fn place_children(shape: &mut Shape, children: Children) {
    for (label, dir) in children {
        if let Some(dir) = dir {
            let node = place(shape, dir, label);
            shape.labels[label as usize].child = node;
        }
    }
}

/// Places one directory and, after it, every directory below it.
fn place(shape: &mut Shape, dir: Dir, owner: u32) -> u32 {
    let node = shape.nodes.len() as u32;
    let mut children = Children::new();
    if dir.entries.len() <= SPLIT_ABOVE {
        shape.nodes.push(NodeRec::Flat {
            labels: 0..0,
            owner,
        });
        let labels = push_labels(shape, node, dir.entries, &mut children);
        shape.nodes[node as usize] = NodeRec::Flat { labels, owner };
    } else {
        shape.nodes.push(NodeRec::Head {
            parts: [NONE; PARTS],
            owner,
        });
        let mut buckets: [Vec<(Name, Entry)>; PARTS] = Default::default();
        for (name, entry) in dir.entries {
            buckets[bucket(name.as_bytes())].push((name, entry));
        }
        let mut parts = [NONE; PARTS];
        for (part, entries) in parts.iter_mut().zip(buckets) {
            *part = shape.nodes.len() as u32;
            shape.nodes.push(NodeRec::Part {
                labels: 0..0,
                head: node,
            });
            let labels = push_labels(shape, *part, entries, &mut children);
            shape.nodes[*part as usize] = NodeRec::Part { labels, head: node };
        }
        shape.nodes[node as usize] = NodeRec::Head { parts, owner };
    }
    place_children(shape, children);
    node
}

fn push_labels(
    shape: &mut Shape,
    node: u32,
    entries: impl IntoIterator<Item = (Name, Entry)>,
    children: &mut Children,
) -> Range<u32> {
    let start = shape.labels.len() as u32;
    for (name, entry) in entries {
        children.push((shape.labels.len() as u32, entry.child));
        shape.labels.push(LabelRec {
            name: Some(name),
            ask: entry.ask,
            node,
            child: NONE,
        });
    }
    start..shape.labels.len() as u32
}

/// Children come after their parents, so working backwards every child's digest is known before
/// its parent is encoded.
fn work_out_digests(shape: &mut Shape) -> Result<()> {
    shape.digests = vec![Digest::default(); shape.nodes.len()];
    for node in (0..shape.nodes.len()).rev() {
        shape.digests[node] = named(&encode_node(shape, node))?;
    }
    shape.digest = named(&encode_root(shape))?;
    Ok(())
}

fn named(bytes: &[u8]) -> Result<Digest> {
    if bytes.len() > MAX_NODE_BYTES {
        return Err(Error::NodeTooLarge(bytes.len()));
    }
    Ok(Digest::of(bytes))
}
