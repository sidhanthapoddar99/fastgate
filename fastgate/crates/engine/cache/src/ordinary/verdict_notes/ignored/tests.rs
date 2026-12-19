use super::*;
use crate::ordinary::tests::Fixture;
use std::fs;

fn blank() -> Changes {
    Changes {
        origin: "run".into(),
        paths: Vec::new(),
        partial: false,
    }
}

fn files(count: usize) -> Entries {
    (0..count)
        .map(|i| (format!("gen/{i:092}"), [1; 32]))
        .collect()
}

#[test]
fn only_covered_ranges_can_explain_a_truncated_map() {
    let fixture = Fixture::new();
    let path = fixture.store.ignored_slot(fixture.root.path(), "large");
    let mut map = files(20_000);
    let part = "a".repeat(64);
    trace::write(&path, &part, &map).unwrap();
    assert!(fs::metadata(&path).unwrap().len() <= 1 << 20);
    let (first, _) = map.pop_first().unwrap();
    let last = map.last_key_value().unwrap().0.clone();
    map.insert(last.clone(), [2; 32]);
    map.insert(format!("gen/{:092}x", 10_000), [2; 32]);
    map.insert("z".into(), [2; 32]);
    let mut delta = blank();
    trace::compare(&path, &part, &map, &mut delta).unwrap();
    assert!(delta.partial);
    assert_eq!(
        serde_json::to_value(delta.paths).unwrap(),
        serde_json::json!([
            {"path":first,"change":"removed"}, {"path":last,"change":"changed"},
            {"path":"z","change":"added"}
        ])
    );
}

#[test]
fn a_missing_damaged_or_replaced_slot_supplies_no_evidence() {
    let fixture = Fixture::new();
    let path = fixture.store.ignored_slot(fixture.root.path(), "one");
    assert_ne!(path, fixture.store.ignored_slot(fixture.root.path(), "two"));
    assert_ne!(
        path,
        fixture.store.ignored_slot(Path::new("another"), "one")
    );
    let map = files(4);
    let part = "a".repeat(64);
    let missing = || {
        let mut changes = blank();
        assert!(trace::compare(&path, &part, &map, &mut changes).is_none());
        assert!(changes.paths.is_empty());
    };
    missing();
    trace::write(&path, &"b".repeat(64), &map).unwrap();
    missing();
    trace::write(&path, &part, &map).unwrap();
    let mut bytes = fs::read(&path).unwrap();
    bytes[100] ^= 1;
    fs::write(&path, bytes).unwrap();
    missing();
    crate::ordinary::write_ordinary(&path, part.as_bytes()).unwrap();
    missing();
}

#[test]
fn only_eight_safe_names_are_shown_and_empty_directories_count() {
    let mut changes = blank();
    let mut added = files(15);
    added.insert("empty/".into(), [0; 32]);
    added.insert("../outside".into(), [0; 32]);
    added.insert(".env.local".into(), [0; 32]);
    changes.compare(&[], added.iter());
    assert!(changes.partial);
    assert_eq!(changes.paths.len(), 8);
    assert_eq!(changes.paths[0].path, "empty/");
}

#[cfg(target_os = "linux")]
#[test]
fn a_replaced_trace_counts_once_and_the_existing_trace_budget_prunes_it() {
    use crate::maintenance::{Policy, prune, status};
    let f = Fixture::new();
    let slot = f.store.ignored_slot(f.root.path(), "one");
    let part = "a".repeat(64);
    trace::write(&slot, &part, &files(5)).unwrap();
    trace::write(&slot, &part, &files(2)).unwrap();
    let bytes = fs::metadata(&slot).unwrap().len();
    let totals = || status(&f.home, Some(&f.project)).unwrap().remove(0);
    assert_eq!(totals().trace_bytes, bytes);
    assert_eq!(totals().pass_bytes, 0);
    let clean = |apply| {
        let policy = Policy {
            max_trace_bytes: 0,
            max_pass_bytes: u64::MAX,
        };
        prune(&f.home, Some(&f.project), policy, apply).unwrap()[f.project.as_str()].traces
    };
    assert_eq!(clean(false), 1);
    assert_eq!(totals().trace_bytes, bytes);
    assert_eq!(clean(true), 1);
    assert_eq!(totals().trace_bytes, 0);
    assert!(!slot.exists());
    assert_eq!(clean(true), 0);
}
