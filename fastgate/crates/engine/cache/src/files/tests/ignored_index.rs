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
