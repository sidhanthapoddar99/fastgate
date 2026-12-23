use super::*;
use fastgate_analytics::store::MIGRATIONS;
use std::path::Path;

/// Keeps a run of `project` in `worktree`.
fn ran(home: &Path, project: &str, worktree: &str) {
    let path = fastgate_store::Area::Store.path(home);
    std::fs::create_dir_all(path.parent().expect("a folder")).expect("the store's folder");
    let mut store = fastgate_analytics::Store::open_at(&path, MIGRATIONS).expect("a store");
    store
        .batch(|tx| {
            tx.execute(
                "INSERT INTO command_run (id, project, started_ms, command, worktree, fastgate,
                   exit, whole_ns)
                 VALUES (?1, ?1, 1000, 'run', ?2, '0', 0, 4000000000)",
                (project, worktree),
            )?;
            Ok(())
        })
        .expect("a command");
}

fn projects(part: &Part<TemporaryProjects>) -> Vec<&str> {
    let read = part.read().unwrap_or_else(|| panic!("{:?}", part.why()));
    read.projects.iter().map(String::as_str).collect()
}

#[test]
fn a_view_learns_of_a_new_temporary_project_once_the_store_changed() {
    let dir = tempfile::tempdir().expect("temp");
    let root = dir.path().join("home");
    let home = Ok(root.clone());
    let mut reader = Reader::default();
    let start = Instant::now();
    let none = reader.get(&home, start, 1);
    assert!(matches!(none, Part::None { .. }), "{none:?}");
    drop(Home::fixture(root.clone()));
    ran(&root, "shop", "/work/shop");
    ran(&root, "trial", "/tmp/fastgate-no-such-trial");
    let at_once = reader.get(&home, start, 2);
    assert!(
        matches!(at_once, Part::None { .. }),
        "it looks now and then"
    );
    let later = start + LOOK;
    assert_eq!(projects(&reader.get(&home, later, 3)), ["trial"]);
    // The first reader of a store that nobody has open makes files beside it, which reads as a
    // change once. After that nothing changed, so the answer is the one before.
    let settled = later + LOOK;
    reader.get(&home, settled, 4);
    let same = reader.get(&home, settled + LOOK, 5);
    assert_eq!(same.read().map(|read| read.read_at_ms), Some(4));
    let old = reader.get(&home, settled + HOLDS, 6);
    assert_eq!(old.read().map(|read| read.read_at_ms), Some(6));
}

#[test]
fn a_home_that_can_not_be_found_leaves_it_unknown() {
    let home = Err("no home".to_owned());
    let part = Reader::default().get(&home, Instant::now(), 1);
    assert_eq!(part.why(), Some("no home"));
}
