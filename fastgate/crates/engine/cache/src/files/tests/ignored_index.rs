//! The index of the ignored files that count: a look writes it when a row differs from what it
//! found, and keeps the rows of files it did not visit.

use super::ignored::{ignoring, of};
use super::*;
use crate::files::ignored::Wanted;
use crate::globs::tests::globs;
use std::collections::BTreeMap;

/// A look whose reads name the text files of `folder`.
fn reading(folder: &str) -> Wanted {
    Wanted {
        reads: globs(&[&format!("{folder}/*.txt")]),
        ..Wanted::default()
    }
}

/// The rows the index of `wanted` keeps, each with the digest it holds.
fn rows(files: &Files, wanted: &Wanted) -> BTreeMap<String, Option<[u8; 32]>> {
    let index = files.ignored_index(wanted);
    let kept = store::read(&index, files.root()).expect("an index");
    let rows = kept
        .table
        .rows()
        .map(|(path, seen)| (path.to_owned(), seen.map(|s| s.digest)));
    rows.collect()
}

fn digest(text: &str) -> Option<[u8; 32]> {
    use sha2::{Digest, Sha256};
    Some(Sha256::digest(text).into())
}

/// One changed file is written to the index, so the next look reads it no more.
#[test]
fn a_look_that_finds_one_changed_file_writes_the_index() {
    let fixture = ignoring("/out/\n");
    fixture.write("out/a/one.txt", "first");
    fixture.write("out/a/two.txt", "two");
    later();
    let wanted = reading("out/a");
    of(&fixture.look(), &wanted).expect("read");
    fixture.write("out/a/one.txt", "again");
    let files = fixture.look();
    of(&files, &wanted).expect("read");
    let rows = rows(&files, &wanted);
    assert_eq!(
        rows.get("out/a/one.txt"),
        Some(&digest("again")),
        "{rows:?}"
    );
    assert_eq!(rows.get("out/a/two.txt"), Some(&digest("two")), "{rows:?}");
}

/// Two looks over different folders, one after the other: neither throws the other's rows away,
/// so neither reads the other's files again.
#[test]
fn a_look_over_other_folders_keeps_the_rows_it_did_not_visit() {
    let fixture = ignoring("/out/\n");
    fixture.write("out/a/one.txt", "a");
    fixture.write("out/b/one.txt", "b");
    later();
    let (a, b) = (reading("out/a"), reading("out/b"));
    let files = fixture.look();
    of(&files, &a).expect("read");
    of(&files, &b).expect("read");
    let rows = rows(&files, &a);
    assert_eq!(rows.get("out/a/one.txt"), Some(&digest("a")), "{rows:?}");
    assert_eq!(rows.get("out/b/one.txt"), Some(&digest("b")), "{rows:?}");
}

/// A file gone from a folder the look listed takes its row with it; a row in a folder the look
/// did not list stays.
#[test]
fn a_gone_file_loses_its_row_and_a_row_out_of_the_looks_cover_stays() {
    let fixture = ignoring("/out/\n");
    fixture.write("out/a/one.txt", "a");
    fixture.write("out/a/two.txt", "two");
    fixture.write("out/b/one.txt", "b");
    later();
    let (a, b) = (reading("out/a"), reading("out/b"));
    let files = fixture.look();
    of(&files, &a).expect("read");
    of(&files, &b).expect("read");
    fs::remove_file(fixture.root.join("out/a/two.txt")).expect("removed");
    of(&files, &a).expect("read");
    let rows = rows(&files, &a);
    assert!(!rows.contains_key("out/a/two.txt"), "{rows:?}");
    assert!(rows.contains_key("out/b/one.txt"), "{rows:?}");
}

/// A look over one folder leaves the other folder's rows unvisited and drops only the row of the
/// file gone from its own folder.
#[test]
fn a_look_that_leaves_rows_unvisited_drops_only_the_gone_one() {
    let fixture = ignoring("/out/\n");
    fixture.write("out/a/one.txt", "a");
    fixture.write("out/b/one.txt", "b");
    fixture.write("out/b/two.txt", "two");
    later();
    let (a, b) = (reading("out/a"), reading("out/b"));
    let files = fixture.look();
    of(&files, &a).expect("read");
    of(&files, &b).expect("read");
    fs::remove_file(fixture.root.join("out/b/two.txt")).expect("removed");
    of(&files, &b).expect("read");
    let rows = rows(&files, &b);
    assert_eq!(rows.get("out/a/one.txt"), Some(&digest("a")), "{rows:?}");
    assert_eq!(rows.get("out/b/one.txt"), Some(&digest("b")), "{rows:?}");
    assert!(!rows.contains_key("out/b/two.txt"), "{rows:?}");
}

/// A build can leave a large profile with small launchers, one of them a link.
/// Changing the linked file does not change the link's own size or time.
#[cfg(unix)]
#[test]
fn large_profile_programs_hash_only_changed_bytes_and_link_targets() {
    use super::ignored::all;
    use std::sync::atomic::Ordering;
    let fixture = ignoring("/build/\n");
    fixture.write("build/.rustc_info.json", "{}");
    let target = "build/debug/deps/tool";
    let program = "build/debug/worker.wasm";
    fixture.write(target, "old");
    fixture.write(program, "one");
    link(
        fixture.root.join(target),
        fixture.root.join("build/debug/engine.wasm"),
    );
    let profile = fixture.root.join("build/debug");
    let large = fastgate_base::ignored::READ_BYTES + 1;
    File::create(profile.join("big.wasm"))
        .unwrap()
        .set_len(large)
        .unwrap();
    for n in 0..50_001 {
        File::create(profile.join(format!("{n}.log"))).unwrap();
    }
    later();
    let files = fixture.look();
    let sample = || {
        HASHED.with(|bytes| bytes.store(0, Ordering::Relaxed));
        let state = of(&files, &all()).unwrap().files();
        (state, HASHED.with(|bytes| bytes.load(Ordering::Relaxed)))
    };
    let (key, cold) = sample();
    let (same, warm) = sample();
    assert_eq!(key, same);
    fixture.swap(target, "new");
    let (linked, destination) = sample();
    assert_ne!(key, linked, "the linked program changed");
    fixture.swap(program, "two");
    let (direct, executable) = sample();
    assert_ne!(linked, direct, "the regular program changed");
    assert_eq!((cold, warm, destination, executable), (large + 6, 0, 3, 3));
}

/// Windows creation time cannot prove a program unchanged across an
/// in-place restore. Exercise that policy with the real walk on every host.
#[test]
fn without_change_time_a_newly_admitted_program_or_link_stays_fresh() {
    use super::ignored::all;
    let fixture = ignoring("/build/\n");
    fixture.write("build/.rustc_info.json", "{}");
    fixture.write("build/debug/deps/tool", "engine");
    let profile = fixture.root.join("build/debug");
    let engine = profile.join("engine.wasm");
    let check = || {
        let files = fixture.look();
        let entries = files.ignored_entries(until()).unwrap();
        files.ignored_with_change_time(&entries, &all(), until(), (None, &Arc::default()), false)
    };
    fs::write(&engine, "program").unwrap();
    check().expect("an ordinary profile keeps its previous eligibility");
    for n in 0..50_001 {
        File::create(profile.join(format!("{n}.log"))).unwrap();
    }
    let refused = || {
        let reason = check().err().expect("no reliable program revision").0;
        assert!(
            reason.contains("Windows") && reason.contains("change time"),
            "{reason}"
        );
    };
    File::create(&engine)
        .unwrap()
        .set_len(fastgate_base::ignored::READ_BYTES + 1)
        .unwrap();
    refused();
    fs::remove_file(&engine).unwrap();
    link(profile.join("deps/tool"), engine.clone());
    refused();
    fs::remove_file(engine).unwrap();
    check().expect("discarded noise alone is not a program");
}
