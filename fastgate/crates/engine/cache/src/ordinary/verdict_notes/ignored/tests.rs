use super::*;
use crate::ordinary::tests::Fixture;
use std::fs;

fn blank() -> Changes {
    Changes {
        origin: "run".into(),
        paths: Vec::new(),
        partial: false,
        protected: 0,
        removed: 0,
    }
}

fn baseline(count: usize) -> Baseline {
    Baseline {
        origin: "run".into(),
        part: "a".repeat(64),
        count,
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
    trace::write(&path, &part, &map, |_| false).unwrap();
    assert!(fs::metadata(&path).unwrap().len() <= 1 << 20);
    map.pop_first().unwrap();
    let last = map.last_key_value().unwrap().0.clone();
    map.insert(last.clone(), [2; 32]);
    map.insert(format!("gen/{:092}x", 10_000), [2; 32]);
    map.insert("z".into(), [2; 32]);
    let mut delta = blank();
    trace::compare(&path, &baseline(20_000), &map, &mut delta).unwrap();
    assert!(delta.partial);
    assert_eq!(delta.removed, 1);
    assert_eq!(
        serde_json::to_value(delta.paths).unwrap(),
        serde_json::json!([
            {"path":last,"change":"changed"},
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
        assert!(trace::compare(&path, &baseline(4), &map, &mut changes).is_none());
        assert!(changes.paths.is_empty());
    };
    missing();
    trace::write(&path, &"b".repeat(64), &map, |_| false).unwrap();
    missing();
    trace::write(&path, &part, &map, |_| false).unwrap();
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
    assert_eq!(changes.paths.len(), 6);
    assert_eq!(changes.protected, 2);
    assert_eq!(changes.paths[0].path, "empty/");
}

#[cfg(target_os = "linux")]
#[test]
fn a_replaced_trace_counts_once_and_the_existing_trace_budget_prunes_it() {
    use crate::maintenance::{Policy, prune, status};
    let f = Fixture::new();
    let slot = f.store.ignored_slot(f.root.path(), "one");
    let part = "a".repeat(64);
    trace::write(&slot, &part, &files(5), |_| false).unwrap();
    trace::write(&slot, &part, &files(2), |_| false).unwrap();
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
    use crate::maintenance;
    const CHILD: &str = "FG_TEST_INTERRUPT_IGNORED_TRACE";
    if std::env::var_os(CHILD).is_some() {
        let slot = std::env::current_dir().unwrap().join("slot");
        trace::with_writer(&slot, |path| -> std::io::Result<()> {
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
    trace::write(&slot, &"a".repeat(64), &files(2), |_| false).unwrap();
    assert_eq!(size(), fs::metadata(&slot).unwrap().len());
    assert!(!slot.with_file_name(maintenance::IGNORED_PENDING).exists());
}

#[test]
fn protected_components_never_enter_the_trace_or_any_kind_of_difference() {
    let fixture = Fixture::new();
    let store = &fixture.store;
    let path = store.ignored_slot(fixture.root.path(), "protected");
    let old = baseline(2);
    let one = Entries::from([
        ("data/.env.local/a".into(), [1; 32]),
        ("data/.env.local/b".into(), [2; 32]),
    ]);
    for path in one.keys() {
        assert!(crate::files::ignored::visible_path(Path::new(path), |_| false).is_none());
    }
    trace::write(&path, &old.part, &one, |_| false).unwrap();
    // The seal and header alone. No name, identifier or per-file digest.
    assert_eq!(fs::metadata(&path).unwrap().len(), 134);
    let mut added = blank();
    added.compare(&[], one.iter());
    assert_eq!(added.protected, 2);
    assert!(added.paths.is_empty());
    let mut diff = blank();
    trace::compare(&path, &old, &Entries::new(), &mut diff).unwrap();
    assert_eq!(diff.removed, 2);
    assert!(diff.paths.is_empty());
    let mut mixed = one;
    mixed.insert("public".into(), [3; 32]);
    let mut diff = blank();
    trace::compare(&path, &old, &mixed, &mut diff).unwrap();
    assert_eq!(diff.paths[0].path, "public");
    assert_eq!(diff.protected, 0);
}

#[test]
fn holding_the_trace_writer_keeps_pass_lookup_and_confirmation_available() {
    use crate::declared::Stamps;
    use crate::ordinary::{
        KeyedRun, Lookup, PassKeys, SampleRate, VerdictPass, VerdictScope, Within,
    };
    let fixture = Fixture::new();
    let root = fixture.root.path();
    let store = &fixture.store;
    let scope = VerdictScope {
        root,
        common_git_dir: root,
        project_prefix: "",
    };
    let key = store.verdict_key(scope, "t", KeyedRun::default());
    let (passes, stamps) = (store.passes(root, "first"), Stamps::default());
    let lookup = || {
        let found = passes.look_up(&key, Within::Project, &stamps, SampleRate(0));
        found.into_attempt().unwrap()
    };
    let counts = crate::ordinary::PassCounts {
        passed: 1.try_into().unwrap(),
        skipped: 0,
    };
    let pass = VerdictPass::new("first", counts, store.verdict_cases(["case"]));
    let keys = PassKeys {
        pass: &key,
        failed: &key,
    };
    passes.store(&lookup().0, keys, pass, vec![]).unwrap();
    let confirmed = || {
        let (attempt, result) = lookup();
        assert!(matches!(result, Lookup::Hit(_)));
        let taken = passes.accept(&attempt, keys, Within::Project, &stamps);
        assert_eq!(taken, Ok(Vec::new()));
    };
    confirmed();
    let slot = store.ignored_slot(root, "other");
    trace::with_writer(&slot, |_| {
        confirmed();
        assert!(trace::write(&slot, &"a".repeat(64), &files(2), |_| false).is_err());
        confirmed();
        Ok(())
    })
    .unwrap();
    confirmed();
}

#[test]
fn a_name_from_the_omitted_middle_is_never_shown_on_removal() {
    let f = Fixture::new();
    let slot = f.store.ignored_slot(f.root.path(), "t");
    let wide = files(20_000);
    let secret = wide.keys().nth(10_000).unwrap();
    trace::write(&slot, &baseline(wide.len()).part, &wide, |name| {
        name == secret
    })
    .unwrap();
    let narrow = Entries::from([(secret.clone(), [1; 32])]);
    let mut changes = blank();
    trace::compare(&slot, &baseline(wide.len()), &narrow, &mut changes).unwrap();
    assert!(changes.partial && changes.paths.is_empty());
    let old = baseline(1);
    trace::write(&slot, &old.part, &narrow, |_| false).unwrap();
    let mut removed = blank();
    trace::compare(&slot, &old, &Entries::new(), &mut removed).unwrap();
    assert!(removed.paths.is_empty());
    assert_eq!(removed.removed, 1);
    assert!(!serde_json::to_string(&removed).unwrap().contains(secret));
}

/// A target ends while another one of its run starts, which holds the store for a moment.
#[test]
fn a_note_waits_for_a_hold_of_the_store() {
    use crate::maintenance::{LockMode, with_ordinary};
    let f = Fixture::new();
    let slot = f.store.ignored_slot(f.root.path(), "t");
    std::thread::scope(|scope| {
        let written = with_ordinary(&slot, LockMode::Exclusive, |_| {
            let written =
                scope.spawn(|| trace::write(&slot, &"a".repeat(64), &files(2), |_| false));
            std::thread::sleep(std::time::Duration::from_millis(200));
            assert!(!written.is_finished());
            written
        });
        written.unwrap().join().unwrap().unwrap();
    });
    assert!(slot.exists());
}
