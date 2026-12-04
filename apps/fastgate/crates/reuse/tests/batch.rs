//! End-to-end reuse against the pass store and live filesystem.

mod compaction;
mod devices;
mod filesystem_kind;
mod fixture;
mod locked_input;
mod measurement;
mod permissions;
mod pseudo;
mod stable_directory;

use fastgate_passes::Miss as StoreMiss;
use fastgate_reuse::{Lookup, Miss, ProducerCheckout};
use fastgate_tree::{Ask, Facts, Lane};
use fixture::{Fixture, Tree, portable, shape, snapshot, unit};

fn claim(result: &Lookup) -> &fastgate_reuse::Hit {
    match result {
        Lookup::Hit(hit) => hit,
        Lookup::Miss(why) => panic!("expected hit, got {why}"),
    }
}

#[test]
fn unchanged_and_touched_bytes_hit_without_a_store_write() {
    let fixture = Fixture::new();
    fixture.tree.write("input", b"same");
    let facts = Facts::new();
    let unit = unit("read", &facts);
    let shape = shape([("input".into(), Ask::READ)]);
    let record = fixture.record(&shape, &unit, portable());
    let key = record.key;
    fixture.publish(&shape, record);
    let before = snapshot(fixture.store.path());
    let units = &[unit];
    assert_eq!(claim(&fixture.validate(units).units[0]).record.key, key);
    fixture.tree.write("input", b"same");
    assert_eq!(claim(&fixture.validate(units).units[0]).record.key, key);
    assert_eq!(snapshot(fixture.store.path()), before);
}

#[test]
fn a_branch_can_return_to_its_previous_pass() {
    let fixture = Fixture::new();
    let facts = Facts::new();
    let unit = unit("read", &facts);
    let shape = shape([("input".into(), Ask::READ)]);
    fixture.tree.write("input", b"branch A");
    let first = fixture.record(&shape, &unit, portable());
    fixture.publish(&shape, first.clone());
    fixture.tree.write("input", b"branch B");
    let second = fixture.record(&shape, &unit, portable());
    fixture.publish(&shape, second.clone());
    let units = &[unit];
    assert_eq!(
        claim(&fixture.validate(units).units[0]).record.key,
        second.key
    );
    fixture.tree.write("input", b"branch A");
    assert_eq!(
        claim(&fixture.validate(units).units[0]).record.key,
        first.key
    );
}

#[test]
fn a_portable_pass_crosses_checkouts_while_raw_proof_is_unavailable() {
    let fixture = Fixture::new();
    let other = Tree::new(&fixture.dir.path().join("other"));
    let facts = Facts::new();
    let portable_unit = unit("portable", &facts);
    let raw_unit = unit("raw", &facts);
    let shape = shape([("input".into(), Ask::READ)]);
    fixture.tree.write("input", b"same bytes");
    other.write("input", b"same bytes");
    fixture.publish(&shape, fixture.record(&shape, &portable_unit, portable()));
    fixture.publish(&shape, fixture.record(&shape, &raw_unit, Lane::StrictRaw));
    let units = &[portable_unit, raw_unit];
    let validation = other.validate(&fixture.reopen(), units);
    assert!(matches!(
        claim(&validation.units[0]).lane,
        Lane::Operational(_)
    ));
    assert_eq!(
        claim(&validation.units[0]).producer_checkout,
        ProducerCheckout::Unknown
    );
    assert!(matches!(validation.units[1], Lookup::Miss(_)));
    assert!(matches!(fixture.validate(units).units[1], Lookup::Miss(_)));
}

#[test]
fn a_pending_attempt_blocks_credit() {
    let fixture = Fixture::new();
    fixture.tree.write("input", b"same");
    let facts = Facts::new();
    let unit = unit("read", &facts);
    let shape = shape([("input".into(), Ask::READ)]);
    fixture.publish(&shape, fixture.record(&shape, &unit, portable()));
    let pending = fixture.store.begin(&unit.weak).expect("open attempt");
    let units = &[unit];
    assert!(matches!(
        fixture.validate(units).units[0],
        Lookup::Miss(Miss::Store(StoreMiss::Unresolved))
    ));
    pending.end().expect("end attempt");
    claim(&fixture.validate(units).units[0]);
}

#[test]
fn a_refused_checkout_bound_key_without_a_pass_blocks_an_unbound_hit() {
    let fixture = Fixture::new();
    fixture.tree.write("input", b"same");
    let facts = Facts::new();
    let unit = unit("read", &facts);
    let shape = shape([("input".into(), Ask::READ)]);
    fixture.publish(&shape, fixture.record(&shape, &unit, portable()));
    let mut bound = Facts::new();
    bound
        .insert(
            "fastgate.checkout-binding",
            &fixture.tree.checkout.identity(),
        )
        .expect("bind checkout");
    let refused = fixture
        .record(&shape, &self::unit("read", &bound), portable())
        .key;
    let units = &[unit];
    claim(&fixture.validate(units).units[0]);
    fixture.store.refuse(&refused).expect("record refusal");
    assert!(matches!(
        fixture.validate(units).units[0],
        Lookup::Miss(Miss::Store(StoreMiss::Refused))
    ));
}

#[test]
fn one_changed_input_does_not_invalidate_another_units_pass() {
    let fixture = Fixture::new();
    let facts = Facts::new();
    let one = unit("one", &facts);
    let two = unit("two", &facts);
    let first = shape([("one".into(), Ask::READ), ("shared".into(), Ask::READ)]);
    let second = shape([("two".into(), Ask::READ), ("shared".into(), Ask::EXISTS)]);
    for path in ["one", "two", "shared"] {
        fixture.tree.write(path, b"before");
    }
    fixture.publish(&first, fixture.record(&first, &one, portable()));
    fixture.publish(&second, fixture.record(&second, &two, portable()));
    let units = &[one, two];
    for result in &fixture.validate(units).units {
        claim(result);
    }
    fixture.tree.write("one", b"after");
    let batch = fixture.validate(units);
    assert!(matches!(batch.units[0], Lookup::Miss(_)));
    claim(&batch.units[1]);
}
