//! A shape's bytes, and the strict decoder that reads them back.
//!
//! Each node is framed fields under its own tag: `shape` for a directory of at most 64 asked
//! names, `shape-split` for the head of a wider one with its 16 part digests, `shape-part` for a
//! part. An entry is its name, its ask bits and its child's digest, or an empty field for none.
//! The root record, `shape-root`, holds the format number and one entry per root, named by class.
//! The decoder refuses what the format cannot hold and then lays the result out again: a shape
//! whose bytes do not encode back to the digest that named them is refused, so every accepted
//! shape has one encoding.

use super::build::{Dir, Entry};
use super::layout::lay_out;
use super::{NodeRec, Shape, bucket};
use crate::frame::{Frame, Reader, in_order, writer};
use crate::{
    Ask, Digest, Error, FORMAT, MAX_DEPTH, MAX_LABELS, MAX_NODE_BYTES, Name, PARTS, Result, Root,
    SPLIT_ABOVE,
};
use std::collections::{BTreeMap, HashSet};
use std::ops::Range;

const FLAT: &[u8] = b"shape";
const HEAD: &[u8] = b"shape-split";
const PART: &[u8] = b"shape-part";
const ROOT: &[u8] = b"shape-root";
/// The fewest bytes an entry takes: three length words, a name byte and the ask byte.
const LEAST_ENTRY: usize = 26;

pub(crate) fn encode_node(shape: &Shape, node: usize) -> Vec<u8> {
    match &shape.nodes[node] {
        NodeRec::Flat { labels, .. } => entries(writer(FLAT), shape, labels),
        NodeRec::Part { labels, .. } => entries(writer(PART), shape, labels),
        NodeRec::Head { parts, .. } => {
            let mut w = writer(HEAD);
            for part in parts {
                w.digest(&shape.digests[*part as usize]);
            }
            w.bytes()
        }
    }
}

fn entries(mut w: Frame<Vec<u8>>, shape: &Shape, labels: &Range<u32>) -> Vec<u8> {
    w.count(labels.len());
    for rec in &shape.labels[labels.start as usize..labels.end as usize] {
        let name = rec.name.as_ref().expect("a node's labels have names");
        w.field(name.as_bytes());
        rec.ask.encode(&mut w);
        w.maybe(child_digest(shape, rec.child).as_ref());
    }
    w.bytes()
}

fn child_digest(shape: &Shape, child: u32) -> Option<Digest> {
    (child != super::NONE).then(|| shape.digests[child as usize])
}

pub(crate) fn encode_root(shape: &Shape) -> Vec<u8> {
    let mut w = writer(ROOT);
    w.u32(FORMAT).count(shape.roots.len());
    for (root, rec) in shape.roots.iter().zip(&shape.labels) {
        w.field(root.class().as_bytes());
        rec.ask.encode(&mut w);
        w.maybe(child_digest(shape, rec.child).as_ref());
    }
    w.bytes()
}

impl Shape {
    /// Every record a store needs to hold this shape: the root record first, named by the shape's
    /// digest, then each node once, at its first place parent before child.
    pub fn encode(&self) -> Vec<(Digest, Vec<u8>)> {
        let mut seen = HashSet::new();
        let mut out = vec![(self.digest, encode_root(self))];
        for (node, digest) in self.digests.iter().enumerate() {
            if seen.insert(*digest) {
                out.push((*digest, encode_node(self, node)));
            }
        }
        out
    }

    /// Reads the shape named `digest`, fetching each node by its digest. Past any limit, a node
    /// that is missing, damaged or not in its one encoding, the result is an error, never a
    /// smaller shape.
    pub fn decode<F>(digest: &Digest, fetch: F) -> Result<Self>
    where
        F: FnMut(&Digest) -> Option<Vec<u8>>,
    {
        let mut decoder = Decoder { fetch, labels: 0 };
        let shape = lay_out(decoder.roots(digest)?)?;
        if shape.digest == *digest {
            Ok(shape)
        } else {
            Err(Error::NonCanonical(
                "the shape does not encode back to its digest",
            ))
        }
    }
}

struct Decoder<F> {
    fetch: F,
    labels: usize,
}

impl<F: FnMut(&Digest) -> Option<Vec<u8>>> Decoder<F> {
    fn get(&mut self, digest: &Digest) -> Result<Vec<u8>> {
        let bytes = (self.fetch)(digest).ok_or(Error::MissingNode(*digest))?;
        if bytes.len() > MAX_NODE_BYTES {
            return Err(Error::NodeTooLarge(bytes.len()));
        }
        if Digest::of(&bytes) != *digest {
            return Err(Error::DigestMismatch(*digest));
        }
        Ok(bytes)
    }

    fn roots(&mut self, digest: &Digest) -> Result<BTreeMap<Root, Entry>> {
        let bytes = self.get(digest)?;
        let mut r = Reader::new(&bytes);
        r.tag(ROOT)?;
        if r.u32("format")? != FORMAT {
            return Err(Error::BadField("format"));
        }
        let mut roots = BTreeMap::new();
        for _ in 0..r.count(LEAST_ENTRY)? {
            let root = Root::parse(r.field()?)?;
            if let Some((last, _)) = roots.last_key_value() {
                in_order(last, &root, "roots")?;
            }
            let entry = self.entry(&mut r, 1)?;
            roots.insert(root, entry);
        }
        r.finish()?;
        Ok(roots)
    }

    /// An entry's ask bits and child. `depth` is the depth of the child node.
    fn entry(&mut self, r: &mut Reader, depth: usize) -> Result<Entry> {
        self.labels += 1;
        if self.labels > MAX_LABELS {
            return Err(Error::TooManyLabels);
        }
        let ask = Ask::decode(r.field()?)?;
        let child = r.maybe("child")?;
        if child.is_some() != ask.has_child() {
            return Err(Error::NonCanonical(
                "a child node goes with walking through or listing, and only with them",
            ));
        }
        let child = child.map(|child| self.dir(&child, depth)).transpose()?;
        Ok(Entry { ask, child })
    }

    fn dir(&mut self, digest: &Digest, depth: usize) -> Result<Dir> {
        if depth > MAX_DEPTH {
            return Err(Error::TooDeep);
        }
        let bytes = self.get(digest)?;
        let mut r = Reader::new(&bytes);
        let mut dir = Dir::default();
        match r.field()? {
            FLAT => {
                self.entries(&mut r, depth, None, &mut dir)?;
                r.finish()?;
                if dir.entries.len() > SPLIT_ABOVE {
                    return Err(Error::NonCanonical("a wide directory that is not split"));
                }
            }
            HEAD => {
                let parts = (0..PARTS)
                    .map(|_| r.digest("part"))
                    .collect::<Result<Vec<_>>>()?;
                r.finish()?;
                for (bucket, part) in parts.iter().enumerate() {
                    self.part(part, depth, bucket, &mut dir)?;
                }
                if dir.entries.len() <= SPLIT_ABOVE {
                    return Err(Error::NonCanonical("a narrow directory that is split"));
                }
            }
            _ => return Err(Error::UnknownTag),
        }
        Ok(dir)
    }

    fn part(&mut self, digest: &Digest, depth: usize, bucket: usize, dir: &mut Dir) -> Result<()> {
        let bytes = self.get(digest)?;
        let mut r = Reader::new(&bytes);
        r.tag(PART)?;
        self.entries(&mut r, depth, Some(bucket), dir)?;
        r.finish()
    }

    fn entries(
        &mut self,
        r: &mut Reader,
        depth: usize,
        part: Option<usize>,
        dir: &mut Dir,
    ) -> Result<()> {
        let mut last: Option<Name> = None;
        for _ in 0..r.count(LEAST_ENTRY)? {
            let name = Name::new(r.field()?)?;
            if let Some(last) = &last {
                in_order(last, &name, "names")?;
            }
            if part.is_some_and(|part| part != bucket(name.as_bytes())) {
                return Err(Error::NonCanonical(
                    "a name in another part than its hash gives",
                ));
            }
            let entry = self.entry(r, depth + 1)?;
            last = Some(name.clone());
            dir.entries.insert(name, entry);
        }
        Ok(())
    }
}
