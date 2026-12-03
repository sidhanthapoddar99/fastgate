//! The question tree Q: what a run asked, one node per directory, with no answers.
//!
//! A shape is laid out once, in one order: the root labels first, then the nodes parent before
//! child, each node's labels together and in bytewise name order. A directory with more than 64
//! asked names is one head node and 16 part nodes, its names placed by a hash of the name, so
//! adding a name rewrites one part. Every node, part and head included, has a digest over its
//! framed bytes, and the shape's digest is that of its root record.

mod build;
mod codec;
mod layout;

pub use build::ShapeBuilder;

use crate::frame::hasher;
use crate::{Ask, Digest, Label, Name, Root};
use std::fmt;
use std::ops::Range;

/// A label's place in its shape. Root labels come first, in root order.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct LabelId(pub(crate) u32);

/// A node's place in its shape: an unsplit directory, a split directory's head, or one of its parts.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct NodeId(pub(crate) u32);

impl LabelId {
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

impl NodeId {
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

/// No label or node.
pub(crate) const NONE: u32 = u32::MAX;

#[derive(Clone)]
pub(crate) struct LabelRec {
    /// `None` for a root label.
    pub name: Option<Name>,
    pub ask: Ask,
    /// The node that holds the label, or `NONE` for a root label.
    pub node: u32,
    /// The label's child node, or `NONE`.
    pub child: u32,
}

#[derive(Clone)]
pub(crate) enum NodeRec {
    Flat {
        labels: Range<u32>,
        owner: u32,
    },
    Head {
        parts: [u32; crate::PARTS],
        owner: u32,
    },
    Part {
        labels: Range<u32>,
        head: u32,
    },
}

#[derive(Clone)]
pub struct Shape {
    pub(crate) roots: Vec<Root>,
    pub(crate) labels: Vec<LabelRec>,
    pub(crate) nodes: Vec<NodeRec>,
    pub(crate) digests: Vec<Digest>,
    pub(crate) digest: Digest,
}

impl Shape {
    /// The digest of the question tree, Q's root.
    pub fn digest(&self) -> Digest {
        self.digest
    }

    pub fn roots(&self) -> &[Root] {
        &self.roots
    }

    pub fn label_count(&self) -> usize {
        self.labels.len()
    }

    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    pub fn labels(&self) -> impl Iterator<Item = LabelId> + use<> {
        (0..self.labels.len() as u32).map(LabelId)
    }

    pub fn nodes(&self) -> impl Iterator<Item = NodeId> + use<> {
        (0..self.nodes.len() as u32).map(NodeId)
    }

    pub fn ask(&self, label: LabelId) -> Ask {
        self.labels[label.index()].ask
    }

    /// The label's child node, present when the label was walked through or listed.
    pub fn child(&self, label: LabelId) -> Option<NodeId> {
        let child = self.labels[label.index()].child;
        (child != NONE).then_some(NodeId(child))
    }

    /// The digest of a node of the question tree.
    pub fn node_digest(&self, node: NodeId) -> Digest {
        self.digests[node.index()]
    }

    pub fn label(&self, label: LabelId) -> Label {
        let mut names = Vec::new();
        let mut at = label.0;
        while let Some(name) = &self.labels[at as usize].name {
            names.push(name.clone());
            at = self.owner(self.labels[at as usize].node);
        }
        names.reverse();
        Label::from_names(self.roots[at as usize].clone(), names)
            .expect("a shape's labels are within the depth limit")
    }

    pub fn find(&self, label: &Label) -> Option<LabelId> {
        let mut at = self.roots.binary_search(label.root()).ok()? as u32;
        for name in label.names() {
            let child = self.labels[at as usize].child;
            if child == NONE {
                return None;
            }
            at = self.lookup(child, name.as_bytes())?;
        }
        Some(LabelId(at))
    }

    fn lookup(&self, node: u32, name: &[u8]) -> Option<u32> {
        match &self.nodes[node as usize] {
            NodeRec::Head { parts, .. } => self.lookup(parts[bucket(name)], name),
            NodeRec::Flat { labels, .. } | NodeRec::Part { labels, .. } => {
                let held = &self.labels[labels.start as usize..labels.end as usize];
                let found = held.binary_search_by(|rec| {
                    let held = rec.name.as_ref().expect("a node's labels have names");
                    held.as_bytes().cmp(name)
                });
                found.ok().map(|i| labels.start + i as u32)
            }
        }
    }

    /// The label whose child is the directory `node` belongs to.
    pub(crate) fn owner(&self, node: u32) -> u32 {
        match &self.nodes[node as usize] {
            NodeRec::Flat { owner, .. } | NodeRec::Head { owner, .. } => *owner,
            NodeRec::Part { head, .. } => self.owner(*head),
        }
    }

    /// The node whose digest covers `node`'s digest, or `NONE` when a root label holds it.
    pub(crate) fn above(&self, node: u32) -> u32 {
        match &self.nodes[node as usize] {
            NodeRec::Part { head, .. } => *head,
            NodeRec::Flat { owner, .. } | NodeRec::Head { owner, .. } => {
                self.labels[*owner as usize].node
            }
        }
    }
}

/// Two shapes are equal when they ask the same questions, which their digests name.
impl PartialEq for Shape {
    fn eq(&self, other: &Self) -> bool {
        self.digest == other.digest
    }
}

impl Eq for Shape {}

impl fmt::Debug for Shape {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Shape({}, {} labels, {} nodes)",
            self.digest,
            self.labels.len(),
            self.nodes.len()
        )
    }
}

/// Which of a split directory's 16 parts holds `name`: the top four bits of its hash.
pub(crate) fn bucket(name: &[u8]) -> usize {
    let mut hash = hasher(b"bucket");
    hash.field(name);
    usize::from(hash.finish().0[0] >> 4)
}
