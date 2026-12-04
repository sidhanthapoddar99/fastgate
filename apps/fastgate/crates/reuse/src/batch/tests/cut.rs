mod runtime;

use super::*;
use crate::{CutCaseDraft, CutLabel, CutTargetDraft, CutUnit, Outcome, Writer};
use fastgate_answer::{Memo, NoLease};
use fastgate_cut::{Asked, CaseId, Expiry};
use fastgate_walk::Enrolment;
use std::collections::BTreeMap;

#[test]
fn a_common_producer_refusal_blocks_the_case_column() {
    let rust = RustColumn::new(None);
    assert!(rust.validate(rust.expiry()).is_some());
    rust.fixture.store.refuse(&rust.producer.key).unwrap();
    assert!(rust.validate(rust.expiry()).is_none());
}

#[test]
fn a_portable_producer_cannot_establish_the_checkout_local_rust_inventory() {
    let rust = RustColumn::new(None);
    let current = rust.validate(rust.expiry()).unwrap();
    let mut draft = current.target().unwrap().draft().unwrap();
    let portable = rust
        .fixture
        .publish_shape("portable producer", true, &rust.fixture.shape);
    draft.common = all_labels(&portable, &rust.fixture.shape);
    write(
        &rust.fixture.store,
        &rust.fixture.checkout,
        [],
        BTreeMap::from([(rust.target, draft)]),
    )
    .unwrap();
    let result = validate_rust_cut(
        &rust.fixture.store,
        &rust.fixture.checkout,
        &rust.fixture.roots,
        rust.target,
        expiry(&portable, &rust.case),
        1,
        |unit| (unit == class(&portable) || unit == class(&rust.case)).then(Facts::new),
    )
    .unwrap();
    assert!(result.is_none());
}

#[test]
fn a_common_producer_requires_its_complete_postings_and_a_fresh_settled_pass() {
    let rust = RustColumn::new(None);
    let mut expired = rust.expiry();
    expired.now = rust.producer.finished_ms / 1000 + expired.keep;
    assert!(rust.validate(expired).is_none());

    let pending = rust.fixture.store.begin(&rust.producer.weak).unwrap();
    assert!(rust.validate(rust.expiry()).is_none());
    pending.end().unwrap();
    assert!(rust.validate(rust.expiry()).is_some());

    let partial = RustColumn::new(Some(1));
    assert!(partial.validate(partial.expiry()).is_none());
    let no_producer = RustColumn::new(Some(0));
    assert!(no_producer.validate(no_producer.expiry()).is_none());
    assert!(
        checked(
            &no_producer.fixture,
            no_producer.target,
            &no_producer.producer,
            &no_producer.case
        )
        .is_some()
    );
}

#[test]
fn rust_producer_input_changes_stay_in_the_common_postings() {
    let rust = RustColumn::new(None);
    fs::write(rust.fixture.checkout.path().join("compile-input"), b"edit").unwrap();
    let hit = rust.validate(rust.expiry()).unwrap();
    let column = hit.target().unwrap();
    let [changed] = hit.changed[..] else {
        panic!("expected one changed producer input");
    };
    assert!(matches!(column.index().asked(changed), Asked::Every));
    assert!(hit.marks.refused.ids().is_empty());
}

#[test]
fn a_rebuild_flag_survives_rewrite_and_leaves_the_cases_read_of_that_file_dirty() {
    let rust = RustColumn::make(None, true);
    let before = rust.validate(rust.expiry()).unwrap();
    let saved = before.rebuild_answers().unwrap();
    assert_eq!(saved.len(), 1);

    rust.fixture.publish("unrelated fold", true);
    let rewritten = rust.validate(rust.expiry()).unwrap();
    assert_eq!(rewritten.rebuild_answers(), Some(saved));

    let input = rust.fixture.checkout.path().join("compile-input");
    fs::write(&input, b"edited").unwrap();
    let edited = rust.validate(rust.expiry()).unwrap();
    let target = edited.target().unwrap();
    assert_eq!(edited.changed.len(), 2);
    let Some(&producer) = edited
        .changed
        .iter()
        .find(|&&label| target.is_rebuild(label))
    else {
        panic!("expected the producer's rebuild posting");
    };
    assert!(matches!(target.index().asked(producer), Asked::Every));
    assert!(edited.changed.iter().any(|&label| {
        !target.is_rebuild(label) && matches!(target.index().asked(label), Asked::Cases(_))
    }));
    assert_ne!(edited.rebuild_answers(), Some(saved));

    fs::remove_file(input).unwrap();
    let missing = rust.validate(rust.expiry()).unwrap();
    assert!(missing.rebuild_answers().is_none());
}

#[test]
fn rebuild_metadata_refuses_noncommon_and_incomplete_postings() {
    let rust = RustColumn::make(None, true);
    let checked = rust.validate(rust.expiry()).unwrap();
    let draft = checked.target().unwrap().draft().unwrap();
    assert_eq!(draft.rebuild.len(), 1);

    let mut foreign = draft.clone();
    foreign.rebuild = foreign.cases[0].asked.clone();
    assert!(foreign.check().is_err());

    let mut incomplete = draft;
    incomplete.common = incomplete.rebuild.clone();
    assert!(
        write(
            &rust.fixture.store,
            &rust.fixture.checkout,
            [],
            BTreeMap::from([(rust.target, incomplete)]),
        )
        .is_err()
    );
}

#[test]
fn changed_answers_keep_their_posting_scope_and_attempt_marks_block_credit() {
    let fixture = Fixture::new(["common", "only-a"].map(str::to_owned));
    let shape_b = inputs(
        fixture.checkout.path(),
        ["common", "only-b"].map(str::to_owned),
    );
    let a = fixture.publish_shape("class a", true, &fixture.shape);
    let b = fixture.publish_shape("class b", true, &shape_b);
    let target = weak("target");
    let draft = CutTargetDraft {
        weak: target,
        common: vec![label(&b, &shape_b, b"common")],
        rebuild: Vec::new(),
        cases: vec![
            case(1, &a, &fixture.shape, &[]),
            case(2, &b, &shape_b, &[b"common"]),
        ],
    };
    write(
        &fixture.store,
        &fixture.checkout,
        [],
        BTreeMap::from([(target, draft)]),
    )
    .unwrap();

    let unchanged = checked(&fixture, target, &a, &b).unwrap();
    assert!(unchanged.changed.is_empty());
    assert!(unchanged.marks.refused.ids().is_empty());
    assert!(unchanged.marks.pending.ids().is_empty());

    fs::write(
        fixture.checkout.path().join("only-a"),
        b"edit this case's input",
    )
    .unwrap();
    let changed = checked(&fixture, target, &a, &b).unwrap();
    let index = changed.target().unwrap();
    let [extra] = changed.changed[..] else {
        panic!("expected only one changed posting");
    };
    let Asked::Cases(cases) = index.index().asked(extra) else {
        panic!("expected one affected class");
    };
    assert_eq!(cases.iter().collect::<Vec<_>>(), [0]);

    fs::write(
        fixture.checkout.path().join("common"),
        b"edit both cases' input",
    )
    .unwrap();
    let changed = checked(&fixture, target, &a, &b).unwrap();
    let index = changed.target().unwrap();
    assert!(
        changed
            .changed
            .iter()
            .any(|&id| matches!(index.index().asked(id), Asked::Every))
    );

    fixture.store.refuse(&b.key).unwrap();
    let refused = checked(&fixture, target, &a, &b).unwrap();
    assert_eq!(refused.marks.refused.ids(), [CaseId([2; 32])]);
    let attempt = fixture.store.begin(&target).unwrap();
    assert!(checked(&fixture, target, &a, &b).is_none());
    attempt.end().unwrap();
    check_owned_attempt(&fixture, target, &a, &b);
}

fn check_owned_attempt(fixture: &Fixture, target: Digest, a: &PassRecord, b: &PassRecord) {
    let mut writer = Writer::new(&fixture.store, &fixture.checkout);
    let mut memo = Memo::new();
    let own = writer
        .begin(
            &target,
            &fixture.roots,
            Enrolment::default(),
            &mut memo,
            &NoLease,
        )
        .unwrap();
    let validate = || {
        own.validate_cut(&fixture.roots, expiry(a, b), 1, |unit| {
            (unit == class(a) || unit == class(b)).then(Facts::new)
        })
        .unwrap()
    };
    assert_eq!(validate().unwrap().weak(), target);
    let another = fixture.store.begin(&target).unwrap();
    assert!(validate().is_none());
    another.end().unwrap();
    assert!(validate().is_some());
    fixture
        .store
        .quarantine(&target, "fixture refusal")
        .unwrap();
    assert!(validate().is_none());
    writer
        .push(own.prepare(Outcome::Partial, &mut memo, &NoLease).unwrap())
        .unwrap();
    writer.publish().unwrap();
}

fn checked(
    fixture: &Fixture,
    target: Digest,
    a: &PassRecord,
    b: &PassRecord,
) -> Option<CheckedCut> {
    validate_cut(
        &fixture.store,
        &fixture.checkout,
        &fixture.roots,
        target,
        expiry(a, b),
        1,
        |unit| (unit == class(a) || unit == class(b)).then(Facts::new),
    )
    .unwrap()
}

fn expiry(a: &PassRecord, b: &PassRecord) -> Expiry {
    Expiry {
        now: a.finished_ms.max(b.finished_ms) / 1000,
        keep: 60,
    }
}

fn class(record: &PassRecord) -> CutUnit {
    CutUnit {
        weak: record.weak,
        shape: record.shape,
        key: record.key,
    }
}

fn label(record: &PassRecord, shape: &Shape, path: &[u8]) -> CutLabel {
    let id = shape
        .labels()
        .find(|&id| shape.label(id).path() == path)
        .unwrap();
    CutLabel {
        unit: class(record),
        ordinal: id.index() as u32,
    }
}

fn case(number: u8, record: &PassRecord, shape: &Shape, common: &[&[u8]]) -> CutCaseDraft {
    let unit = class(record);
    CutCaseDraft {
        id: CaseId([number; 32]),
        class: unit,
        asked: shape
            .labels()
            .filter_map(|id| {
                (!common.contains(&shape.label(id).path().as_slice())).then_some(CutLabel {
                    unit,
                    ordinal: id.index() as u32,
                })
            })
            .collect(),
        pass: Some(record.finished_ms / 1000),
        cohort: Digest([3; 32]),
    }
}

fn all_labels(record: &PassRecord, shape: &Shape) -> Vec<CutLabel> {
    shape
        .labels()
        .map(|id| CutLabel {
            unit: class(record),
            ordinal: id.index() as u32,
        })
        .collect()
}

struct RustColumn {
    fixture: Fixture,
    producer: PassRecord,
    case: PassRecord,
    target: Digest,
}

impl RustColumn {
    fn new(common_limit: Option<usize>) -> Self {
        Self::make(common_limit, false)
    }

    fn make(common_limit: Option<usize>, rebuild_source: bool) -> Self {
        let fixture = Fixture::new(["compile-input", "other-input"].map(str::to_owned));
        let runtime_input = if rebuild_source {
            "compile-input"
        } else {
            "fixture-input"
        };
        let runtime = inputs(fixture.checkout.path(), [runtime_input.to_owned()]);
        let producer = fixture.publish_local_shape("producer", &fixture.shape);
        let case_pass = fixture.publish_local_shape("case", &runtime);
        let target = weak("rust target");
        let mut labels = all_labels(&producer, &fixture.shape);
        if let Some(limit) = common_limit {
            labels.truncate(limit);
        }
        let draft = CutTargetDraft {
            weak: target,
            common: labels,
            rebuild: rebuild_source
                .then(|| label(&producer, &fixture.shape, b"compile-input"))
                .into_iter()
                .collect(),
            cases: vec![case(1, &case_pass, &runtime, &[])],
        };
        write(
            &fixture.store,
            &fixture.checkout,
            [],
            BTreeMap::from([(target, draft)]),
        )
        .unwrap();
        Self {
            fixture,
            producer,
            case: case_pass,
            target,
        }
    }

    fn expiry(&self) -> Expiry {
        expiry(&self.producer, &self.case)
    }

    fn validate(&self, expiry: Expiry) -> Option<CheckedCut> {
        validate_rust_cut(
            &self.fixture.store,
            &self.fixture.checkout,
            &self.fixture.roots,
            self.target,
            expiry,
            1,
            |unit| (unit == class(&self.producer) || unit == class(&self.case)).then(Facts::new),
        )
        .unwrap()
    }
}
