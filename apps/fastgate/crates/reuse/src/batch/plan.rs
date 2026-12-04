//! The candidate shapes and the union of questions they ask.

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
    /// A shared question index for each label in the shape's label order.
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
    labels: BTreeMap<Label, (usize, Ask, bool)>,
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
        let (index, held, plain_enter) = self.labels.entry(label).or_insert((next, ask, false));
        *held |= ask;
        *plain_enter |= ask == Ask::ENTER;
        *index
    }
}

fn groups(labels: BTreeMap<Label, (usize, Ask, bool)>) -> BTreeMap<Root, Vec<Question>> {
    let mut groups = BTreeMap::<Root, Vec<Question>>::new();
    for (label, (index, ask, plain_enter)) in labels {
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
