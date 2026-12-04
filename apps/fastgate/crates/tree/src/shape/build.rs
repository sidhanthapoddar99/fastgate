//! Collects the questions a run asked into a shape.

use super::Shape;
use super::layout::lay_out;
use crate::{Ask, Error, Label, MAX_DEPTH, MAX_LABELS, Name, Result, Root};
use std::collections::BTreeMap;

/// Questions collected by label, in any order. Asking a label again adds its bits.
#[derive(Default)]
pub struct ShapeBuilder {
    roots: BTreeMap<Root, Entry>,
    count: usize,
}

#[derive(Default)]
pub(crate) struct Entry {
    pub ask: Ask,
    pub child: Option<Dir>,
}

#[derive(Default)]
pub(crate) struct Dir {
    pub entries: BTreeMap<Name, Entry>,
}

impl ShapeBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Records that the run asked `ask` about `label`. Every directory on the way to it, its
    /// root included, is marked as walked through, because the kernel entered each one.
    pub fn ask(&mut self, label: &Label, ask: Ask) -> Result<()> {
        let ask = Ask::from_bits(ask.bits())?;
        if ask.has_child() && label.names().len() >= MAX_DEPTH {
            return Err(Error::TooDeep);
        }
        let count = &mut self.count;
        let mut entry = self.roots.entry(label.root().clone()).or_insert_with(|| {
            *count += 1;
            Entry::default()
        });
        for name in label.names() {
            entry.ask |= Ask::ENTER;
            let dir = entry.child.get_or_insert_with(Dir::default);
            entry = dir.entries.entry(name.clone()).or_insert_with(|| {
                *count += 1;
                Entry::default()
            });
        }
        entry.ask = Ask::from_bits((entry.ask | ask).bits())?;
        if ask.has_child() {
            entry.child.get_or_insert_with(Dir::default);
        }
        if *count > MAX_LABELS {
            return Err(Error::TooManyLabels);
        }
        Ok(())
    }

    /// Lays the questions out and works out every node's digest. A node over 1 MiB is refused.
    pub fn finish(self) -> Result<Shape> {
        lay_out(self.roots)
    }
}
