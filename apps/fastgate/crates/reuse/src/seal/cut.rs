//! Authenticated per-test columns and the exact fold rows they reference.

mod metadata;
mod persist;

use super::{codec, not_stored};
use fastgate_cut::{CaseId, TargetIndex};
use fastgate_passes::{Checkout, SealRead, Store};
use fastgate_segment::{Seal, TestTarget, seal::MAX_CASES};
use fastgate_tree::{Digest, Fold, Projection, Shape};
use std::collections::BTreeSet;
use std::ops::Range;

pub(super) use metadata::{Metadata, supported};
pub(crate) use persist::TargetRows;
pub(super) use persist::{read_targets, units, write_targets};

pub(super) type LabelOwner = (Range<u32>, CutUnit, Projection, u32);
type LabelOwners = [LabelOwner];

/// The complete identity of a credited fold. Weak keys alone cannot identify a pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct CutUnit {
    pub weak: Digest,
    pub shape: Digest,
    pub key: Digest,
}

impl CutUnit {
    pub(super) fn read(seal: &Seal, row: u32) -> Option<Self> {
        let unit = seal.unit(row)?;
        Some(Self {
            weak: Digest(unit.w),
            shape: Digest(*seal.node_answer(unit.root)?),
            key: Digest(unit.k),
        })
    }

    fn class(self) -> [u8; 32] {
        let mut word = [0; 96];
        for (dst, part) in word
            .as_chunks_mut::<32>()
            .0
            .iter_mut()
            .zip([self.weak, self.shape, self.key])
        {
            *dst = part.0;
        }
        Digest::of(&word).0
    }
}

/// One label ordinal in the stated fold's shape, independent of its position in a seal.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct CutLabel {
    pub unit: CutUnit,
    pub ordinal: u32,
}

/// One case and its independently credited pass under the class's exact fold.
#[derive(Clone, Debug)]
pub struct CutCaseDraft {
    pub id: CaseId,
    pub class: CutUnit,
    pub asked: Vec<CutLabel>,
    /// Time of the credited pass in Unix seconds.
    pub pass: Option<u64>,
    pub cohort: Digest,
}

/// Every case in one proved inventory. A case with no pass stays in the column.
#[derive(Clone, Debug)]
pub struct CutTargetDraft {
    pub weak: Digest,
    pub common: Vec<CutLabel>,
    pub cases: Vec<CutCaseDraft>,
}

impl CutTargetDraft {
    pub(crate) fn check(&self) -> fastgate_diag::Result<()> {
        if self.cases.is_empty() || self.cases.len() > MAX_CASES {
            return Err(not_stored(
                "a cut target needs a bounded nonempty inventory",
            ));
        }
        if self.cases.iter().any(|case| case.pass == Some(0)) {
            return Err(not_stored("a recorded case pass needs a nonzero time"));
        }
        let ids = self
            .cases
            .iter()
            .map(|case| case.id)
            .collect::<BTreeSet<_>>();
        if ids.len() != self.cases.len() {
            return Err(not_stored(
                "a cut target contains duplicate case identities",
            ));
        }
        Ok(())
    }

    pub(super) fn units(&self) -> impl Iterator<Item = CutUnit> + '_ {
        self.common.iter().map(|label| label.unit).chain(
            self.cases.iter().flat_map(|case| {
                std::iter::once(case.class).chain(case.asked.iter().map(|l| l.unit))
            }),
        )
    }
}

/// The checkout seal, authenticated by the store before its test columns can be read.
pub struct CutSeal {
    file: Box<Seal>,
    metadata: Metadata,
    owners: Vec<LabelOwner>,
}

impl CutSeal {
    pub fn read(store: &Store, checkout: &Checkout) -> fastgate_diag::Result<Option<Self>> {
        let SealRead::Found(file) = store.read_seal(checkout)? else {
            return Ok(None);
        };
        if file.targets() == 0 {
            return Ok(None);
        }
        let metadata = Metadata::read(&file).map_err(not_stored)?;
        let owners = label_owners(&file)?;
        Ok(Some(Self {
            file,
            metadata,
            owners,
        }))
    }

    pub fn target(&self, weak: &Digest) -> fastgate_diag::Result<Option<CutTarget<'_>>> {
        self.metadata
            .get(weak)
            .map(|row| row.open(&self.file, &self.owners))
            .transpose()
    }
}

/// One authenticated case index with its executable cohorts and label owners.
pub struct CutTarget<'a> {
    index: TargetIndex<'a>,
    target: TestTarget<'a>,
    file: &'a Seal,
    cohorts: &'a [u8],
    owners: &'a LabelOwners,
}

impl<'a> CutTarget<'a> {
    fn open(
        file: &'a Seal,
        row: u32,
        cohorts: &'a [u8],
        owners: &'a LabelOwners,
    ) -> fastgate_diag::Result<Self> {
        let index = TargetIndex::read(file, row).map_err(not_stored)?;
        let target = file
            .target(row)
            .ok_or_else(|| not_stored("missing test column"))?;
        Ok(Self {
            index,
            target,
            file,
            cohorts,
            owners,
        })
    }

    pub fn index(&self) -> &TargetIndex<'a> {
        &self.index
    }

    pub fn cohort(&self, position: u32) -> Option<Digest> {
        let start = usize::try_from(position).ok()?.checked_mul(32)?;
        Some(Digest(
            self.cohorts
                .get(start..start.checked_add(32)?)?
                .try_into()
                .ok()?,
        ))
    }

    pub fn unit(&self, row: u32) -> Option<CutUnit> {
        CutUnit::read(self.file, row)
    }

    /// Restores a portable class fold from its exact authenticated seal row.
    pub(crate) fn restore<'s>(&self, row: u32, shape: &'s Shape) -> Option<(Digest, Fold<'s>)> {
        let unit = self.file.unit(row)?;
        let index = codec::Index::read(self.file, unit)?;
        let saved = index.view(self.file);
        if saved.shape != shape.digest()
            || saved.projection != Projection::Portable
            || saved.label_count() != shape.label_count()
            || saved.node_count() != shape.node_count()
        {
            return None;
        }
        let mut fold = Fold::portable(shape);
        for id in shape.labels() {
            if let Some((own, walks)) = saved.label(id.index()) {
                fold.restore_label(id, own, walks);
            }
        }
        for id in shape.nodes() {
            if let Some(digest) = saved.node(id.index()) {
                fold.restore_node(id, digest);
            }
        }
        Some((Digest(unit.x), fold))
    }

    /// Global label rows used by this target's common or per-class questions.
    pub fn labels(&self) -> impl Iterator<Item = u32> + '_ {
        (0..self.target.lists()).filter_map(|number| Some(self.target.list(number)?.0))
    }

    pub fn label(&self, global: u32) -> Option<CutLabel> {
        let (span, unit, _, _) = self.owner(global)?;
        Some(CutLabel {
            unit: *unit,
            ordinal: global - span.start,
        })
    }

    /// The exact authenticated fold that owns a global label.
    pub(crate) fn label_row(&self, global: u32) -> Option<u32> {
        Some(self.owner(global)?.3)
    }

    /// Empty posting lists are the questions shared by every case.
    pub(crate) fn common_labels(&self) -> impl Iterator<Item = u32> + '_ {
        (0..self.target.lists()).filter_map(|i| {
            let (global, postings) = self.target.list(i)?;
            postings.is_empty().then_some(global)
        })
    }

    fn owner(&self, global: u32) -> Option<&LabelOwner> {
        let next = self
            .owners
            .partition_point(|(span, _, _, _)| span.start <= global);
        let owner = self.owners.get(next.checked_sub(1)?)?;
        owner.0.contains(&global).then_some(owner)
    }

    pub(crate) fn portable_answer(&self, global: u32) -> Option<(Digest, bool)> {
        if self.owner(global)?.2 != Projection::Portable {
            return None;
        }
        self.answer(global)
    }

    pub fn answer(&self, global: u32) -> Option<(Digest, bool)> {
        let kind = match self.file.label(global)?.first()? {
            1 => false,
            2 => true,
            _ => return None,
        };
        Some((Digest(*self.file.answer(global)?), kind))
    }
}

fn label_owners(file: &Seal) -> fastgate_diag::Result<Vec<LabelOwner>> {
    codec::label_owners(file).ok_or_else(|| not_stored("invalid label spans"))
}
