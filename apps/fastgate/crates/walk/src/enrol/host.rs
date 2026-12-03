//! Samples known host questions independently, before starting the tool.

use super::rebase;
use crate::Roots;
use fastgate_answer::{HostPseudo, SharedTemp, host_pseudo, shared_temp_path};
use fastgate_tree::{Ask, Label, Root, Shape, host_pseudo_ancestor, host_pseudo_path};
use rustix::io::Errno;
use std::collections::BTreeMap;

/// Host answers sampled independently at enrolment.
#[derive(Default)]
pub struct HostBefore {
    pseudo: BTreeMap<(Label, u16), Option<HostPseudo>>,
    temp: BTreeMap<Label, Option<SharedTemp>>,
}

impl HostBefore {
    pub(super) fn read(roots: &Roots, candidates: &[&Shape]) -> Self {
        let mut before = Self::default();
        for shape in candidates {
            for id in shape.labels() {
                let label = shape.label(id);
                let ask = shape.ask(id);
                if label.root() != &Root::Host {
                    continue;
                }
                let Some(path) = rebase(roots, &label) else {
                    continue;
                };
                if host_pseudo_path(&path) || ask == Ask::ENTER && host_pseudo_ancestor(&path) {
                    before
                        .pseudo
                        .entry((label, ask.bits()))
                        .or_insert_with(|| host_pseudo(&path, ask).ok().filter(published_value));
                } else if ask == Ask::ENTER && shared_temp_path(&path) {
                    before
                        .temp
                        .entry(label)
                        .or_insert_with(|| SharedTemp::read(&path, None).ok());
                }
            }
        }
        before
    }

    pub(crate) fn value(&self, label: &Label, ask: Ask) -> Option<HostPseudo> {
        self.pseudo
            .get(&(label.clone(), ask.bits()))
            .copied()
            .flatten()
    }

    pub(crate) fn temp(&self, label: &Label) -> Option<SharedTemp> {
        self.temp.get(label).copied().flatten()
    }
}

// A reproducible negative lookup is an answer. A permission failure cannot
// stand in for a sample of the requested host value.
fn published_value(value: &HostPseudo) -> bool {
    matches!(
        value.errno(),
        None | Some(Errno::NOENT | Errno::NOTDIR | Errno::NAMETOOLONG)
    )
}
