//! Label ownership follows the call being replayed. Each group keeps the questions its calls asked.

use fastgate_tree::{Ask, Digest, Label, Shape, ShapeBuilder};
use std::collections::BTreeMap;

const MAX_GROUPS: usize = 4096;
const MAX_RETAINED_BYTES: usize = 32 * 1024 * 1024;

pub(super) struct GroupLabels<'a> {
    calls: &'a BTreeMap<(u64, u32), Vec<Digest>>,
    active: &'a [Digest],
    labels: BTreeMap<Digest, BTreeMap<Label, Ask>>,
    remaining: usize,
}

impl<'a> GroupLabels<'a> {
    pub(super) fn new(calls: &'a BTreeMap<(u64, u32), Vec<Digest>>) -> Self {
        Self {
            calls,
            active: &[],
            labels: BTreeMap::new(),
            remaining: MAX_RETAINED_BYTES,
        }
    }

    pub(super) fn select(&mut self, call: Option<(u64, u32)>) -> bool {
        self.active = call
            .and_then(|call| self.calls.get(&call))
            .map_or(&[], Vec::as_slice);
        self.active.len() <= MAX_GROUPS
    }

    pub(super) fn ask(&mut self, label: &Label, ask: Ask) -> bool {
        for &group in self.active {
            if self.labels.len() == MAX_GROUPS && !self.labels.contains_key(&group) {
                return false;
            }
            let labels = self.labels.entry(group).or_default();
            if include(label, ask, labels, &mut self.remaining).is_none() {
                return false;
            }
        }
        true
    }

    pub(super) fn shapes(self, whole: &Shape) -> Option<BTreeMap<Digest, Shape>> {
        self.labels
            .into_iter()
            .map(|(group, labels)| Some((group, from_labels(whole, labels)?)))
            .collect()
    }
}

fn include(
    label: &Label,
    ask: Ask,
    labels: &mut BTreeMap<Label, Ask>,
    remaining: &mut usize,
) -> Option<()> {
    let mut ask = ask;
    for depth in (0..=label.names().len()).rev() {
        let ancestor =
            Label::from_names(label.root().clone(), label.names()[..depth].to_vec()).ok()?;
        match labels.entry(ancestor) {
            std::collections::btree_map::Entry::Occupied(mut held) => {
                *held.get_mut() |= ask;
                break;
            }
            std::collections::btree_map::Entry::Vacant(slot) => {
                *remaining = remaining.checked_sub(retained_bytes(slot.key()))?;
                slot.insert(ask);
            }
        }
        ask = Ask::ENTER;
    }
    Some(())
}

fn retained_bytes(label: &Label) -> usize {
    // Budget the label, tree entries and copies made while the subshape is laid out.
    256 + label
        .names()
        .iter()
        .map(|name| 64 + name.as_bytes().len())
        .sum::<usize>()
}

fn from_labels(whole: &Shape, labels: BTreeMap<Label, Ask>) -> Option<Shape> {
    let mut shape = ShapeBuilder::new();
    for (label, mut ask) in labels {
        let entire = whole.ask(whole.find(&label)?);
        if entire.is_lease_ancestor_stat() {
            ask |= Ask::LEASE_ANCESTOR_STAT;
        }
        shape.ask(&label, ask).ok()?;
    }
    shape.finish().ok()
}
