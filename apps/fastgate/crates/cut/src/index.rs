use std::collections::HashMap;

use fastgate_segment::seal::CASE;
use fastgate_segment::{Postings, Seal, TestTarget, Unit};

use crate::record::Record;
use crate::{Bits, CaseId, Error};

/// The presence of a label in a target's common or per-case questions.
pub enum Asked<'a> {
    Not,
    Every,
    Cases(Postings<'a>),
}

/// A validated view of a target's case records and postings. From then on, lookups borrow the
/// fixed blocks and posting lists directly from the seal.
pub struct TargetIndex<'a> {
    seal: &'a Seal,
    target: TestTarget<'a>,
    passed: Bits,
}

impl<'a> TargetIndex<'a> {
    pub fn read(seal: &'a Seal, target: u32) -> Result<Self, Error> {
        let target = seal
            .target(target)
            .ok_or(Error::Invalid("no such test target"))?;
        let (passed, classes) = validate_cases(&target, seal.units())?;
        classes.validate_postings(&target)?;
        Ok(Self {
            seal,
            target,
            passed,
        })
    }

    pub fn key(&self) -> &[u8; 32] {
        self.target.key()
    }

    pub fn cases(&self) -> u32 {
        self.target.cases()
    }

    pub fn id(&self, number: u32) -> Option<CaseId> {
        Some(self.record(number)?.id())
    }

    /// The sealed class unit row for this case.
    pub fn class(&self, number: u32) -> Option<u32> {
        Some(self.record(number)?.class())
    }

    pub fn class_unit(&self, number: u32) -> Option<Unit> {
        self.seal.unit(self.class(number)?)
    }

    pub fn pass(&self, number: u32) -> Option<u64> {
        let time = self.record(number)?.time();
        (time != 0).then_some(time)
    }

    pub fn passed(&self) -> &Bits {
        &self.passed
    }

    pub fn find(&self, id: &CaseId) -> Option<u32> {
        let (mut start, mut end) = (0, self.cases());
        while start < end {
            let middle = start + (end - start) / 2;
            match self.id(middle)?.cmp(id) {
                std::cmp::Ordering::Less => start = middle + 1,
                std::cmp::Ordering::Greater => end = middle,
                std::cmp::Ordering::Equal => return Some(middle),
            }
        }
        None
    }

    pub fn asked(&self, label: u32) -> Asked<'a> {
        match self.target.posting_list(label) {
            None => Asked::Not,
            Some(cases) if cases.is_empty() => Asked::Every,
            Some(cases) => Asked::Cases(cases),
        }
    }

    pub(crate) fn labels(&self) -> u32 {
        self.seal.labels()
    }

    pub(crate) fn unit(&self, row: u32) -> Option<Unit> {
        self.seal.unit(row)
    }

    fn record(&self, number: u32) -> Option<Record<'a>> {
        self.target.case(number).map(Record::new)
    }
}

fn validate_cases(target: &TestTarget<'_>, units: u32) -> Result<(Bits, Classes), Error> {
    let mut passed = Bits::none(target.cases());
    let mut classes = Classes::default();
    let mut previous = None;
    let mut case = 0;
    for number in 0..target.blocks() {
        let block = target
            .block(number)
            .ok_or(Error::Malformed("a case block is missing"))?;
        for bytes in block.as_chunks::<CASE>().0 {
            let record = Record::new(bytes);
            record.validate(units)?;
            let id = record.id();
            if previous.is_some_and(|prev| prev >= id) {
                return Err(Error::Malformed(
                    "case IDs in the seal are not strictly ascending",
                ));
            }
            previous = Some(id);
            classes.record(record.class());
            if record.time() != 0 {
                passed.set(case);
            }
            case += 1;
        }
    }
    Ok((passed, classes))
}

/// Scratch for validating that an extra posting lists either all members of a class or none.
#[derive(Default)]
struct Classes {
    ordinals: HashMap<u32, usize>,
    sizes: Vec<u32>,
    by_case: Vec<usize>,
}

impl Classes {
    fn record(&mut self, row: u32) {
        let index = *self.ordinals.entry(row).or_insert_with(|| {
            self.sizes.push(0);
            self.sizes.len() - 1
        });
        self.sizes[index] += 1;
        self.by_case.push(index);
    }

    fn validate_postings(self, target: &TestTarget<'_>) -> Result<(), Error> {
        if self.sizes.len() == self.by_case.len() {
            return Ok(());
        }
        let mut counts = vec![0u32; self.sizes.len()];
        let mut touched = Vec::new();
        for number in 0..target.lists() {
            let (_, list) = target
                .list(number)
                .ok_or(Error::Malformed("a posting list is missing"))?;
            for case in list.iter() {
                let class = self.by_case[case as usize];
                if counts[class] == 0 {
                    touched.push(class);
                }
                counts[class] += 1;
            }
            for class in touched.drain(..) {
                if counts[class] != self.sizes[class] {
                    return Err(Error::Malformed("a posting list omits part of a class"));
                }
                counts[class] = 0;
            }
        }
        Ok(())
    }
}
