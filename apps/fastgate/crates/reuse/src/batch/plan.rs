//! Candidate shapes and the observations their compatible questions share.

use super::Unit;
use crate::candidates;
use crate::seal::SealState;
use fastgate_passes::Segments;
use fastgate_tree::{Ask, Digest, Label, Root, Shape};
use std::collections::{BTreeMap, HashMap};
use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};

pub(super) struct Plan {
    groups: BTreeMap<Root, Vec<Question>>,
    shapes: Vec<Candidate>,
    loaded: HashMap<Digest, Option<usize>>,
    recipes: BTreeMap<Digest, Vec<usize>>,
    labels: usize,
}

pub(super) struct Candidate {
    pub shape: Shape,
    /// The observation index for each label in the shape's label order.
    pub questions: Vec<usize>,
}

pub(super) struct Question {
    pub index: usize,
    pub ask: Ask,
    pub plain_enter: bool,
    pub path: PathBuf,
}

impl AsRef<Path> for Question {
    fn as_ref(&self) -> &Path {
        &self.path
    }
}

impl Plan {
    pub fn load(
        segments: &Segments<'_>,
        seal: &SealState,
        units: &[Unit<'_>],
    ) -> fastgate_diag::Result<Self> {
        let mut collect = Collect::default();
        let mut recipes = BTreeMap::new();
        for unit in units {
            if let std::collections::btree_map::Entry::Vacant(row) = recipes.entry(unit.weak) {
                row.insert(collect.recipe(segments, seal, &unit.weak)?);
            }
        }
        Ok(Self {
            labels: collect.labels.len(),
            groups: groups(collect.labels),
            shapes: collect.shapes,
            loaded: collect.loaded,
            recipes,
        })
    }

    pub fn exact(
        segments: &Segments<'_>,
        shapes: impl IntoIterator<Item = Digest>,
    ) -> Option<Self> {
        let mut collect = Collect::default();
        for digest in shapes {
            collect.candidate(segments, digest)?;
        }
        Some(Self {
            labels: collect.labels.len(),
            groups: groups(collect.labels),
            shapes: collect.shapes,
            loaded: collect.loaded,
            recipes: BTreeMap::new(),
        })
    }

    pub fn exact_shape(&self, digest: &Digest) -> Option<&Candidate> {
        self.loaded.get(digest)?.map(|index| &self.shapes[index])
    }

    pub fn candidates(&self, weak: &Digest) -> impl Iterator<Item = &Candidate> {
        self.recipes[weak].iter().map(|&i| &self.shapes[i])
    }

    pub fn groups(&self) -> &BTreeMap<Root, Vec<Question>> {
        &self.groups
    }

    pub fn labels(&self) -> usize {
        self.labels
    }
}

#[derive(Default)]
struct Collect {
    shapes: Vec<Candidate>,
    loaded: HashMap<Digest, Option<usize>>,
    labels: LabelQuestions,
}

type LabelQuestions = BTreeMap<(Label, ObservationClass), (usize, Ask, bool)>;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum ObservationClass {
    Ordinary,
    StableDirectory,
    LeaseAncestor,
    HostParent,
}

impl ObservationClass {
    fn of(ask: Ask) -> Self {
        if ask.stable_directory_only() {
            Self::StableDirectory
        } else if ask.is_lease_ancestor_stat() {
            Self::LeaseAncestor
        } else if ask.is_host_pseudo_parent() {
            Self::HostParent
        } else {
            Self::Ordinary
        }
    }
}

impl Collect {
    fn recipe(
        &mut self,
        segments: &Segments<'_>,
        seal: &SealState,
        weak: &Digest,
    ) -> fastgate_diag::Result<Vec<usize>> {
        let sealed = seal.get(weak).map(|unit| unit.shape);
        let ordered = candidates::ordered(segments, sealed, weak)?;
        Ok(ordered
            .filter_map(|root| self.candidate(segments, root))
            .collect())
    }

    fn candidate(&mut self, segments: &Segments<'_>, root: Digest) -> Option<usize> {
        if let Some(index) = self.loaded.get(&root) {
            return *index;
        }
        let index = segments
            .shape(&root)
            .filter(|s| s.label_count() > 0)
            .map(|shape| {
                let index = self.shapes.len();
                let questions = shape
                    .labels()
                    .map(|id| self.question(shape.label(id), shape.ask(id)))
                    .collect();
                self.shapes.push(Candidate { shape, questions });
                index
            });
        self.loaded.insert(root, index);
        index
    }

    fn question(&mut self, label: Label, ask: Ask) -> usize {
        let next = self.labels.len();
        let key = (label, ObservationClass::of(ask));
        let (index, held, plain_enter) = self.labels.entry(key).or_insert((next, ask, false));
        *held |= ask;
        *plain_enter |= ask == Ask::ENTER;
        *index
    }
}

fn groups(labels: LabelQuestions) -> BTreeMap<Root, Vec<Question>> {
    let mut groups = BTreeMap::<Root, Vec<Question>>::new();
    for ((label, _), (index, ask, plain_enter)) in labels {
        groups
            .entry(label.root().clone())
            .or_default()
            .push(Question {
                index,
                ask,
                plain_enter,
                path: OsString::from_vec(label.path()).into(),
            });
    }
    groups
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candidates_share_an_observation_only_with_compatible_questions() {
        let mut collect = Collect::default();
        let directory = Label::new(Root::artifact("cargo").unwrap(), b"debug").unwrap();
        let ordinary = collect.question(directory.clone(), Ask::ENTER);
        let stable = collect.question(directory.clone(), Ask::STABLE_DIRECTORY);
        assert_ne!(ordinary, stable);
        assert_eq!(
            collect.question(
                directory.clone(),
                Ask::STABLE_DIRECTORY | Ask::EXISTS | Ask::ENTER
            ),
            stable
        );
        assert_eq!(
            collect.question(directory, Ask::STABLE_DIRECTORY | Ask::LIST),
            ordinary
        );

        let host = Label::new(Root::Host, b"proc/sys/vm").unwrap();
        let parent = Ask::HOST_PSEUDO_PARENT | Ask::ENTER;
        let ancestor = collect.question(host.clone(), parent);
        let direct = collect.question(host.clone(), Ask::STAT);
        assert_ne!(ancestor, direct);
        assert_eq!(collect.question(host, parent), ancestor);

        let lease = Label::new(Root::Host, b"tmp").unwrap();
        let ancestor = collect.question(lease.clone(), Ask::LEASE_ANCESTOR_STAT);
        let ordinary = collect.question(lease.clone(), Ask::STAT);
        assert_ne!(ancestor, ordinary);
        assert_eq!(
            collect.question(lease, Ask::LEASE_ANCESTOR_STAT | Ask::ENTER),
            ancestor
        );
    }
}
