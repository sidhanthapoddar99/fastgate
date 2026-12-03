use fastgate_segment::seal::MAX_CASES;

use crate::{Error, TargetIndex};

/// The stable case identity supplied by the runner.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CaseId(pub [u8; 32]);

/// An inventory in case ID order. Positions are local to this inventory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Inventory(Vec<CaseId>);

/// Passed or blocked case identities for one class key, independent of checkout inventory order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CaseSet(Vec<CaseId>);

/// The inventory that can run now. A listed inventory includes new cases, which have no credit.
#[derive(Clone, Copy)]
pub enum Current<'a> {
    Sealed,
    Listed(&'a Inventory),
}

#[derive(Clone, Copy)]
pub(crate) struct CaseOrder<'a> {
    pub(crate) sealed: &'a TargetIndex<'a>,
    pub(crate) current: Current<'a>,
}

impl CaseOrder<'_> {
    pub(crate) fn len(&self) -> u32 {
        match self.current {
            Current::Sealed => self.sealed.cases(),
            Current::Listed(inventory) => inventory.ids().len() as u32,
        }
    }

    pub(crate) fn id(&self, position: u32) -> Option<CaseId> {
        match self.current {
            Current::Sealed => self.sealed.id(position),
            Current::Listed(inventory) => inventory.ids().get(position as usize).copied(),
        }
    }

    pub(crate) fn find(&self, id: &CaseId) -> Option<u32> {
        match self.current {
            Current::Sealed => self.sealed.find(id),
            Current::Listed(inventory) => inventory.find(id),
        }
    }

    pub(crate) fn current_position(&self, sealed: u32) -> Option<u32> {
        match self.current {
            Current::Sealed => Some(sealed),
            Current::Listed(inventory) => inventory.find(&self.sealed.id(sealed)?),
        }
    }

    pub(crate) fn sealed_position(&self, current: u32) -> Option<u32> {
        match self.current {
            Current::Sealed => Some(current),
            Current::Listed(_) => self.sealed.find(&self.id(current)?),
        }
    }
}

impl Inventory {
    pub fn new(ids: impl IntoIterator<Item = CaseId>) -> Result<Self, Error> {
        let mut ids: Vec<_> = ids.into_iter().take(MAX_CASES + 1).collect();
        check_size(ids.len())?;
        ids.sort_unstable();
        if ids.windows(2).any(|pair| pair[0] == pair[1]) {
            return Err(Error::Invalid("duplicate case IDs in the inventory"));
        }
        Ok(Self(ids))
    }

    pub fn ids(&self) -> &[CaseId] {
        &self.0
    }

    pub fn find(&self, id: &CaseId) -> Option<u32> {
        self.0.binary_search(id).ok().map(|pos| pos as u32)
    }
}

impl CaseSet {
    pub fn new(ids: impl IntoIterator<Item = CaseId>) -> Self {
        let mut ids: Vec<_> = ids.into_iter().collect();
        ids.sort_unstable();
        ids.dedup();
        Self(ids)
    }

    pub fn ids(&self) -> &[CaseId] {
        &self.0
    }

    pub fn contains(&self, id: &CaseId) -> bool {
        self.0.binary_search(id).is_ok()
    }
}

pub(crate) fn check_size(len: usize) -> Result<(), Error> {
    if len > MAX_CASES {
        return Err(Error::Limit("more than 65,536 cases in one target"));
    }
    Ok(())
}
