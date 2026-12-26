use super::*;
use std::time::Duration;

fn later() -> Instant {
    Instant::now() + Duration::from_secs(60)
}

#[test]
fn the_folders_records_and_links_of_one_observation_share_one_budget() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("listed")).unwrap();
    fs::write(root.join("listed/a-long-entry-name"), "").unwrap();
    let full = |name: &str| root.join(name);
    // Room for one folder and one record, not also a link.
    let cost = |key: &str, bytes: usize| bytes + full(key).as_os_str().len() + 128;
    let room = cost("listed", "a-long-entry-name".len() + 64) + cost("record", 0);
    let seen = Observation::within(room);
    assert!(matches!(
        seen.folder(&full("listed"), later()),
        Some(Folder::Listed(_))
    ));
    // A record that is not there is kept too: its key costs.
    assert!(seen.record(&full("record"), || Ok::<_, ()>(None)).is_ok());
    assert_eq!(seen.budget.kept(), room);
    assert_eq!(
        seen.real(&full("listed")).unwrap(),
        Some(fastgate_base::path::canonical(full("listed")).unwrap())
    );
    assert_eq!(
        seen.budget.kept(),
        room,
        "a link past the budget is not kept"
    );
    assert_eq!(seen.reals.len(), 0);
}

#[test]
fn a_link_is_followed_once_for_every_walk_of_the_observation() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("real")).unwrap();
    fastgate_base::fs::link::symlink(&root.join("real"), &root.join("link")).unwrap();
    let seen = Observation::default();
    let first = seen.real(&root.join("link")).unwrap();
    crate::test_temp::remove_folder_link(&root.join("link"));
    // The same moment gives the same answer, without asking the system again.
    assert_eq!(seen.real(&root.join("link")).unwrap(), first);
    assert_eq!(
        first,
        Some(fastgate_base::path::canonical(root.join("real")).unwrap())
    );
}

#[test]
fn an_entry_that_could_not_be_looked_at_is_looked_at_again() {
    let dir = tempfile::tempdir().unwrap();
    let entry = Found {
        name: "late".into(),
        kind: EntryKind::File,
        meta: OnceLock::new(),
    };
    assert!(entry.meta(dir.path()).is_none());
    fs::write(dir.path().join("late"), "1234").unwrap();
    assert_eq!(entry.meta(dir.path()).map(|meta| meta.size), Some(4));
}
