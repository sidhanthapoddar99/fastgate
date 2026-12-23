//! The newest columns of a target's row, in a store that an older build shares.

use super::*;
use crate::commands::Waits;
use crate::store::WAITS_SCHEMA;

/// The steps of the build before the waits.
const BEFORE: &[crate::store::Migration] = MIGRATIONS.split_at(WAITS_SCHEMA as usize - 1).0;

/// The waits of each command's target, the newest command first, as this build reads them.
fn waits(dir: &Path) -> Vec<(String, Waits)> {
    let reader = Reader::open(&dir.join("store.sqlite"), MIGRATIONS).expect("reader");
    let read = read(&reader, NOW, (Listing::all(5), 5))
        .expect("read")
        .expect("kept");
    let commands = read.commands.into_iter();
    commands.map(|c| (c.id, c.targets[0].waits)).collect()
}

fn ran(id: &str, at: i64, waits: Waits) -> Command {
    let mut c = command(id, at);
    c.targets = vec![TargetCost {
        waits,
        ..cost("api", Ok(1))
    }];
    c
}

#[test]
fn an_older_build_reads_and_writes_the_store_and_what_it_does_not_know_stays_unknown() {
    let dir = tempfile::tempdir().expect("temp");
    let path = dir.path().join("store.sqlite");
    let known = Waits {
        others: Some(Duration::from_millis(7)),
        broker: Some(Duration::ZERO),
    };
    let old = || Store::open_at(&path, BEFORE).expect("the build before");
    keep(&mut old(), &ran("old", NOON, known));
    let unknown = |id: &str| (id.to_owned(), Waits::default());
    assert_eq!(waits(dir.path()), [unknown("old")], "read without a change");

    keep(&mut open(dir.path()), &ran("ours", NOON + 1, known));
    keep(&mut old(), &ran("theirs", NOON + 2, known));
    let all = [
        unknown("theirs"),
        ("ours".to_owned(), known),
        unknown("old"),
    ];
    assert_eq!(waits(dir.path()), all);
    let reader = Reader::open(&path, BEFORE).expect("the build before reads");
    let read = read(&reader, NOW, (Listing::all(5), 5))
        .expect("read")
        .expect("kept");
    assert_eq!(read.commands.len(), 3);
}
