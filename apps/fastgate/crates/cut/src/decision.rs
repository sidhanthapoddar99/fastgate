mod relook;

use crate::inventory::CaseOrder;
use crate::{Asked, Bits, CaseSet, Current, Error, Plan, Random, TargetIndex};

pub(crate) use relook::Renewed;
pub use relook::{Credit, DirtyClass, Relook};

/// The current time and retention interval, both in seconds. Future dates and dates at the
/// retention boundary are expired.
pub struct Expiry {
    pub now: u64,
    pub keep: u64,
}

impl Expiry {
    fn fresh(&self, written: u64) -> bool {
        self.now
            .checked_sub(written)
            .is_some_and(|age| age < self.keep)
    }
}

/// Refusals, unresolved work and already selected samples for the target, keyed by stable case ID.
pub struct Marks {
    pub expiry: Expiry,
    pub refused: CaseSet,
    pub pending: CaseSet,
    pub sampled: CaseSet,
}

impl Marks {
    pub fn new(expiry: Expiry) -> Self {
        Self {
            expiry,
            refused: CaseSet::default(),
            pending: CaseSet::default(),
            sampled: CaseSet::default(),
        }
    }
}

/// Inputs to one read-only decision. Changed labels use the same seal's label IDs.
pub struct Decision<'a> {
    order: CaseOrder<'a>,
    ok: Bits,
    changed: Vec<u32>,
    selected: Bits,
}

impl<'a> Decision<'a> {
    pub fn new(
        index: &'a TargetIndex<'a>,
        current: Current<'a>,
        marks: &Marks,
        changed: &[u32],
    ) -> Result<Self, Error> {
        if changed.iter().any(|&label| label >= index.labels()) {
            return Err(Error::Invalid("a changed label is outside the seal"));
        }
        let mut changed = changed.to_vec();
        changed.sort_unstable();
        changed.dedup();
        let order = CaseOrder {
            sealed: index,
            current,
        };
        Ok(Self {
            order,
            ok: usable_cases(&order, marks),
            changed,
            selected: Bits::all(order.len()),
        })
    }

    /// Only the selected case IDs can cut or run.
    pub fn select(mut self, selection: &CaseSet) -> Result<Self, Error> {
        let mut selected = Bits::none(self.order.len());
        for id in selection.ids() {
            let case = self.order.find(id).ok_or(Error::Invalid(
                "a selected case is outside the current inventory",
            ))?;
            selected.set(case);
        }
        self.selected = selected;
        Ok(self)
    }

    pub fn decide<S: Relook>(self, store: &mut S) -> Result<Plan<'a>, S::Error> {
        let dirty = self.dirty();
        let mut cut = self.selected.clone();
        cut.intersect(&self.ok);
        let mut eligible = cut.clone();
        eligible.intersect(&dirty);
        let renewed = self.relook(store, &eligible)?;
        cut.exclude(&dirty);
        cut.union(&renewed.passed);
        let mut run = self.selected;
        run.exclude(&cut);
        Ok(Plan::new(self.order, self.ok, dirty, cut, run, renewed))
    }

    /// Decide and sample the remaining cut cases when the target will run a subset.
    pub fn decide_with_hedge<S: Relook>(
        self,
        store: &mut S,
        random: &mut impl Random,
    ) -> Result<Plan<'a>, S::Error> {
        self.decide(store).map(|plan| plan.with_hedge(random))
    }

    fn dirty(&self) -> Bits {
        let len = self.selected.len();
        let mut dirty = Bits::none(len);
        for label in self.changed.iter().copied() {
            match self.order.sealed.asked(label) {
                Asked::Not => (),
                Asked::Every => return Bits::all(len),
                Asked::Cases(cases) => {
                    for sealed in cases.iter().map(u32::from) {
                        if let Some(case) = self.order.current_position(sealed) {
                            dirty.set(case);
                        }
                    }
                }
            }
        }
        dirty
    }
}

fn usable_cases(order: &CaseOrder<'_>, marks: &Marks) -> Bits {
    let mut ok = Bits::none(order.len());
    let fresh = |case| {
        order
            .sealed
            .pass(case)
            .is_some_and(|time| marks.expiry.fresh(time))
    };
    match order.current {
        Current::Sealed => {
            for case in order.sealed.passed().ones().filter(|&case| fresh(case)) {
                ok.set(case);
            }
        }
        Current::Listed(inventory) => {
            for (case, id) in inventory.ids().iter().enumerate() {
                if order.sealed.find(id).is_some_and(fresh) {
                    ok.set(case as u32);
                }
            }
        }
    }
    let blocked = marks
        .refused
        .ids()
        .iter()
        .chain(marks.pending.ids())
        .chain(marks.sampled.ids());
    for case in blocked.filter_map(|id| order.find(id)) {
        ok.clear(case);
    }
    ok
}
