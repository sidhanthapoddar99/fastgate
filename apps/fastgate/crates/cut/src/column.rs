use std::collections::{BTreeMap, BTreeSet};

use fastgate_segment::SealBuilder;

use crate::inventory::check_size;
use crate::record::Record;
use crate::{CaseId, CaseSet, Error};

/// One recorded case. `extra` describes all its extra questions, including their kinds.
pub struct RecordedCase {
    pub id: CaseId,
    pub extra: [u8; 32],
    pub asked: Vec<u32>,
    pub pass: Option<u64>,
}

/// A target's tests column ready to add to a seal, and the passed IDs grouped by class.
pub struct TestsColumn {
    cases: Vec<Case>,
    classes: Vec<[u8; 32]>,
    passed: Vec<CaseSet>,
    postings: BTreeMap<u32, Vec<u16>>,
}

struct Case {
    id: CaseId,
    class: u32,
    pass: Option<u64>,
}

struct Class {
    number: u32,
    labels: Vec<u32>,
    passed: Vec<CaseId>,
}

impl TestsColumn {
    pub fn build(mut cases: Vec<RecordedCase>, common: &[u32]) -> Result<Self, Error> {
        check_size(cases.len())?;
        cases.sort_unstable_by_key(|case| case.id);
        if cases.windows(2).any(|pair| pair[0].id == pair[1].id) {
            return Err(Error::Invalid("duplicate recorded case IDs"));
        }
        let common: BTreeSet<u32> = common.iter().copied().collect();
        let mut classes = group_cases(&mut cases, &common)?;
        for (number, class) in classes.values_mut().enumerate() {
            class.number = number as u32;
        }
        let mut postings: BTreeMap<_, _> = common.into_iter().map(|id| (id, Vec::new())).collect();
        let cases = cases
            .into_iter()
            .enumerate()
            .map(|(number, case)| add_case(number as u16, case, &classes, &mut postings))
            .collect();
        let (classes, passed) = classes
            .into_iter()
            .map(|(digest, class)| (digest, CaseSet::new(class.passed)))
            .unzip();
        Ok(Self {
            cases,
            classes,
            passed,
            postings,
        })
    }

    pub fn cases(&self) -> u32 {
        self.cases.len() as u32
    }

    /// Extra-question digests in class order. The caller assigns one seal unit to each class.
    pub fn classes(&self) -> &[[u8; 32]] {
        &self.classes
    }

    pub fn class_of(&self, case: u32) -> Option<u32> {
        self.cases.get(case as usize).map(|row| row.class)
    }

    /// One passed-ID set per class, in the same order as `classes()`.
    pub fn pass_sets(&self) -> &[CaseSet] {
        &self.passed
    }

    /// Adds this target to the seal. `class_units` gives the seal unit row of each class.
    pub fn write(
        &self,
        seal: &mut SealBuilder,
        key: &[u8; 32],
        class_units: &[u32],
    ) -> Result<(), Error> {
        let distinct = class_units.iter().copied().collect::<BTreeSet<_>>();
        if self.classes.len() != class_units.len() || distinct.len() != class_units.len() {
            return Err(Error::Invalid("each class needs a distinct seal unit"));
        }
        let cases: Vec<_> = self
            .cases
            .iter()
            .map(|case| Record::encode(case.id, class_units[case.class as usize], case.pass))
            .collect();
        let lists: Vec<_> = self
            .postings
            .iter()
            .map(|(&label, cases)| (label, cases.as_slice()))
            .collect();
        seal.target(key, &cases, &lists)?;
        Ok(())
    }
}

fn group_cases(
    cases: &mut [RecordedCase],
    common: &BTreeSet<u32>,
) -> Result<BTreeMap<[u8; 32], Class>, Error> {
    let mut classes = BTreeMap::new();
    for case in cases {
        if case.pass == Some(0) {
            return Err(Error::Invalid("zero is reserved for a case with no pass"));
        }
        case.asked.retain(|label| !common.contains(label));
        case.asked.sort_unstable();
        case.asked.dedup();
        let class = classes.entry(case.extra).or_insert_with(|| Class {
            number: 0,
            labels: case.asked.clone(),
            passed: Vec::new(),
        });
        if class.labels != case.asked {
            return Err(Error::Invalid(
                "cases in a class asked different extra labels",
            ));
        }
        if case.pass.is_some() {
            class.passed.push(case.id);
        }
    }
    Ok(classes)
}

fn add_case(
    number: u16,
    case: RecordedCase,
    classes: &BTreeMap<[u8; 32], Class>,
    postings: &mut BTreeMap<u32, Vec<u16>>,
) -> Case {
    for label in case.asked {
        postings.entry(label).or_default().push(number);
    }
    Case {
        id: case.id,
        class: classes[&case.extra].number,
        pass: case.pass,
    }
}
