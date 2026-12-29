//! The newest commands of one project, and the last one of each checkout.

use super::{MIGRATIONS, NOON, NOW, command, cost, keep, open};
use crate::Reader;
use crate::commands::{Command, Listing, newest, newest_of_checkouts};
use crate::store::{SUMMARIES_SCHEMA, Store};
use std::path::Path;

fn reader(dir: &Path) -> Reader {
    Reader::open(&dir.join("store.sqlite"), MIGRATIONS).expect("reader")
}

fn at(id: &str, (project, worktree): (&str, &str), started_ms: i64) -> Command {
    Command {
        project: project.into(),
        worktree: worktree.into(),
        targets: vec![cost("api", Ok(7))],
        ..command(id, started_ms)
    }
}

fn ids(found: Option<Vec<Command>>) -> Vec<String> {
    let found = found.expect("a store that keeps commands");
    found.into_iter().map(|c| c.id).collect()
}

#[test]
fn each_checkout_gives_its_last_command_whole_and_a_project_its_own() {
    let dir = tempfile::tempdir().expect("temp");
    let mut store = open(dir.path());
    let day = 86_400_000;
    for one in [
        at("old", ("p", "/a"), NOON),
        at("last-a", ("p", "/a"), NOON + 3),
        at("last-b", ("p", "/b"), NOON + 2),
        at("tie-1", ("q", "/c"), NOON + 1),
        at("tie-2", ("q", "/c"), NOON + 1),
        at("hidden", ("r", "/d"), NOON + 9),
        // A clock that was ahead wrote it.
        at("ahead", ("p", "/b"), NOON + 5 * day),
    ] {
        keep(&mut store, &one);
    }
    let reader = reader(dir.path());
    let read = newest_of_checkouts(&reader, NOW, &["r".to_owned()]).expect("read");
    let whole = read.as_ref().expect("kept");
    assert!(whole.iter().all(|c| c.targets.len() == 1), "{whole:?}");
    assert_eq!(ids(read), ["last-a", "last-b", "tie-2"]);
    let of = |project, limit| {
        let listing = Listing {
            project: Some(project),
            without: &[],
            limit,
        };
        ids(newest(&reader, NOW, listing).expect("read"))
    };
    assert_eq!(of("p", 2), ["last-a", "last-b"]);
    assert_eq!(of("q", 9), ["tie-2", "tie-1"]);
    assert!(of("nobody", 9).is_empty());
}

#[test]
fn a_store_without_a_command_or_without_the_index_answers_too() {
    let dir = tempfile::tempdir().expect("temp");
    drop(open(dir.path()));
    let none = newest_of_checkouts(&reader(dir.path()), NOW, &[]).expect("read");
    assert_eq!(none, Some(Vec::new()));
    let dir = tempfile::tempdir().expect("temp");
    let steps = MIGRATIONS.split_at(SUMMARIES_SCHEMA as usize - 2).0;
    let path = dir.path().join("store.sqlite");
    drop(Store::open_at(&path, steps).expect("an older build's store"));
    let older = newest_of_checkouts(&reader(dir.path()), NOW, &[]).expect("read");
    assert_eq!(older, None);
}
