use super::*;
use fastgate_base::progress::{State, Step, Target};

fn target(name: &str, state: State) -> Target {
    Target {
        name: name.into(),
        state,
        started_ms: Some(5),
        ended_ms: None,
        filter: None,
        usual_ms: None,
        tests: Some(3),
        waits: None,
        needs: vec!["gen".into()],
        rung: None,
        late: Vec::new(),
    }
}

fn doing(targets: &[Target]) -> Doing {
    Doing {
        targets: targets.to_vec(),
        steps: vec![Step {
            name: "gen".into(),
            state: State::Running,
            started_ms: Some(4),
            ended_ms: None,
        }],
    }
}

/// A queue of its own, and its folder in RAM, which goes with the test.
fn queue() -> (tempfile::TempDir, Store, temp::QueueFolder) {
    let dir = tempfile::tempdir().expect("temp");
    let store = Store::at(dir.path()).expect("queue");
    let folder = temp::QueueFolder::open(store.root_id()).expect("RAM folder");
    (dir, store, folder)
}

#[test]
fn a_reader_sees_the_last_whole_write_and_nothing_once_the_run_lets_go() {
    let (_dir, store, folder) = queue();
    let run = RunId::new("7-1").expect("run");
    let read = || store.boards([&run].into_iter()).remove(0);
    let board = store.board(&run).expect("board");
    assert_eq!(read(), None, "nothing was said yet");
    board
        .write(&doing(&[target("api", State::Building)]))
        .expect("write");
    let now = doing(&[target("api", State::Passed), target("web", State::Running)]);
    board.write(&now).expect("write again");
    assert_eq!(read().as_ref(), Some(&now));
    let left = std::fs::read_dir(folder.path()).expect("list").count();
    assert_eq!(left, 1, "only the file itself");
    let path = folder.path().to_owned();
    drop(folder);
    assert!(
        path.exists(),
        "a run that ends leaves the folder of another"
    );
    drop(board);
    assert_eq!(read(), None);
    assert!(!path.exists(), "the last run takes the folder with it");
}

#[test]
fn a_folder_that_went_before_the_first_write_is_made_again() {
    let (_dir, store, folder) = queue();
    let run = RunId::new("7-1").expect("run");
    let board = store.board(&run).expect("board");
    drop(folder);
    let now = doing(&[target("api", State::Building)]);
    board.write(&now).expect("write");
    let read = store.boards([&run].into_iter()).remove(0);
    assert_eq!(read.as_ref(), Some(&now));
}

#[test]
fn what_a_killed_run_left_goes_once_its_lease_is_gone() {
    let (_dir, store, folder) = queue();
    let held = RunId::new("7-1").expect("run");
    std::fs::write(store.lease_path(&held), "{}").expect("lease");
    let root = folder.path().to_owned();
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
fn a_reader_leaves_out_what_it_does_not_know_and_a_broken_file_says_nothing() {
    let (_dir, store, folder) = queue();
    let run = RunId::new("7-1").expect("run");
    let read = |text: &str| {
        std::fs::write(folder.path().join(".targets-7-1"), text).expect("a file");
        store.boards([&run].into_iter()).remove(0)
    };
    let newer = r#"{"builds": [1], "targets": [{"name": "api", "state": "running", "cases": 2}]}"#;
    let told = read(newer).expect("what it knows of a newer file");
    assert_eq!(
        (told.targets[0].name.as_str(), told.steps.len()),
        ("api", 0)
    );
    assert_eq!(told.targets[0].needs, [""; 0]);
    let of_an_older_one = r#"[{"name": "api", "state": "running"}]"#;
    for text in ["{\"half", of_an_older_one] {
        assert_eq!(read(text), None, "{text}");
    }
    std::fs::remove_dir_all(folder.path()).expect("clean");
}
