//! Samples known host and artifact-directory questions independently before starting the tool.

use super::rebase;
use crate::{Roots, live::Live};
use fastgate_answer::{
    HostPseudo, SharedTemp, Stamp, host_pseudo, host_pseudo_question, shared_temp_path,
};
use fastgate_tree::{Ask, Label, Root, Shape};
use rustix::io::Errno;
use std::collections::BTreeMap;

/// Host answers and artifact directory identities sampled independently at enrolment.
#[derive(Default)]
pub struct HostBefore {
    pseudo: BTreeMap<(Label, u32), Option<HostPseudo>>,
    temp: BTreeMap<Label, Option<SharedTemp>>,
    directories: BTreeMap<Label, Option<Stamp>>,
}

impl HostBefore {
    pub(super) fn read(roots: &Roots, candidates: &[&Shape], live: &mut Live) -> Self {
        let mut before = Self::default();
        for shape in candidates {
            for id in shape.labels() {
                let label = shape.label(id);
                let ask = shape.ask(id);
                if !matches!(label.root(), Root::Host | Root::Artifact(_)) {
                    continue;
                }
                let Some(path) = rebase(roots, &label) else {
                    continue;
                };
                if matches!(label.root(), Root::Artifact(_)) {
                    if roots.label(&path).is_ok_and(|exact| exact == label) {
                        before
                            .directories
                            .entry(label)
                            .or_insert_with(|| live.pinned_directory(&path).ok().flatten());
                    }
                } else if host_pseudo_question(&path, ask) {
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

    pub(crate) fn directory(&self, label: &Label) -> Option<Stamp> {
        self.directories.get(label).copied().flatten()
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
