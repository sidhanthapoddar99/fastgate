use super::*;
use crate::ordinary::{KeyedRun, VerdictScope, tests::Fixture};
use std::fs;

/// A list that names the folder `name`.
fn list(name: &str) -> Counted {
    let mut counted = Counted::default();
    counted.destinations.push(name.into());
    counted
}

/// The pass that the run `origin` stored.
fn pass(origin: &str) -> Baseline {
    let pass = serde_json::json!({"origin": origin, "part": "", "count": 0});
    serde_json::from_value(pass).expect("a pass")
}

fn record(origin: &str, counted: Option<Counted>) -> Record {
    Record::new(Some(pass(origin)), counted, BTreeSet::new())
}

/// Leaves the note of a run of `target` whose last pass is `origin`'s.
fn note(store: &Results, root: &Path, target: &str, origin: Option<&str>) {
    let mut note = serde_json::json!({"note": {"state": "fresh", "why": ""}, "parts": null});
    if let Some(origin) = origin {
        note["ignored_pass"] = serde_json::to_value(pass(origin)).expect("a pass");
    }
    let path = store.note_path(root, target);
    super::super::write_ordinary(&path, note.to_string().as_bytes()).expect("a note");
}

fn keep(store: &Results, root: &Path, target: &str, record: &Record) {
    let kept = store.keep_counted((root, target), record, || Some(()));
    kept.expect("kept").expect("the pass is stored");
}

/// The list kept for `target`, or a word for what stands in its place.
fn kept(store: &Results, root: &Path, target: &str) -> Result<Counted, &'static str> {
    let record = store.counted(root, target).ok_or("nothing")?;
    record.counted.ok_or("unknown")
}

fn speaks_for(store: &Results, root: &Path, target: &str, origin: &str) -> bool {
    let record = store.counted(root, target);
    record.is_some_and(|record| record.speaks_for(Some(&pass(origin))))
}

#[test]
fn each_target_keeps_its_own_record() {
    let Fixture { root, store, .. } = &Fixture::new();
    let root = root.path();
    assert_eq!(kept(store, root, "t"), Err("nothing"));
    keep(store, root, "t", &record("one", Some(Counted::default())));
    assert_eq!(
        kept(store, root, "t"),
        Ok(Counted::default()),
        "before the first note"
    );
    keep(store, root, "u", &record("two", Some(list("b"))));
    keep(store, root, "t", &record("three", Some(list("c"))));
    assert_eq!(kept(store, root, "t"), Ok(list("c")));
    assert_eq!(kept(store, root, "u"), Ok(list("b")));
    assert!(speaks_for(store, root, "t", "three") && !speaks_for(store, root, "t", "one"));
}

/// A version that keeps no record leaves a note of its pass.
#[test]
fn a_record_speaks_only_for_the_pass_that_the_note_names() {
    let Fixture { root, store, .. } = &Fixture::new();
    let root = root.path();
    note(store, root, "t", None);
    let never = kept(store, root, "t");
    assert_eq!(never, Err("nothing"), "it never passed here");
    note(store, root, "t", Some("one"));
    assert_eq!(kept(store, root, "t"), Err("unknown"));
    assert_eq!(kept(store, root, "u"), Err("nothing"));
    let mut two = record("two", Some(list("a")));
    two.opened.insert("a".into());
    keep(store, root, "t", &two);
    assert_eq!(kept(store, root, "t"), Ok(list("a")), "named at once");
    note(store, root, "t", Some("three"));
    assert_eq!(kept(store, root, "t"), Err("unknown"));
    let opened = store.counted(root, "t").expect("a record").opened;
    assert_eq!(opened, two.opened, "a hint for the next fresh run");
    assert!(!speaks_for(store, root, "t", "two") && !speaks_for(store, root, "t", "three"));
}

/// A run can end between the writes, and its pass can fail to be stored. The record is there
/// first, and it speaks for no pass until then.
#[test]
fn a_record_whose_pass_was_not_stored_speaks_for_none() {
    let Fixture { root, store, .. } = &Fixture::new();
    let root = root.path();
    keep(store, root, "t", &record("one", Some(list("a"))));
    note(store, root, "t", Some("one"));
    let two = record("two", Some(list("b")));
    let seen = store.keep_counted((root, "t"), &two, || {
        assert!(matches!(read::<Record>(&store.counted_path(root, "t")),
            Stored::Kept(now) if now.pass == two.pass));
        None::<()>
    });
    assert_eq!(seen.expect("the record is kept"), None);
    assert_eq!(kept(store, root, "t"), Err("unknown"));
    keep(store, root, "t", &two);
    assert_eq!(kept(store, root, "t"), Ok(list("b")));
}

/// The first run in a checkout can end so too, before it left a note.
#[test]
fn a_first_pass_that_was_not_stored_leaves_nothing_to_trust() {
    let Fixture { root, store, .. } = &Fixture::new();
    let root = root.path();
    let one = record("one", Some(list("a")));
    let seen = store.keep_counted((root, "t"), &one, || None::<()>);
    assert_eq!(seen.expect("the record is kept"), None);
    assert_eq!(kept(store, root, "t"), Err("unknown"));
}

/// A run writes its note at its end, from what it saw at its start.
#[test]
fn a_late_note_leaves_the_name_of_a_newer_pass() {
    let Fixture { root, store, .. } = &Fixture::new();
    let root = root.path();
    keep(store, root, "t", &record("one", Some(list("a"))));
    keep(store, root, "t", &record("two", Some(list("b"))));
    let scope = VerdictScope {
        root,
        common_git_dir: root,
        project_prefix: "",
    };
    let key = store.verdict_key(scope, "t", KeyedRun::default());
    let late = VerdictNote {
        ignored_pass: Some(pass("one")),
        ..VerdictNote::default()
    };
    let written = store.keep_verdict_note(root, "t", Some(key), late);
    written.expect("a note");
    assert_eq!(kept(store, root, "t"), Ok(list("b")));
}

#[test]
fn a_damaged_record_is_not_a_missing_one() {
    let Fixture { root, store, .. } = &Fixture::new();
    let root = root.path();
    let path = store.counted_path(root, "t");
    let whole = |rest: &str| format!(r#"{{"pass":null,"opened":[],"stale":false{rest}}}"#);
    let shape =
        crate::ordinary::sealed::seal(whole(r#","counted":{"files":{},"later":1}"#).as_bytes());
    for bytes in [&b""[..], b"torn", &shape] {
        keep(store, root, "t", &record("one", Some(list("a"))));
        fs::write(&path, bytes).unwrap();
        assert_eq!(kept(store, root, "t"), Err("unknown"));
        assert!(!speaks_for(store, root, "t", "one"));
    }
}

/// A selection that read a record before a run stored another one leaves that one alone.
#[test]
fn what_a_look_found_goes_to_the_record_it_read() {
    let Fixture { root, store, .. } = &Fixture::new();
    let root = root.path();
    keep(store, root, "t", &record("one", Some(list("a"))));
    let was = store.counted(root, "t").expect("a record");
    store.refresh_counted((root, "t"), &was, (false, Some(list("a now"))));
    assert_eq!(kept(store, root, "t"), Ok(list("a now")));
    assert!(speaks_for(store, root, "t", "one"), "still that pass");
    store.refresh_counted((root, "t"), &was, (true, None));
    assert_eq!(kept(store, root, "t"), Ok(list("a now")));
    assert!(!speaks_for(store, root, "t", "one"), "made new by a pass");
    keep(store, root, "t", &record("two", Some(list("b"))));
    store.refresh_counted((root, "t"), &was, (true, Some(list("a later"))));
    assert_eq!(kept(store, root, "t"), Ok(list("b")));
    assert!(speaks_for(store, root, "t", "two"));
}

/// A list that is too long to read again is never written, and the record says so. The records of
/// the other targets stay as they are.
#[test]
fn a_list_past_the_size_limit_is_unknown() {
    let Fixture { root, store, .. } = &Fixture::new();
    let root = root.path();
    keep(store, root, "u", &record("two", Some(list("b"))));
    let long = list(&"x".repeat(MAX_ENTRY));
    keep(store, root, "t", &record("one", Some(long)));
    assert_eq!(kept(store, root, "t"), Err("unknown"));
    let same = speaks_for(store, root, "t", "one");
    assert!(same, "no look makes it shorter");
    keep(store, root, "t", &record("two", None));
    assert!(!speaks_for(store, root, "t", "two"), "a pass can make it");
    assert_eq!(kept(store, root, "u"), Ok(list("b")));
}

/// On a disk that takes no new file, the pass is not stored, and the older one keeps its record. A
/// pass that is reused there has none.
#[cfg(unix)]
#[test]
fn a_record_that_cannot_be_written_stores_no_pass() {
    use std::os::unix::fs::PermissionsExt;
    let Fixture { root, store, .. } = &Fixture::new();
    let root = root.path();
    keep(store, root, "t", &record("one", Some(list("one"))));
    note(store, root, "t", Some("one"));
    let mode = |mode| fs::set_permissions(&store.folder, fs::Permissions::from_mode(mode)).unwrap();
    mode(0o500);
    let two = record("two", Some(list("two")));
    let refused = store.keep_counted((root, "t"), &two, || -> Option<()> {
        panic!("no pass is stored")
    });
    mode(0o700);
    refused.expect_err("no record");
    assert_eq!(kept(store, root, "t"), Ok(list("one")));
    note(store, root, "t", Some("two"));
    assert_eq!(kept(store, root, "t"), Err("unknown"));
}
