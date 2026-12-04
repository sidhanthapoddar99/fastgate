use crate::decision::Renewed;
use crate::inventory::CaseOrder;
use crate::{Bits, CaseId, CaseSet, Error, Random, hedge};

/// The decision's masks in the exact current inventory order used to make it.
pub struct Plan<'a> {
    order: CaseOrder<'a>,
    ok: Bits,
    dirty: Bits,
    cut: Bits,
    run: Bits,
    relooked: Bits,
    hedge: Bits,
    lookups: u32,
}

impl<'a> Plan<'a> {
    pub(crate) fn new(
        order: CaseOrder<'a>,
        ok: Bits,
        dirty: Bits,
        cut: Bits,
        run: Bits,
        renewed: Renewed,
    ) -> Self {
        Self {
            order,
            hedge: Bits::none(ok.len()),
            ok,
            dirty,
            cut,
            run,
            relooked: renewed.passed,
            lookups: renewed.lookups,
        }
    }

    pub fn ok(&self) -> &Bits {
        &self.ok
    }

    pub fn dirty(&self) -> &Bits {
        &self.dirty
    }

    pub fn cut(&self) -> &Bits {
        &self.cut
    }

    pub fn run(&self) -> &Bits {
        &self.run
    }

    pub fn relooked(&self) -> &Bits {
        &self.relooked
    }

    pub fn hedge(&self) -> &Bits {
        &self.hedge
    }

    pub fn lookups(&self) -> u32 {
        self.lookups
    }

    /// The stable ID represented by one position in this plan's masks.
    pub fn case_id(&self, position: u32) -> Option<CaseId> {
        self.order.id(position)
    }

    /// `passed_now` holds the judged passes of this plan's run.
    /// An empty inventory and a partial result cannot credit a target.
    pub fn credits_target(&self, passed_now: &CaseSet) -> Result<bool, Error> {
        if passed_now
            .ids()
            .iter()
            .any(|id| self.order.find(id).is_none_or(|case| !self.run.has(case)))
        {
            return Err(Error::Invalid(
                "reported passes must belong to the planned run",
            ));
        }
        Ok(!self.run.is_empty()
            && self.cut.count() as usize + passed_now.ids().len() == self.run.len() as usize)
    }

    pub(crate) fn with_hedge(mut self, random: &mut impl Random) -> Self {
        if self.run.any() {
            hedge::sample(&self.cut, &mut self.hedge, random);
            self.ok.exclude(&self.hedge);
            self.cut.exclude(&self.hedge);
            self.relooked.exclude(&self.hedge);
            self.run.union(&self.hedge);
        }
        self
    }
}
