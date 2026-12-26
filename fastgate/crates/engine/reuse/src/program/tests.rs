use super::{DataReads, Facts, Files, Hash, files, folder, storable};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

fn digest_of(bytes: &[u8]) -> Hash {
    Sha256::digest(bytes).into()
}

fn sha(path: &Path) -> Option<Hash> {
    fs::read(path).ok().map(|bytes| digest_of(&bytes))
}

#[test]
fn every_fact_is_in_the_key() {
    let base = Facts {
        program: [1; 32],
        loads: vec![("liba.so".into(), [2; 32])],
        folder: [3; 32],
        named: vec![("data.txt".into(), Some([4; 32]))],
        reads: [5; 32],
        definition: vec!["a".into(), "b".into()],
    };
    let mut others = vec![
        Facts {
            program: [9; 32],
            ..base.clone()
        },
        Facts {
            loads: vec![("liba.so".into(), [9; 32])],
            ..base.clone()
        },
        Facts {
            folder: [9; 32],
            ..base.clone()
        },
        Facts {
            named: vec![("data.txt".into(), None)],
            ..base.clone()
        },
        Facts {
            reads: [9; 32],
            ..base.clone()
        },
        Facts {
            definition: vec!["a".into(), "c".into()],
            ..base.clone()
        },
    ];
    let key = base.key();
    for other in others.drain(..) {
        assert_ne!(other.key(), key);
    }
}

#[test]
fn the_order_a_language_finds_libraries_and_names_in_is_no_fact() {
    let a = Facts {
        loads: vec![("a.so".into(), [1; 32]), ("b.so".into(), [2; 32])],
        named: vec![("x".into(), Some([3; 32])), ("y".into(), None)],
        ..Facts::default()
    };
    let b = Facts {
        loads: vec![("b.so".into(), [2; 32]), ("a.so".into(), [1; 32])],
        named: vec![("y".into(), None), ("x".into(), Some([3; 32]))],
        ..Facts::default()
    };
    assert_eq!(a.key(), b.key());
}

#[test]
fn only_a_first_pass_under_a_key_that_held_while_it_ran_is_stored() {
    let before = Facts {
        program: [1; 32],
        ..Facts::default()
    };
    let changed = Facts {
        program: [2; 32],
        ..Facts::default()
    };
    assert!(storable(true, true, &before, &before));
    assert!(!storable(false, true, &before, &before));
    assert!(!storable(true, false, &before, &before));
    assert!(!storable(true, true, &before, &changed));
}

#[test]
fn a_working_folder_counts_what_its_links_lead_to_but_what_it_skips() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let outside = tempfile::tempdir().unwrap();
    fs::write(root.join("keep.txt"), "one").unwrap();
    fs::write(root.join("skip.bin"), "ignored").unwrap();
    fs::write(outside.path().join("linked.txt"), "v1").unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(outside.path().join("linked.txt"), root.join("link.txt"))
            .unwrap();
        std::os::unix::fs::symlink("/no/such/file", root.join("dangling")).unwrap();
    }
    let skip = |p: &str| p == "skip.bin";
    let first = folder(root, &skip, &sha).unwrap();
    fs::write(root.join("skip.bin"), "changed").unwrap();
    assert_eq!(folder(root, &skip, &sha).unwrap(), first);
    #[cfg(unix)]
    {
        fs::write(outside.path().join("linked.txt"), "v2").unwrap();
        assert_ne!(folder(root, &skip, &sha).unwrap(), first);
    }
}

#[test]
fn a_key_names_the_parts_that_changed() {
    let a = Facts {
        program: [1; 32],
        reads: [2; 32],
        ..Facts::default()
    };
    let b = Facts {
        program: [9; 32],
        reads: [8; 32],
        ..Facts::default()
    };
    assert_eq!(
        b.changed_from(&a),
        vec!["its program", "the data files it counts"]
    );
}

#[test]
fn a_folder_s_files_say_which_came_went_or_changed() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("keep.txt"), "one").unwrap();
    fs::write(root.join("edit.txt"), "v1").unwrap();
    fs::write(root.join("gone.txt"), "bye").unwrap();
    let before = files(root, &|_| false, &sha).unwrap();
    fs::write(root.join("edit.txt"), "v2").unwrap();
    fs::remove_file(root.join("gone.txt")).unwrap();
    fs::write(root.join("new.txt"), "hi").unwrap();
    let after = files(root, &|_| false, &sha).unwrap();
    assert_eq!(
        after.changed_from(&before),
        vec!["edit.txt", "gone.txt", "new.txt"]
    );
}

#[test]
fn data_reads_excludes_built_files_and_applies_data_readers_union() {
    let mut counted = BTreeMap::from([
        ("src/a.c".into(), digest_of(b"c1")),
        ("include/unused.h".into(), digest_of(b"h1")),
        ("data/common.txt".into(), digest_of(b"common1")),
        ("data/fx/a.txt".into(), digest_of(b"fx_a1")),
        ("data/fx/ab.txt".into(), digest_of(b"fx_ab1")),
        ("docs/note.md".into(), digest_of(b"doc1")),
    ]);
    let built = BTreeSet::from(["src/a.c".to_owned()]);
    let readers = vec![
        ("docs/**".into(), vec![]),
        ("data/fx/**".into(), vec!["t_a".into()]),
        ("data/fx/ab.txt".into(), vec!["t_b".into()]),
    ];

    let before = DataReads::build(&counted, &built, &readers).unwrap();
    let (da, db, dc) = (
        before.digest_for("t_a"),
        before.digest_for("t_b"),
        before.digest_for("t_c"),
    );

    // Editing a build-read file leaves every test's data-reads digest unchanged.
    counted.insert("src/a.c".into(), digest_of(b"c2"));
    let after = DataReads::build(&counted, &built, &readers).unwrap();
    assert_eq!(after.digest_for("t_a"), da);
    assert_eq!(after.digest_for("t_b"), db);
    assert_eq!(after.digest_for("t_c"), dc);

    // Editing a file promised to `[]` changes no test's reads digest.
    counted.insert("docs/note.md".into(), digest_of(b"doc2"));
    let after = DataReads::build(&counted, &built, &readers).unwrap();
    assert_eq!(after.digest_for("t_a"), da);
    assert_eq!(after.digest_for("t_b"), db);
    assert_eq!(after.digest_for("t_c"), dc);

    // Editing a file matching two globs changes both named tests (union) and not t_c.
    counted.insert("data/fx/ab.txt".into(), digest_of(b"fx_ab2"));
    let after = DataReads::build(&counted, &built, &readers).unwrap();
    assert_ne!(after.digest_for("t_a"), da);
    assert_ne!(after.digest_for("t_b"), db);
    assert_eq!(after.digest_for("t_c"), dc);

    // Editing an unbuilt file matching no glob (like an unincluded header) changes ALL tests.
    let (da2, db2, dc2) = (
        after.digest_for("t_a"),
        after.digest_for("t_b"),
        after.digest_for("t_c"),
    );
    counted.insert("include/unused.h".into(), digest_of(b"h2"));
    let after2 = DataReads::build(&counted, &built, &readers).unwrap();
    assert_ne!(after2.digest_for("t_a"), da2);
    assert_ne!(after2.digest_for("t_b"), db2);
    assert_ne!(after2.digest_for("t_c"), dc2);

    // Diffing `files_for` names the exact file that changed.
    let diff = after2
        .files_for("t_c")
        .changed_from(&after.files_for("t_c"));
    assert_eq!(diff, vec!["include/unused.h"]);
}

#[test]
fn empty_data_readers_is_identical_to_omitted_and_files_from_sorted_orders() {
    let counted = BTreeMap::from([
        ("a.txt".into(), digest_of(b"1")),
        ("b.txt".into(), digest_of(b"2")),
    ]);
    let built = BTreeSet::new();
    let empty = DataReads::build(&counted, &built, &[]).unwrap();
    assert_eq!(
        empty.digest_for("t_a"),
        Files::from_sorted(vec![
            ("b.txt".into(), digest_of(b"2")),
            ("a.txt".into(), digest_of(b"1")),
        ])
        .digest()
    );
}

#[test]
fn data_reads_first_change_ignores_build_read_edits_and_catches_data_or_shape_changes() {
    let before = BTreeMap::from([
        ("src/a.c".into(), digest_of(b"c1")),
        ("data/common.txt".into(), digest_of(b"cm1")),
        ("data/a.txt".into(), digest_of(b"fa1")),
        ("docs/note.md".into(), digest_of(b"doc1")),
    ]);
    let built = BTreeSet::from(["src/a.c".to_owned()]);
    let readers = vec![
        ("data/a.txt".to_owned(), vec!["t_a".to_owned()]),
        ("docs/**".to_owned(), vec![]),
    ];
    let reads = DataReads::build(&before, &built, &readers).unwrap();
    let none = BTreeSet::new();

    // Editing a file that only the build read is allowed while tests run.
    let mut after = before.clone();
    after.insert("src/a.c".into(), digest_of(b"c2"));
    assert_eq!(reads.first_change(&before, &after, &none), None);

    // Editing a file promised to `[]` is ignored as well.
    let mut after = before.clone();
    after.insert("docs/note.md".into(), digest_of(b"doc2"));
    assert_eq!(reads.first_change(&before, &after, &none), None);

    // Moving a build-read file (same content put back) is still ignored.
    let moved_src = BTreeSet::from(["src/a.c".to_owned()]);
    assert_eq!(reads.first_change(&before, &before, &moved_src), None);

    // Editing a common data file is caught.
    let mut after = before.clone();
    after.insert("data/common.txt".into(), digest_of(b"cm2"));
    assert_eq!(
        reads.first_change(&before, &after, &none),
        Some("data/common.txt".to_owned())
    );

    // Editing a per-test data file is caught.
    let mut after = before.clone();
    after.insert("data/a.txt".into(), digest_of(b"fa2"));
    assert_eq!(
        reads.first_change(&before, &after, &none),
        Some("data/a.txt".to_owned())
    );

    // Mutating and restoring a data file (same final bytes, moved during run) is caught.
    let moved_data = BTreeSet::from(["data/common.txt".to_owned()]);
    assert_eq!(
        reads.first_change(&before, &before, &moved_data),
        Some("data/common.txt".to_owned())
    );

    // A brand-new counted file or a deleted counted file is always caught, even a build-read one.
    let mut with_new = before.clone();
    with_new.insert("data/extra.txt".into(), digest_of(b"new"));
    assert_eq!(
        reads.first_change(&before, &with_new, &none),
        Some("data/extra.txt".to_owned())
    );
    let mut with_removed = before.clone();
    with_removed.remove("src/a.c");
    assert_eq!(
        reads.first_change(&before, &with_removed, &none),
        Some("src/a.c".to_owned())
    );
}

#[test]
fn data_reads_with_extra_counts_generated_outputs_for_every_test_without_affecting_first_change() {
    let counted = BTreeMap::from([
        ("a.function".into(), digest_of(b"fn1")),
        ("notes/a.txt".into(), digest_of(b"na1")),
    ]);
    let built = BTreeSet::from(["a.function".to_owned()]);
    let readers = vec![("notes/a.txt".to_owned(), vec!["t_a".to_owned()])];
    let base = DataReads::build(&counted, &built, &readers).unwrap();
    let with_v1 = base
        .clone()
        .with_extra(vec![("<build>/gen/a.datax".into(), digest_of(b"d1"))]);
    let with_v2 = base
        .clone()
        .with_extra(vec![("<build>/gen/a.datax".into(), digest_of(b"d2"))]);
    assert_ne!(with_v1.digest_for("t_a"), base.digest_for("t_a"));
    assert_ne!(with_v1.digest_for("t_b"), base.digest_for("t_b"));
    assert_ne!(with_v1.digest_for("t_a"), with_v2.digest_for("t_a"));
    assert_ne!(with_v1.digest_for("t_b"), with_v2.digest_for("t_b"));
    // `first_change` only inspects checkout files, so extra build-folder entries never false-trigger.
    assert_eq!(
        with_v1.first_change(&counted, &counted, &BTreeSet::new()),
        None
    );
}
