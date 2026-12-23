//! The newest columns of a target's row, in a store that an older build shares.

use super::*;
use crate::commands::{Waits, WhyRan};
use crate::store::{WAITS_SCHEMA, WHY_RAN_SCHEMA};

/// What the newest columns hold.
type Newest = (Waits, Option<WhyRan>);

/// Those of each command's target, the newest command first, as this build reads them.
fn newest(dir: &Path) -> Vec<(String, Newest)> {
    let reader = Reader::open(&dir.join("store.sqlite"), MIGRATIONS).expect("reader");
    let read = read(&reader, NOW, (Listing::all(5), 5))
        .expect("read")
        .expect("kept");
    let commands = read.commands.into_iter();
    let newest = |t: &TargetCost| (t.waits, t.why_ran.clone());
    commands.map(|c| (c.id, newest(&c.targets[0]))).collect()
}

fn ran(id: &str, at: i64, (waits, why_ran): Newest) -> Command {
    let mut c = command(id, at);
    c.targets = vec![TargetCost {
        waits,
        why_ran,
        ..cost("api", Ok(1))
    }];
    c
}

#[test]
fn an_older_build_reads_and_writes_the_store_and_what_it_does_not_know_stays_unknown() {
    let known = Waits {
        others: Some(Duration::from_millis(7)),
        broker: Some(Duration::ZERO),
    };
    let why = WhyRan {
        why: WhyRan::CHANGED.into(),
        changed: vec!["environment".into(), "files".into()],
        name: Some("PATH".into()),
    };
    let ours = (known, Some(why));
    // What the build before each step still keeps.
    let before = [
        (WAITS_SCHEMA, (Waits::default(), None)),
        (WHY_RAN_SCHEMA, (known, None)),
    ];
    for (step, theirs) in before {
        let steps = MIGRATIONS.split_at(step as usize - 1).0;
        let dir = tempfile::tempdir().expect("temp");
        let path = dir.path().join("store.sqlite");
        let old = || Store::open_at(&path, steps).expect("the build before");
        let named = |id: &str, newest: &Newest| (id.to_owned(), newest.clone());
        keep(&mut old(), &ran("old", NOON, ours.clone()));
        let all = [named("old", &theirs)];
        assert_eq!(newest(dir.path()), all, "read without a change");

        keep(&mut open(dir.path()), &ran("ours", NOON + 1, ours.clone()));
        keep(&mut old(), &ran("theirs", NOON + 2, ours.clone()));
        let all = [
            named("theirs", &theirs),
            named("ours", &ours),
            named("old", &theirs),
        ];
        assert_eq!(newest(dir.path()), all, "before step {step}");
        let reader = Reader::open(&path, steps).expect("the build before reads");
        let read = read(&reader, NOW, (Listing::all(5), 5))
            .expect("read")
            .expect("kept");
        assert_eq!(read.commands.len(), 3);
    }
}

#[test]
fn a_reason_with_no_names_comes_back_with_none() {
    let dir = tempfile::tempdir().expect("temp");
    let ours = (Waits::default(), Some(WhyRan::new(WhyRan::CHOSEN)));
    keep(&mut open(dir.path()), &ran("ours", NOON, ours.clone()));
    assert_eq!(newest(dir.path()), [("ours".to_owned(), ours)]);
}
