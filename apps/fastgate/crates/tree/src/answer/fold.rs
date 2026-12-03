//! The answer root X, folded incrementally.
//!
//! Each label has an own digest, its answer without its child. Each node of the shape has an
//! answer digest over its labels' names, ask bits, own digests and, for a present directory that
//! was walked through or listed, its child node's digest. A label under anything else is not
//! hashed, because the run could not have asked about it. X is the digest of the format, the
//! projection, every root's class, ask bits, own digest and child, and the facts.
//!
//! A fold keeps every digest it has. Setting a label's answer marks the nodes from it up to its
//! root and drops their digests, and working X out again hashes only those marked nodes that it
//! reaches, using every other node's digest as it stands. A marked node X does not reach, under a
//! directory that is now absent, a file or a link, stays marked and has no digest until a later
//! fold reaches it, so a saved node digest is never older than the label digests saved with it.
//! Digests stored from an earlier fold can be restored, so an unchanged subtree is never hashed
//! again.

use super::Answer;
use super::own::own;
use crate::frame::hasher;
use crate::shape::{LabelId, NONE, NodeId, NodeRec, Shape};
use crate::{Digest, Error, FORMAT, Facts, Result, Root};
use std::collections::BTreeMap;
use std::ops::Range;

/// Which answers X binds.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Projection {
    /// Leaves out each root's absolute path, inode numbers, times and listing order, so a pass is
    /// shared across worktrees.
    Portable,
    /// Binds everything the run's calls could return, those included.
    Raw,
}

impl Projection {
    fn tag(self) -> &'static [u8] {
        match self {
            Self::Portable => b"portable",
            Self::Raw => b"raw",
        }
    }
}

/// The longest absolute path Linux accepts.
const MAX_PATH: usize = 4096;

pub struct Fold<'s> {
    shape: &'s Shape,
    /// Each root's absolute path, by root index, under the raw projection only.
    places: Option<Vec<Vec<u8>>>,
    own: Vec<Option<Digest>>,
    walks: Vec<bool>,
    nodes: Vec<Option<Digest>>,
    dirty: Vec<bool>,
    rehashed: usize,
}

impl<'s> Fold<'s> {
    /// A fold under the portable projection, with no answers yet.
    pub fn portable(shape: &'s Shape) -> Self {
        Self {
            shape,
            places: None,
            own: vec![None; shape.label_count()],
            walks: vec![false; shape.label_count()],
            nodes: vec![None; shape.node_count()],
            dirty: vec![false; shape.node_count()],
            rehashed: 0,
        }
    }

    /// A fold under the raw projection. `places` holds the absolute path of every root of the
    /// shape, and of no other root.
    pub fn raw(shape: &'s Shape, places: &BTreeMap<Root, Vec<u8>>) -> Result<Self> {
        if !places.keys().eq(shape.roots()) {
            return Err(Error::Places("not one path per root of the shape"));
        }
        let bad = |p: &Vec<u8>| p.first() != Some(&b'/') || p.len() > MAX_PATH || p.contains(&0);
        if places.values().any(bad) {
            return Err(Error::Places("a path that is not absolute"));
        }
        Ok(Self {
            places: Some(places.values().cloned().collect()),
            ..Self::portable(shape)
        })
    }

    pub fn projection(&self) -> Projection {
        if self.places.is_some() {
            Projection::Raw
        } else {
            Projection::Portable
        }
    }

    /// Sets a label's answer. An answer that does not fit the label's question is refused.
    pub fn answer(&mut self, label: LabelId, answer: &Answer) -> Result<()> {
        let ask = self.shape.ask(label);
        let (digest, walks) =
            own(answer, ask, self.places.is_some()).map_err(|field| Error::AnswerMismatch {
                label: self.shape.label(label).to_string(),
                field,
            })?;
        self.set(label, digest, walks);
        Ok(())
    }

    /// Restores a label's own digest and whether the fold walks into its child, as an earlier fold
    /// of this shape under this projection gave them. Restoring marks no node: restore the labels
    /// and nodes of one earlier fold together, before answering, and a later answer that differs
    /// marks its path as usual.
    pub fn restore_label(&mut self, label: LabelId, own: Digest, walks: bool) {
        let i = label.index();
        self.own[i] = Some(own);
        self.walks[i] = walks && self.shape.child(label).is_some();
    }

    /// Restores a node's answer digest, as an earlier fold of this shape under this projection gave
    /// it, so the node is not hashed again unless a label under it changes. Restoring marks no
    /// node.
    pub fn restore_node(&mut self, node: NodeId, digest: Digest) {
        self.nodes[node.index()] = Some(digest);
    }

    /// A label's own digest and whether the fold walks into its child, once answered.
    pub fn label_digest(&self, label: LabelId) -> Option<(Digest, bool)> {
        let i = label.index();
        self.own[i].map(|own| (own, self.walks[i]))
    }

    /// A node's answer digest as of the last [`Fold::root`], or as restored. `None` once a label
    /// under it has changed and no fold has hashed it since, because the digest it had then
    /// answers for labels that no longer hold.
    pub fn node_digest(&self, node: NodeId) -> Option<Digest> {
        let n = node.index();
        if self.dirty[n] { None } else { self.nodes[n] }
    }

    /// How many nodes the last [`Fold::root`] hashed.
    pub fn rehashed(&self) -> usize {
        self.rehashed
    }

    fn set(&mut self, label: LabelId, digest: Digest, walks: bool) {
        let i = label.index();
        if self.own[i] == Some(digest) && self.walks[i] == walks {
            return;
        }
        self.own[i] = Some(digest);
        self.walks[i] = walks;
        let mut node = self.shape.labels[i].node;
        while node != NONE {
            self.dirty[node as usize] = true;
            self.nodes[node as usize] = None;
            node = self.shape.above(node);
        }
    }

    /// X: the answer root under this fold's projection, with the facts. Every label the fold must
    /// hash needs an answer.
    pub fn root(&mut self, facts: &Facts) -> Result<Digest> {
        self.rehashed = 0;
        let shape = self.shape;
        let mut hash = hasher(b"root");
        hash.u32(FORMAT).field(self.projection().tag());
        hash.count(shape.roots().len());
        for (i, root) in shape.roots().iter().enumerate() {
            hash.field(root.class().as_bytes());
            if let Some(places) = &self.places {
                hash.field(&places[i]);
            }
            let (own, child) = self.entry(i as u32)?;
            shape.labels[i].ask.encode(&mut hash);
            hash.digest(&own);
            hash.maybe(child.as_ref());
        }
        hash.digest(&facts.digest());
        Ok(hash.finish())
    }

    fn entry(&mut self, label: u32) -> Result<(Digest, Option<Digest>)> {
        let i = label as usize;
        let own = self.own[i]
            .ok_or_else(|| Error::MissingAnswer(self.shape.label(LabelId(label)).to_string()))?;
        let child = self.shape.labels[i].child;
        let child = match self.walks[i] {
            true => Some(self.node(child)?),
            false => None,
        };
        Ok((own, child))
    }

    fn node(&mut self, node: u32) -> Result<Digest> {
        let n = node as usize;
        if let (false, Some(digest)) = (self.dirty[n], self.nodes[n]) {
            return Ok(digest);
        }
        let shape = self.shape;
        let digest = match &shape.nodes[n] {
            NodeRec::Flat { labels, .. } => self.labels(b"answer", labels.clone())?,
            NodeRec::Part { labels, .. } => self.labels(b"answer-part", labels.clone())?,
            NodeRec::Head { parts, .. } => {
                let mut hash = hasher(b"answer-split");
                for part in parts {
                    hash.digest(&self.node(*part)?);
                }
                hash.finish()
            }
        };
        self.nodes[n] = Some(digest);
        self.dirty[n] = false;
        self.rehashed += 1;
        Ok(digest)
    }

    fn labels(&mut self, tag: &[u8], labels: Range<u32>) -> Result<Digest> {
        let shape = self.shape;
        let mut hash = hasher(tag);
        hash.count(labels.len());
        for label in labels {
            let (own, child) = self.entry(label)?;
            let rec = &shape.labels[label as usize];
            let name = rec.name.as_ref().expect("a node's labels have names");
            hash.field(name.as_bytes());
            rec.ask.encode(&mut hash);
            hash.digest(&own);
            hash.maybe(child.as_ref());
        }
        Ok(hash.finish())
    }
}
