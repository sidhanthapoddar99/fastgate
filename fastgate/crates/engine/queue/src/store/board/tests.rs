use super::*;
use fastgate_base::progress::State;

fn target(name: &str, state: State) -> Target {
    Target {
        name: name.into(),
        state,
        started_ms: Some(5),
        ended_ms: None,
        usual_ms: None,
        tests: Some(3),
        waits: None,
    }
}

/// A queue of its own, which also has a folder of its own in RAM, and that folder's path, which
/// the test removes.
fn queue() -> (tempfile::TempDir, Store, PathBuf) {
    let dir = tempfile::tempdir().expect("temp");
    let store = Store::at(dir.path()).expect("queue");
    let root = temp::TempRun::root(store.root_id()).expect("RAM folder");
    (dir, store, root)
}

#[test]
fn a_reader_sees_the_last_whole_write_and_nothing_once_the_run_lets_go() {
    let (_dir, store, root) = queue();
    let run = RunId::new("7-1").expect("run");
    let read = || store.boards([&run].into_iter()).remove(0);
    let board = store.board(&run).expect("board");
    assert_eq!(read(), None, "nothing was said yet");
    board
        .write(&[target("api", State::Building)])
        .expect("write");
    let now = [target("api", State::Passed), target("web", State::Running)];
    board.write(&now).expect("write again");
    assert_eq!(read().as_deref(), Some(now.as_slice()));
    let left = std::fs::read_dir(&root).expect("list").count();
    assert_eq!(left, 1, "only the file itself");
    drop(board);
    assert_eq!(read(), None);
    std::fs::remove_dir(&root).expect("nothing is left in it");
}

#[test]
fn what_a_killed_run_left_goes_once_its_lease_is_gone() {
    let (_dir, store, root) = queue();
    let held = RunId::new("7-1").expect("run");
    std::fs::write(store.lease_path(&held), "{}").expect("lease");
    let left = |name: &str| std::fs::write(root.join(name), "[]").expect("left");
    let files = [".targets-7-1", ".targets-7-2", ".targets-7-3.new", "run-0"];
    files.into_iter().for_each(left);
    let board = store.board(&RunId::new("7-4").expect("run")).expect("next");
    let mut names: Vec<_> = std::fs::read_dir(&root)
        .expect("list")
        .map(|e| e.expect("entry").file_name())
        .collect();
    names.sort();
    assert_eq!(
        names,
        [".targets-7-1", "run-0"],
        "the live run's, and no other file"
    );
    drop(board);
    std::fs::remove_dir_all(&root).expect("clean");
}

#[test]
fn a_file_that_is_not_a_list_of_targets_says_nothing() {
    let (_dir, store, root) = queue();
    std::fs::write(root.join(".targets-7-1"), "{\"half").expect("broken");
    let run = RunId::new("7-1").expect("run");
    assert_eq!(store.boards([&run].into_iter()), [None]);
    std::fs::remove_dir_all(&root).expect("clean");
}
