use super::*;
use crate::ordinary::tests::Fixture;
use std::fs;

/// A list that names the folder `name`.
fn list(name: &str) -> Counted {
    let mut counted = Counted::default();
    counted.destinations.push(name.into());
    counted
}

/// The list kept for `target`, or a word for what stands in its place.
fn kept(store: &Results, root: &Path, target: &str) -> Result<Counted, &'static str> {
    match store.counted(root, target) {
        Stored::Nothing => Err("nothing"),
        Stored::Kept(record) => record.counted().cloned().ok_or("unknown"),
        Stored::Unreadable => Err("unreadable"),
    }
}

#[test]
fn each_target_keeps_its_own_record() {
    let Fixture { root, store, .. } = &Fixture::new();
    let root = root.path();
    let keep = |target: &str, pass: &str, counted| {
        let ran = store.keep_counted((root, target), (pass, Some(counted)), || true);
        assert!(ran.expect("kept"), "the pass is stored");
    };
    assert_eq!(kept(store, root, "t"), Err("nothing"));
    keep("t", "one", Counted::default());
    assert_eq!(kept(store, root, "t"), Ok(Counted::default()));
    keep("u", "two", list("b"));
    keep("t", "three", list("c"));
    assert_eq!(kept(store, root, "t"), Ok(list("c")));
    assert_eq!(kept(store, root, "u"), Ok(list("b")));
    assert!(store.counts_for(root, "t", "three") && !store.counts_for(root, "t", "one"));
    assert!(!store.counts_for(root, "t", "thre"), "the whole name");
}

/// A version that keeps no record leaves a note of its pass, or its own file for all targets.
#[test]
fn a_pass_of_an_older_version_has_no_record() {
    let Fixture { root, store, .. } = &Fixture::new();
    let root = root.path();
    let note = store.note_path(root, "t");
    let write = |path: &Path, text: &str| super::super::write_ordinary(path, text.as_bytes());
    let of = |pass: &str| format!(r#"{{"note":{{"state":"fresh","why":""}},"parts":null{pass}}}"#);
    write(&note, &of("")).unwrap();
    assert_eq!(
        kept(store, root, "t"),
        Err("nothing"),
        "it never passed here"
    );
    let pass = r#","ignored_pass":{"origin":"one","part":"","count":0}"#;
    write(&note, &of(pass)).unwrap();
    assert_eq!(kept(store, root, "t"), Err("unreadable"));
    assert_eq!(kept(store, root, "u"), Err("nothing"));
    let keep = || store.keep_counted((root, "t"), ("two", Some(list("a"))), || ());
    keep().expect("kept");
    assert_eq!(kept(store, root, "t"), Ok(list("a")));
    std::thread::sleep(std::time::Duration::from_millis(10));
    write(&store.memo_path(root, OLDER), "{}").unwrap();
    assert_eq!(kept(store, root, "t"), Err("unreadable"));
    std::thread::sleep(std::time::Duration::from_millis(10));
    keep().expect("kept");
    assert_eq!(kept(store, root, "t"), Ok(list("a")), "looked up once");
}

/// A run can end between the two writes, so the record speaks for the pass before it is stored.
#[test]
fn the_record_is_there_before_its_pass() {
    let Fixture { root, store, .. } = &Fixture::new();
    let root = root.path();
    let seen = |pass, counted| {
        let publish = || kept(store, root, "t");
        let seen = store.keep_counted((root, "t"), (pass, counted), publish);
        seen.expect("kept")
    };
    assert_eq!(seen("one", Some(list("a"))), Ok(list("a")));
    assert_eq!(seen("two", None), Err("unknown"));
    assert!(
        !store.counts_for(root, "t", "two"),
        "the pass still gives it a list"
    );
    assert_eq!(
        seen("three", Some(Counted::default())),
        Ok(Counted::default())
    );
}

#[test]
fn a_damaged_record_is_not_a_missing_one() {
    let Fixture { root, store, .. } = &Fixture::new();
    let root = root.path();
    let path = store.counted_path(root, "t");
    let shape = sealed::seal(br#"{"pass":"one","counted":{"files":{},"later":1}}"#);
    for bytes in [&b""[..], b"torn", &shape] {
        let kept_one = store.keep_counted((root, "t"), ("one", Some(list("a"))), || ());
        kept_one.expect("kept");
        fs::write(&path, bytes).unwrap();
        assert_eq!(kept(store, root, "t"), Err("unreadable"));
        store.refresh_counted((root, "t"), None, None);
        assert_eq!(kept(store, root, "t"), Err("unknown"));
        assert!(!store.counts_for(root, "t", "one"));
    }
}

/// A selection that read a record before a run stored another one leaves that one alone.
#[test]
fn new_revisions_replace_only_the_record_they_were_read_from() {
    let Fixture { root, store, .. } = &Fixture::new();
    let root = root.path();
    let keep = |pass: &str, counted| {
        let place = (root, "t");
        store
            .keep_counted(place, (pass, Some(counted)), || ())
            .expect("kept");
    };
    keep("one", list("a"));
    let Stored::Kept(was) = store.counted(root, "t") else {
        panic!("kept");
    };
    store.refresh_counted((root, "t"), Some(&was), Some(list("a now")));
    assert_eq!(kept(store, root, "t"), Ok(list("a now")));
    assert!(store.counts_for(root, "t", "one"), "still that pass");
    keep("two", list("b"));
    store.refresh_counted((root, "t"), Some(&was), Some(list("a later")));
    assert_eq!(kept(store, root, "t"), Ok(list("b")));
}

/// A list that is too long to read again is never written, and the record says so. The records of
/// the other targets stay as they are.
#[test]
fn a_list_past_the_size_limit_is_unknown() {
    let Fixture { root, store, .. } = &Fixture::new();
    let root = root.path();
    let beside = store.keep_counted((root, "u"), ("two", Some(list("b"))), || ());
    beside.expect("kept");
    let long = list(&"x".repeat(MAX_ENTRY));
    let stored = store.keep_counted((root, "t"), ("one", Some(long)), || true);
    assert!(stored.expect("the pass is stored"));
    assert_eq!(kept(store, root, "t"), Err("unknown"));
    assert!(
        store.counts_for(root, "t", "one"),
        "no look makes it shorter"
    );
    assert_eq!(kept(store, root, "u"), Ok(list("b")));
}

/// On a disk that takes no new file, the pass is not stored, and the older record says nothing.
#[cfg(unix)]
#[test]
fn a_record_that_cannot_be_written_stores_no_pass() {
    use std::os::unix::fs::PermissionsExt;
    let Fixture { root, store, .. } = &Fixture::new();
    let root = root.path();
    let keep = |pass: &str| store.keep_counted((root, "t"), (pass, Some(list(pass))), || ());
    keep("one").expect("kept");
    let mode = |mode| fs::set_permissions(&store.folder, fs::Permissions::from_mode(mode)).unwrap();
    mode(0o500);
    let refused = keep("two");
    mode(0o700);
    refused.expect_err("no pass is stored");
    assert_eq!(kept(store, root, "t"), Err("unreadable"));
}
