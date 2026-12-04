//! What a walk gives back: the shape of the run's questions, what the walk saw at each label, the
//! lane the pass can stand in, where each root was, and what the run made and set aside.

pub(crate) mod answer;
mod collect;
mod groups;
mod scratch_outputs;

pub(crate) use collect::Collect;
pub(crate) use scratch_outputs::ScratchOutputs;
pub use scratch_outputs::{ScratchOutput, ScratchOutputKind};

use fastgate_answer::{ArtifactSnapshot, HostPseudo, Kind, Moment, Stamp};
use fastgate_tree::{
    AccessAnswers, Digest, DirectoryIdentity, FileSystemKind, Label, LabelId, Lane, Listing, Root,
    Shape,
};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

/// What the walk saw at one label once the run had ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Seen {
    /// No such name.
    Absent,
    /// Looking the name up failed with this error, other than `ENOENT`.
    Denied(i32),
    Present(Present),
    /// A stamp-free, post-retirement observation of an allowed host setting.
    HostPseudo(HostPseudo),
}

/// An object the walk found, its stamp, and what the questions about it need beyond the stamp.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Present {
    stamp: Stamp,
    link: Option<Vec<u8>>,
    listing: Option<Listing>,
    access: AccessAnswers,
    filesystem_kind: Option<FileSystemKind>,
}

impl Present {
    pub(crate) fn new(stamp: Stamp, link: Option<Vec<u8>>) -> Self {
        Self {
            stamp,
            link,
            listing: None,
            access: AccessAnswers::default(),
            filesystem_kind: None,
        }
    }

    pub(crate) fn listed(stamp: Stamp, listing: Listing) -> Self {
        Self {
            stamp,
            link: None,
            listing: Some(listing),
            access: AccessAnswers::default(),
            filesystem_kind: None,
        }
    }

    pub(crate) fn with_access(mut self, access: AccessAnswers) -> Self {
        self.access = access;
        self
    }

    pub(crate) fn access(&self) -> &AccessAnswers {
        &self.access
    }

    pub(crate) fn with_filesystem_kind(mut self, filesystem_kind: FileSystemKind) -> Self {
        self.filesystem_kind = Some(filesystem_kind);
        self
    }

    pub(crate) fn filesystem_kind(&self) -> Option<FileSystemKind> {
        self.filesystem_kind
    }

    pub fn stamp(&self) -> &Stamp {
        &self.stamp
    }

    /// A link's raw target, read between two equal stamps of the link.
    pub fn link(&self) -> Option<&[u8]> {
        self.link.as_deref()
    }

    /// A listed folder's names, without `.`, `..` and the names the run made in it.
    pub fn listing(&self) -> Option<&Listing> {
        self.listing.as_ref()
    }
}

/// A walk's result. Every label of the shape has what the walk saw there.
#[derive(Clone, Debug)]
pub struct Walked {
    shape: Shape,
    group_shapes: BTreeMap<Digest, Shape>,
    seen: Vec<Seen>,
    lane: Lane,
    places: BTreeMap<Root, PathBuf>,
    deferred: Vec<PathBuf>,
    made: Vec<PathBuf>,
    checkout: PathBuf,
    checkout_bound: bool,
    cargo_mounts: BTreeSet<Label>,
    proved_cargo_artifacts: BTreeSet<Label>,
    proved_cargo_absences: BTreeSet<Label>,
    uncredited_scratch: Vec<PathBuf>,
    generated: BTreeMap<PathBuf, Stamp>,
    walk_entry: Moment,
    stable_scratch_outputs: Option<Box<ScratchOutputs>>,
}

impl Walked {
    pub fn shape(&self) -> &Shape {
        &self.shape
    }

    /// Each attributed group's exact asks from the whole shape, including its ancestors.
    /// A walk without attribution or one that exceeds its attribution allowance has no groups.
    pub fn group_shapes(&self) -> Option<&BTreeMap<Digest, Shape>> {
        (!self.group_shapes.is_empty()).then_some(&self.group_shapes)
    }

    /// A proved, freshly created Cargo namespace whose questions name no retained artifacts.
    pub fn cold_cargo_root(&self) -> bool {
        !self.cargo_mounts.is_empty()
            && !self
                .shape
                .roots()
                .iter()
                .any(|root| matches!(root, Root::Artifact(_)))
    }

    /// Keeps the credited pass in the checkout that observed it.
    pub fn require_checkout(&mut self) {
        self.checkout_bound = true;
    }

    pub(crate) fn is_cold_cargo_mount(&self, label: &Label) -> bool {
        self.cargo_mounts.contains(label)
    }

    /// Keeps the bytes of a recognized Cargo artifact. The native adapter must have validated
    /// its producing unit or established that a verified rebuild replaced its old fingerprint.
    pub fn bind_proved_cargo_artifact(&mut self, path: &Path, stamp: Stamp) {
        let Some((label, Seen::Present(seen))) = self.observation(path) else {
            return;
        };
        if matches!(label.root(), Root::Artifact(_))
            && self
                .shape
                .find(&label)
                .is_some_and(|id| !self.shape.ask(id).contains(fastgate_tree::Ask::EXEC))
            && seen.stamp() == &stamp
            && stamp.kind() == Kind::File
        {
            self.proved_cargo_artifacts.insert(label);
            self.uncredited_scratch.retain(|unproved| unproved != path);
        }
    }

    pub(crate) fn is_proved_cargo_artifact(&self, label: &Label) -> bool {
        self.proved_cargo_artifacts.contains(label)
    }

    /// Keeps exact absent answers observed under a pinned pre-launch Cargo root.
    pub fn bind_proved_cargo_absences(&mut self, root: &Path, before: &ArtifactSnapshot) {
        self.proved_cargo_absences = self
            .shape
            .labels()
            .filter(|&id| matches!(self.seen_at(id), Some(Seen::Absent)))
            .map(|id| self.shape.label(id))
            .filter(|label| matches!(label.root(), Root::Artifact(_)))
            .filter(|label| {
                self.path(label).is_some_and(|path| {
                    path.strip_prefix(root)
                        .is_ok_and(|name| before.absent(name))
                })
            })
            .collect();
    }

    pub(crate) fn is_proved_cargo_absence(&self, label: &Label) -> bool {
        self.proved_cargo_absences.contains(label)
    }

    /// The one stable producer's remaining outputs, for a fresh retirement check only.
    /// None means there is no complete bounded output map.
    pub fn stable_scratch_outputs(&self) -> Option<&[ScratchOutput]> {
        Some(&self.stable_scratch_outputs.as_ref()?.entries)
    }

    /// The retired scratch root's identity for the same bounded output map.
    pub fn stable_scratch_identity(&self) -> Option<DirectoryIdentity> {
        Some(self.stable_scratch_outputs.as_ref()?.root)
    }

    /// Check names discovered by the post-retirement walk as well as spelled recorder paths.
    pub fn has_private_names(&self, private: impl Fn(&str) -> bool) -> bool {
        self.shape.labels().any(|id| {
            let label = self.shape.label(id);
            let bytes = label.path();
            let path = OsStr::from_bytes(&bytes);
            private(&path.to_string_lossy())
                || self
                    .places
                    .get(label.root())
                    .is_some_and(|base| private(&base.join(path).to_string_lossy()))
                || self
                    .seen_at(id)
                    .is_some_and(|seen| private_answer(seen, &private))
        }) || self
            .made
            .iter()
            .chain(&self.deferred)
            .chain(&self.uncredited_scratch)
            .any(|path| private(&path.to_string_lossy()))
    }

    /// What the walk saw at `label`, when its shape contains the label.
    pub fn seen(&self, label: &Label) -> Option<&Seen> {
        self.seen_at(self.shape.find(label)?)
    }

    pub(crate) fn seen_at(&self, label: LabelId) -> Option<&Seen> {
        self.seen.get(label.index())
    }

    /// The strongest lane the walk's proof allows. A credit or a read can only weaken it.
    pub fn lane(&self) -> &Lane {
        &self.lane
    }

    /// The directory of each root the shape names, in this checkout.
    pub fn places(&self) -> &BTreeMap<Root, PathBuf> {
        &self.places
    }

    /// The names in a build lane's artifacts the run changed, or asked about after it changed
    /// them. Their proof is the artifacts' own, not the walk's, so the pass needs it before it is
    /// kept.
    pub fn deferred(&self) -> &[PathBuf] {
        &self.deferred
    }

    /// The names the run made new: its outputs, by the spelling it used or the kernel's name.
    pub fn made(&self) -> &[PathBuf] {
        &self.made
    }

    /// The checkout the recorder identified for the run.
    pub fn checkout(&self) -> &Path {
        &self.checkout
    }

    pub(crate) fn checkout_bound(&self) -> bool {
        self.checkout_bound
    }

    pub(crate) fn uncredited_scratch(&self) -> &[PathBuf] {
        &self.uncredited_scratch
    }

    pub(crate) fn generated(&self, path: &Path, stamp: &Stamp) -> bool {
        self.generated.get(path) == Some(stamp)
    }

    pub(crate) fn walk_entry(&self) -> &Moment {
        &self.walk_entry
    }

    pub(crate) fn observation(&self, path: &Path) -> Option<(Label, &Seen)> {
        let (root, base) = self
            .places
            .iter()
            .filter(|(_, base)| path.starts_with(base))
            .max_by_key(|(_, base)| base.components().count())?;
        let below = path.strip_prefix(base).ok()?;
        let label = Label::new(root.clone(), below.as_os_str().as_bytes()).ok()?;
        let id = self.shape.find(&label)?;
        Some((label, self.seen_at(id)?))
    }

    /// The absolute path of `label` in this checkout.
    pub fn path(&self, label: &Label) -> Option<PathBuf> {
        let base = self.places.get(label.root())?;
        let below = Path::new(std::ffi::OsStr::from_bytes(&label.path())).to_owned();
        Some(if below.as_os_str().is_empty() {
            base.clone()
        } else {
            base.join(below)
        })
    }
}

/// The tree's name for a kind the live tree reports.
pub(crate) fn tree_kind(kind: Kind) -> fastgate_tree::Kind {
    use fastgate_tree::Kind as Tree;
    match kind {
        Kind::File => Tree::Regular,
        Kind::Directory => Tree::Directory,
        Kind::Link => Tree::Symlink,
        Kind::Fifo => Tree::Fifo,
        Kind::Socket => Tree::Socket,
        Kind::CharDevice => Tree::CharDevice,
        Kind::BlockDevice => Tree::BlockDevice,
    }
}

fn private_answer(seen: &Seen, private: &impl Fn(&str) -> bool) -> bool {
    let Seen::Present(present) = seen else {
        return false;
    };
    present
        .link()
        .is_some_and(|link| private(&String::from_utf8_lossy(link)))
        || present.listing().is_some_and(|listing| {
            listing
                .entries()
                .iter()
                .any(|(name, _)| private(&String::from_utf8_lossy(name.as_bytes())))
        })
}
