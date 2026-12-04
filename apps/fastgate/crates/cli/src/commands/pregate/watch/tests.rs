use super::{QUIET, Watcher};
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

const STEP: Duration = Duration::from_millis(10);

fn fixture() -> tempfile::TempDir {
    let target = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target");
    fs::create_dir_all(&target).unwrap();
    tempfile::tempdir_in(target.canonicalize().unwrap()).unwrap()
}

fn tracked(paths: &[&str]) -> Vec<String> {
    paths.iter().map(|path| (*path).to_owned()).collect()
}

#[test]
fn an_atomic_save_arms_the_debounce_and_untracked_events_are_ignored() {
    let fixture = fixture();
    let path = fixture.path();
    fs::write(path.join("input"), "before").unwrap();
    let mut watcher = Watcher::new(path, tracked(&["input"])).unwrap();
    assert!(watcher.events.is_some());
    let now = Instant::now();
    fs::write(path.join("untracked"), "ignore").unwrap();
    assert!(watcher.ready(now).unwrap().is_none());
    assert!(watcher.ready(now + QUIET).unwrap().is_none());

    fs::write(path.join("save.tmp"), "after").unwrap();
    fs::rename(path.join("save.tmp"), path.join("input")).unwrap();
    let saved = now + QUIET + STEP;
    assert!(watcher.ready(saved).unwrap().is_none());
    assert!(watcher.ready(saved + QUIET - STEP).unwrap().is_none());
    let edits = watcher.ready(saved + QUIET).unwrap().unwrap();
    assert_eq!(edits.paths, ["input"]);
    watcher.acknowledge(&edits);
    assert!(!watcher.current(&edits, saved + QUIET + STEP).unwrap());
    assert!(watcher.ready(saved + QUIET + STEP).unwrap().is_none());
}

#[test]
fn a_second_edit_invalidates_a_running_batch_and_restarts_quiet_time() {
    let fixture = fixture();
    let path = fixture.path();
    fs::write(path.join("a"), "old a").unwrap();
    fs::write(path.join("b"), "old b").unwrap();
    let mut watcher = Watcher::new(path, tracked(&["a", "b"])).unwrap();
    let now = Instant::now();
    fs::write(path.join("a"), "new a").unwrap();
    assert!(watcher.ready(now).unwrap().is_none());
    let first = watcher.ready(now + QUIET).unwrap().unwrap();
    assert!(watcher.current(&first, now + QUIET).unwrap());

    let edited_again = now + QUIET + STEP;
    fs::write(path.join("b"), "new b").unwrap();
    assert!(!watcher.current(&first, edited_again).unwrap());
    watcher.acknowledge(&first);
    assert!(
        watcher
            .ready(edited_again + QUIET - STEP)
            .unwrap()
            .is_none()
    );
    let second = watcher.ready(edited_again + QUIET).unwrap().unwrap();
    assert_eq!(second.paths, ["a", "b"]);
    assert!(!watcher.current(&first, edited_again + QUIET).unwrap());
}

#[test]
fn a_watcher_over_its_directory_cap_detects_deletion_and_replacement() {
    let fixture = fixture();
    let path = fixture.path();
    fs::create_dir(path.join("nested")).unwrap();
    fs::write(path.join("nested/a"), "one").unwrap();
    fs::write(path.join("b"), "one").unwrap();
    let mut watcher = Watcher::with_watch_cap(path, tracked(&["nested/a", "b"]), 1).unwrap();
    assert!(watcher.events.is_none());
    let now = Instant::now();
    fs::remove_file(path.join("nested/a")).unwrap();
    fs::write(path.join("save.tmp"), "two").unwrap();
    fs::rename(path.join("save.tmp"), path.join("b")).unwrap();
    assert!(watcher.ready(now).unwrap().is_none());
    let edits = watcher.ready(now + QUIET).unwrap().unwrap();
    assert_eq!(edits.paths, ["b", "nested/a"]);

    fs::write(path.join("nested/a"), "two").unwrap();
    assert!(!watcher.current(&edits, now + QUIET + STEP).unwrap());
}

#[test]
fn a_removed_directory_watch_forces_a_reconciliation() {
    let fixture = fixture();
    let path = fixture.path();
    fs::create_dir_all(path.join("sub/nested")).unwrap();
    fs::write(path.join("sub/nested/file"), "before").unwrap();
    let mut watcher = Watcher::new(path, tracked(&["sub/nested/file"])).unwrap();
    assert!(watcher.events.is_some());
    let now = Instant::now();
    fs::rename(path.join("sub"), path.join("renamed")).unwrap();
    assert!(watcher.ready(now).unwrap().is_none());
    let edits = watcher.ready(now + QUIET).unwrap().unwrap();
    assert_eq!(edits.paths, ["sub/nested/file"]);
}

#[test]
fn changing_the_inventory_updates_which_edits_count() {
    let fixture = fixture();
    let path = fixture.path();
    fs::write(path.join("old"), "old").unwrap();
    fs::create_dir(path.join("nested")).unwrap();
    fs::write(path.join("nested/new"), "new").unwrap();
    let mut watcher = Watcher::new(path, tracked(&["old"])).unwrap();
    let now = Instant::now();
    watcher.refresh(tracked(&["nested/new"]), now).unwrap();
    let inventory = watcher.ready(now + QUIET).unwrap().unwrap();
    assert_eq!(inventory.paths, ["nested/new", "old"]);
    watcher.acknowledge(&inventory);
    fs::write(path.join("old"), "now untracked").unwrap();
    let edited = now + QUIET + STEP;
    assert!(watcher.ready(edited).unwrap().is_none());
    assert!(watcher.ready(edited + QUIET).unwrap().is_none());

    fs::write(path.join("nested/new"), "tracked").unwrap();
    let saved = edited + QUIET + STEP;
    assert!(watcher.ready(saved).unwrap().is_none());
    let edits = watcher.ready(saved + QUIET).unwrap().unwrap();
    assert_eq!(edits.paths, ["nested/new"]);
}

#[test]
fn an_inventory_path_cannot_climb_above_the_checkout() {
    let fixture = fixture();
    assert!(Watcher::new(fixture.path(), tracked(&["../outside"])).is_err());
}

#[test]
fn a_failed_inventory_refresh_invalidates_an_older_batch() {
    let fixture = fixture();
    let path = fixture.path();
    fs::write(path.join("input"), "before").unwrap();
    let mut watcher = Watcher::new(path, tracked(&["input"])).unwrap();
    let now = Instant::now();
    fs::write(path.join("input"), "after").unwrap();
    assert!(watcher.ready(now).unwrap().is_none());
    let ready = now + QUIET;
    let edits = watcher.ready(ready).unwrap().unwrap();
    assert!(watcher.refresh(tracked(&["../other"]), ready).is_err());
    assert!(!watcher.current(&edits, ready).unwrap());
}

#[test]
fn publication_rechecks_tracked_names_even_without_an_inotify_event() {
    let checkout = fixture();
    let outside = fixture();
    let path = checkout.path();
    fs::write(path.join("input"), "before").unwrap();
    fs::write(path.join("same-inode"), "before").unwrap();
    let alias = outside.path().join("outside");
    fs::hard_link(path.join("same-inode"), &alias).unwrap();
    let mut watcher = Watcher::new(path, tracked(&["input", "same-inode"])).unwrap();
    let now = Instant::now();
    fs::write(path.join("input"), "after").unwrap();
    assert!(watcher.ready(now).unwrap().is_none());
    let ready = now + QUIET;
    let edits = watcher.ready(ready).unwrap().unwrap();

    fs::write(alias, "edited through another directory").unwrap();
    assert!(!watcher.recheck(&edits, ready).unwrap());
}
