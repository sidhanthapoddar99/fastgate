use std::collections::BTreeMap;

use fastgate_segment::Unit;

use super::Decision;
use crate::{Asked, Bits, CaseId, CaseSet};

/// The caller's verified pass and mark sets for one freshly folded class key.
#[derive(Clone, Default)]
pub struct Credit {
    pub passed: CaseSet,
    pub blocked: CaseSet,
}

/// A dirty class and its still eligible, selected cases. Labels are sorted and unique and
/// describe the changed common and extra questions that this class asked.
pub struct DirtyClass<'a> {
    pub target: &'a [u8; 32],
    pub unit: u32,
    pub sealed: Unit,
    pub cases: &'a [CaseId],
    pub changed: &'a [u32],
}

/// The caller folds the class's live answers and returns credit only for that exact key, after
/// checking the pass record and its marks. An ordinary miss returns empty credit. A lookup that
/// could not complete returns an error.
pub trait Relook {
    type Error;

    fn relook(&mut self, class: &DirtyClass<'_>) -> Result<Credit, Self::Error>;
}

pub(crate) struct Renewed {
    pub(crate) passed: Bits,
    pub(crate) lookups: u32,
}

struct Member {
    current: u32,
    sealed: u16,
    id: CaseId,
}

impl Decision<'_> {
    pub(super) fn relook<S: Relook>(
        &self,
        store: &mut S,
        eligible: &Bits,
    ) -> Result<Renewed, S::Error> {
        let mut renewed = Renewed {
            passed: Bits::none(eligible.len()),
            lookups: 0,
        };
        let mut cases = Vec::new();
        let mut changed = Vec::new();
        for (unit, members) in self.group(eligible) {
            let Some(sealed) = self.order.sealed.unit(unit) else {
                continue;
            };
            let representative = members[0].sealed;
            self.changed_for(representative, &mut changed);
            cases.clear();
            cases.extend(members.iter().map(|member| member.id));
            let credit = store.relook(&DirtyClass {
                target: self.order.sealed.key(),
                unit,
                sealed,
                cases: &cases,
                changed: &changed,
            })?;
            renewed.lookups += 1;
            for member in members {
                if credit.passed.contains(&member.id) && !credit.blocked.contains(&member.id) {
                    renewed.passed.set(member.current);
                }
            }
        }
        Ok(renewed)
    }

    fn group(&self, eligible: &Bits) -> BTreeMap<u32, Vec<Member>> {
        let mut classes: BTreeMap<u32, Vec<Member>> = BTreeMap::new();
        for current in eligible.ones() {
            let Some(sealed) = self.order.sealed_position(current) else {
                continue;
            };
            let Some(row) = self.order.sealed.class(sealed) else {
                continue;
            };
            let Some(id) = self.order.sealed.id(sealed) else {
                continue;
            };
            classes.entry(row).or_default().push(Member {
                current,
                sealed: sealed as u16,
                id,
            });
        }
        classes
    }

    fn changed_for(&self, sealed: u16, out: &mut Vec<u32>) {
        out.clear();
        out.extend(self.changed.iter().copied().filter(
            |&label| match self.order.sealed.asked(label) {
                Asked::Not => false,
                Asked::Every => true,
                Asked::Cases(cases) => cases.contains(sealed),
            },
        ));
    }
}
