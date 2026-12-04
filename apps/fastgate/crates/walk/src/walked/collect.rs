//! Collects observations by portable label before the shape assigns their indices.

use super::groups::GroupLabels;
use super::{ScratchOutputs, Seen, Walked};
use crate::live::{Live, Spot};
use crate::{Certified, Refusal, Roots};
use fastgate_answer::{
    DirectoryAnchor, HostPseudo, Moment, Stamp, same_shared_temp, shared_temp_path,
};
use fastgate_tree::{Ask, Digest, Label, Lane, Root, ShapeBuilder};
use std::collections::{BTreeMap, BTreeSet};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

struct Observed {
    seen: Seen,
    anchor: usize,
    moved: Option<PathBuf>,
    directory_changed: Option<DirectoryChange>,
}

struct DirectoryChange {
    path: PathBuf,
    shared_temp: bool,
    lease_ancestor: bool,
    anchor: bool,
}

impl DirectoryChange {
    fn of(
        path: &Path,
        first: &Stamp,
        next: &Stamp,
        shared_temp: bool,
        lease_ancestor: bool,
        anchor: bool,
    ) -> Option<Self> {
        let stable_shared = (shared_temp || lease_ancestor) && same_shared_temp(first, next);
        let anchor = anchor && DirectoryAnchor::same(first, next);
        (stable_shared || anchor).then(|| Self {
            path: path.to_owned(),
            shared_temp: stable_shared && shared_temp,
            lease_ancestor: stable_shared && lease_ancestor,
            anchor,
        })
    }

    fn restrict(&mut self, next: Self) {
        self.shared_temp &= next.shared_temp;
        self.lease_ancestor &= next.lease_ancestor;
        self.anchor &= next.anchor;
    }
}

pub(crate) struct Collect<'r> {
    roots: &'r Roots,
    seen: BTreeMap<Label, Observed>,
    shape: ShapeBuilder,
    groups: Option<Box<GroupLabels<'r>>>,
    reasons: BTreeSet<&'static str>,
    made: BTreeSet<PathBuf>,
    deferred: BTreeSet<PathBuf>,
    scratch_inputs: BTreeSet<PathBuf>,
    uncredited_scratch: BTreeSet<PathBuf>,
    generated: BTreeMap<PathBuf, Stamp>,
    checkout_bound: bool,
    lease_ancestors: BTreeSet<PathBuf>,
    directory_anchors: BTreeSet<PathBuf>,
    cargo_mounts: BTreeSet<Label>,
    proved_cargo_artifacts: BTreeSet<Label>,
    stable_scratch_outputs: Option<Box<ScratchOutputs>>,
}

impl<'r> Collect<'r> {
    pub fn new(roots: &'r Roots) -> Self {
        Self {
            roots,
            seen: BTreeMap::new(),
            shape: ShapeBuilder::new(),
            groups: None,
            reasons: BTreeSet::new(),
            made: BTreeSet::new(),
            deferred: BTreeSet::new(),
            scratch_inputs: BTreeSet::new(),
            uncredited_scratch: BTreeSet::new(),
            generated: BTreeMap::new(),
            checkout_bound: false,
            lease_ancestors: BTreeSet::new(),
            directory_anchors: BTreeSet::new(),
            cargo_mounts: BTreeSet::new(),
            proved_cargo_artifacts: BTreeSet::new(),
            stable_scratch_outputs: None,
        }
    }

    pub fn lease_ancestor(&mut self, path: &Path) {
        self.lease_ancestors.insert(path.to_owned());
    }

    pub fn directory_anchor(&mut self, path: &Path) {
        self.directory_anchors.insert(path.to_owned());
    }

    pub fn is_directory_anchor(&self, path: &Path) -> bool {
        self.directory_anchors.contains(path)
    }

    pub fn stable_scratch_outputs(&mut self, outputs: Option<ScratchOutputs>) {
        self.stable_scratch_outputs = outputs.map(Box::new);
    }

    pub fn cold_cargo_mount(&mut self, label: &Label) {
        self.cargo_mounts.insert(label.clone());
    }

    pub fn proved_cargo_artifact(&mut self, label: Label) {
        self.proved_cargo_artifacts.insert(label);
    }

    pub fn roots(&self) -> &Roots {
        self.roots
    }

    pub fn observe(&mut self, spot: &Spot, seen: Seen) -> Result<Label, Refusal> {
        let label = self.roots.label(&spot.path)?;
        self.hold(label, spot, seen)
    }

    pub fn observe_host(&mut self, path: &Path, value: HostPseudo) -> Result<Label, Refusal> {
        let relative = path
            .strip_prefix("/")
            .expect("a host pseudo-path is absolute");
        let label = Label::new(Root::Host, relative.as_os_str().as_bytes())?;
        let spot = Spot {
            path: path.to_owned(),
            anchor: 0,
        };
        self.hold(label, &spot, Seen::HostPseudo(value))
    }

    fn hold(&mut self, label: Label, spot: &Spot, seen: Seen) -> Result<Label, Refusal> {
        if let Some(held) = self.seen.get_mut(&label) {
            let shared_temp = label.root() == &Root::Host && shared_temp_path(&spot.path);
            let lease_ancestor = self.lease_ancestors.contains(&spot.path);
            let anchor = self.directory_anchors.contains(&spot.path);
            if (shared_temp || lease_ancestor || anchor)
                && let (Seen::Present(first), Seen::Present(next)) = (&held.seen, &seen)
                && first.stamp() != next.stamp()
                && let Some(change) = DirectoryChange::of(
                    &spot.path,
                    first.stamp(),
                    next.stamp(),
                    shared_temp,
                    lease_ancestor,
                    anchor,
                )
            {
                if let Some(previous) = &mut held.directory_changed {
                    previous.restrict(change);
                } else {
                    held.directory_changed = Some(change);
                }
            } else if combine(&mut held.seen, seen).is_none() {
                held.moved = Some(spot.path.clone());
            }
        } else {
            if self.seen.len() == fastgate_tree::MAX_LABELS {
                return Err(fastgate_tree::Error::TooManyLabels.into());
            }
            self.seen.insert(
                label.clone(),
                Observed {
                    seen,
                    anchor: spot.anchor,
                    moved: None,
                    directory_changed: None,
                },
            );
        }
        Ok(label)
    }

    pub fn ask(&mut self, label: &Label, ask: Ask) -> Result<(), Refusal> {
        self.shape.ask(label, ask)?;
        if self
            .groups
            .as_mut()
            .is_some_and(|groups| !groups.ask(label, ask))
        {
            self.groups = None;
        }
        Ok(())
    }

    pub fn attribute(&mut self, groups: &'r BTreeMap<(u64, u32), Vec<Digest>>) {
        self.groups = Some(Box::new(GroupLabels::new(groups)));
    }

    pub fn group_call(&mut self, call: Option<(u64, u32)>) {
        if self
            .groups
            .as_mut()
            .is_some_and(|groups| !groups.select(call))
        {
            self.groups = None;
        }
    }

    pub fn reason(&mut self, reason: &'static str) {
        self.reasons.insert(reason);
    }

    pub fn made(&mut self, path: &Path) {
        self.made.insert(path.to_owned());
    }

    pub fn defer(&mut self, path: &Path) {
        self.deferred.insert(path.to_owned());
    }

    pub fn scratch_input(&mut self, path: &Path) {
        self.scratch_inputs.insert(path.to_owned());
    }

    pub fn scratch_inputs(&self) -> Vec<PathBuf> {
        self.scratch_inputs.iter().cloned().collect()
    }

    pub fn uncredited_scratch(&mut self, path: &Path) {
        self.uncredited_scratch.insert(path.to_owned());
    }

    pub fn generated(&mut self, path: &Path, stamp: Stamp) {
        if let Some(previous) = self.generated.insert(path.to_owned(), stamp)
            && previous != stamp
        {
            self.uncredited_scratch(path);
        }
    }

    pub fn bind_checkout(&mut self, reason: &'static str) {
        self.checkout_bound = true;
        self.reason(reason);
    }

    pub fn stamp(&self, label: &Label) -> Option<&Stamp> {
        match &self.seen.get(label)?.seen {
            Seen::Present(present) => Some(present.stamp()),
            _ => None,
        }
    }

    pub fn listed(&self, label: &Label) -> bool {
        matches!(self.seen.get(label), Some(Observed { seen: Seen::Present(present), .. })
            if present.listing().is_some())
    }

    pub fn finish(
        mut self,
        live: &Live,
        certified: Certified,
        walk_entry: Moment,
    ) -> Result<Walked, Refusal> {
        let shape = self.shape.finish()?;
        if shape.label_count() == 0 {
            return Err(Refusal::NoQuestions);
        }
        let mut lane = if certified.portable {
            Lane::StrictCertified
        } else {
            Lane::operational("no portability certificate")?
        };
        for reason in self.reasons {
            lane = lane.weaken(reason)?;
        }
        let mut seen = Vec::with_capacity(shape.label_count());
        for id in shape.labels() {
            let label = shape.label(id);
            let observed = self
                .seen
                .remove(&label)
                .ok_or_else(|| Refusal::Unobserved {
                    label: label.to_string(),
                })?;
            if let Some(path) = observed.moved {
                return Err(Refusal::Moved { path });
            }
            let ask = shape.ask(id);
            if ask.contains(Ask::LEASE_ANCESTOR_STAT) && !ask.is_lease_ancestor_stat() {
                return Err(Refusal::Unanswerable {
                    label: label.to_string(),
                    field: "lease ancestor metadata mixed with another question",
                });
            }
            if let Some(change) = observed.directory_changed
                && !(change.shared_temp && ask == Ask::ENTER
                    || change.lease_ancestor && ask.is_lease_ancestor_stat()
                    || change.anchor && ask.is_directory_anchor())
            {
                return Err(Refusal::Moved { path: change.path });
            }
            if let Some(reason) = live.reason(observed.anchor) {
                lane = lane.weaken(reason)?;
            }
            seen.push(observed.seen);
        }
        let places = shape
            .roots()
            .iter()
            .map(|root| {
                let base = self.roots.place(root).ok_or_else(|| Refusal::Unobserved {
                    label: root.class(),
                })?;
                Ok((root.clone(), base.to_owned()))
            })
            .collect::<Result<_, Refusal>>()?;
        let group_shapes = self
            .groups
            .and_then(|groups| groups.shapes(&shape))
            .unwrap_or_default();
        Ok(Walked {
            shape,
            group_shapes,
            seen,
            lane,
            places,
            made: self.made.into_iter().collect(),
            deferred: self.deferred.into_iter().collect(),
            checkout: self.roots.checkout().to_owned(),
            checkout_bound: self.checkout_bound,
            cargo_mounts: self.cargo_mounts,
            proved_cargo_artifacts: self.proved_cargo_artifacts,
            proved_cargo_absences: BTreeSet::new(),
            uncredited_scratch: self.uncredited_scratch.into_iter().collect(),
            generated: self.generated,
            walk_entry,
            stable_scratch_outputs: self.stable_scratch_outputs,
        })
    }
}

fn combine(held: &mut Seen, seen: Seen) -> Option<()> {
    match (held, seen) {
        (Seen::Present(held), Seen::Present(new)) if held.stamp == new.stamp => {
            extend(&mut held.link, new.link)?;
            extend(&mut held.listing, new.listing)?;
            extend(&mut held.filesystem_kind, new.filesystem_kind)?;
            held.access.merge(&new.access)
        }
        (Seen::HostPseudo(held), Seen::HostPseudo(new)) => host(held, new),
        (held, seen) if *held == seen => Some(()),
        _ => None,
    }
}

fn host(held: &mut HostPseudo, new: HostPseudo) -> Option<()> {
    match (held, new) {
        (
            HostPseudo::Present { kind, meta, digest },
            HostPseudo::Present {
                kind: new_kind,
                meta: new_meta,
                digest: new_digest,
            },
        ) if *kind == new_kind && *meta == new_meta => extend(digest, new_digest),
        (
            held @ HostPseudo::Parent(_),
            next @ HostPseudo::Present {
                kind: fastgate_tree::Kind::Directory,
                ..
            },
        ) => {
            *held = next;
            Some(())
        }
        (
            HostPseudo::Present {
                kind: fastgate_tree::Kind::Directory,
                ..
            },
            HostPseudo::Parent(_),
        ) => Some(()),
        (held, new) if *held == new => Some(()),
        _ => None,
    }
}

fn extend<T: Eq>(held: &mut Option<T>, new: Option<T>) -> Option<()> {
    if let Some(new) = new {
        match held {
            Some(old) if *old != new => return None,
            Some(_) => {}
            None => *held = Some(new),
        }
    }
    Some(())
}
