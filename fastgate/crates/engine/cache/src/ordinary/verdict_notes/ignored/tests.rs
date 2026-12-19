use super::*;
use crate::ordinary::tests::Fixture;
use std::fs;

fn blank() -> Changes {
    Changes {
        origin: "run".into(),
        paths: Vec::new(),
        partial: false,
        hidden: BTreeSet::new(),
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
    trace::write(&path, &part, &map, |_| None).unwrap();
    assert!(fs::metadata(&path).unwrap().len() <= 1 << 20);
    let (first, _) = map.pop_first().unwrap();
    let last = map.last_key_value().unwrap().0.clone();
    map.insert(last.clone(), [2; 32]);
    map.insert(format!("gen/{:092}x", 10_000), [2; 32]);
    map.insert("z".into(), [2; 32]);
    let mut delta = blank();
    trace::compare(&fixture.store.keys, &path, &part, &map, &mut delta).unwrap();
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
        assert!(trace::compare(&fixture.store.keys, &path, &part, &map, &mut changes).is_none());
        assert!(changes.paths.is_empty());
    };
    missing();
    trace::write(&path, &"b".repeat(64), &map, |_| None).unwrap();
    missing();
    trace::write(&path, &part, &map, |_| None).unwrap();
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
    changes.compare(&Fixture::new().store.keys, &[], added.iter());
    assert!(changes.partial);
    assert_eq!(changes.paths.len(), 8);
    assert_eq!(changes.paths[0].path, MASK);
    assert_eq!(changes.paths[1].path, MASK);
    assert_eq!(changes.paths[2].path, "empty/");
}

#[cfg(target_os = "linux")]
#[test]
fn a_replaced_trace_counts_once_and_the_existing_trace_budget_prunes_it() {
    use crate::maintenance::{Policy, prune, status};
    let f = Fixture::new();
    let slot = f.store.ignored_slot(f.root.path(), "one");
    let part = "a".repeat(64);
    trace::write(&slot, &part, &files(5), |_| None).unwrap();
    trace::write(&slot, &part, &files(2), |_| None).unwrap();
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

#[cfg(target_os = "linux")]
#[test]
fn interrupted_publication_leaves_one_budgeted_file_until_retry() {
    use crate::maintenance::{self, LockMode};
    const CHILD: &str = "FG_TEST_INTERRUPT_IGNORED_TRACE";
    if std::env::var_os(CHILD).is_some() {
        let slot = std::env::current_dir().unwrap().join("slot");
        maintenance::with_ordinary(&slot, LockMode::Exclusive, |path| {
            trace::stage(path, &[7; 1024]).unwrap();
            // Exit without unwinding, while the staging file and lock are live.
            std::process::exit(47);
        })
        .unwrap();
    }
    let f = Fixture::new();
    let slot = f.store.ignored_slot(f.root.path(), "retry");
    let size = || maintenance::status(&f.home, Some(&f.project)).unwrap()[0].trace_bytes;
    for _ in 0..2 {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", std::thread::current().name().unwrap()])
            .env(CHILD, "1")
            .current_dir(slot.parent().unwrap())
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(47));
        assert_eq!(size(), 1024);
    }
    trace::write(&slot, &"a".repeat(64), &files(2), |_| None).unwrap();
    assert_eq!(size(), fs::metadata(&slot).unwrap().len());
    assert!(!slot.with_file_name(maintenance::IGNORED_PENDING).exists());
}

#[test]
fn protected_components_never_enter_the_trace_or_any_kind_of_difference() {
    let fixture = Fixture::new();
    let store = &fixture.store;
    let path = store.ignored_slot(fixture.root.path(), "protected");
    let part = "c".repeat(64);
    // Synthetic map only. No credential file is opened.
    let name = "data/.env.local/secret-name";
    let one = Entries::from([(name.to_owned(), [1; 32])]);
    trace::write(&path, &part, &one, |name| {
        store.private_name(name, false, None)
    })
    .unwrap();
    let bytes = fs::read(&path).unwrap();
    assert!(!String::from_utf8_lossy(&bytes).contains("secret-name"));
    let mut added = blank();
    added.compare(&store.keys, &[], one.iter());
    assert_eq!(added.paths[0].path, MASK);
    let edited = Entries::from([(name.to_owned(), [2; 32])]);
    for (now, action) in [(edited, "changed"), (Entries::new(), "removed")] {
        let mut diff = blank();
        trace::compare(&store.keys, &path, &part, &now, &mut diff).unwrap();
        assert_eq!(
            serde_json::to_value(&diff.paths).unwrap(),
            serde_json::json!([{"path": MASK, "change":action}])
        );
    }
}
