use super::*;
use fastgate_graph::{Graph, NewName, Piece, Print, RunGraph};
use fastgate_workspace::config::migrate::write_test_project;
use fastgate_workspace::config::{Find, LoadOptions, load};
use std::ffi::OsStr;
use std::fs;
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;

/// What a run in the checkout at `root` leaves to clean.
fn after(home: &Path, root: &Path, runs: Vec<Run>) -> AfterAnswer {
    AfterAnswer {
        home: Home::fixture(home),
        project: ProjectId::explicit("demo").expect("an ID"),
        pass_limit: 0,
        root: root.to_owned(),
        runs,
        made_room: OnceLock::new(),
    }
}

/// Builds of a check whose checkout is gone, in the home's `cache`.
fn left_behind(cache: &Path, checkouts: &Path) -> PathBuf {
    let checkout = checkouts.join("gone");
    fs::create_dir(&checkout).expect("a checkout");
    let lint = cache.join("demo/lint");
    fs::create_dir_all(&lint).expect("the lint folder");
    let builds = lint.join(format!("checkout-{}", "a".repeat(32)));
    drop(upkeep::share(&builds, &checkout).expect("a build folder"));
    fs::remove_dir(&checkout).expect("a checkout that goes");
    builds
}

#[test]
fn a_note_is_replaced_whole() {
    let dir = tempfile::tempdir().expect("a folder");
    let home = Home::fixture(dir.path().join("home"));
    let mut turn = Turn::take(&home, false).expect("a turn");
    turn.day.at = 1;
    assert!(turn.write());
    let mut reader = fs::File::open(&turn.path).expect("the note");
    turn.day.at = 2;
    turn.day.checkouts.insert("/a/checkout".into());
    assert!(turn.write());
    assert!(Turn::take(&home, false).is_none(), "still its turn");
    let mut text = String::new();
    reader.read_to_string(&mut text).expect("the text");
    let day: Day = serde_json::from_str(&text).expect("a whole note");
    assert_eq!((day.at, Day::read(&home).at), (1, 2));
}

#[test]
fn a_home_of_an_older_fastgate_gets_the_folder_of_the_note() {
    let dir = tempfile::tempdir().expect("a folder");
    let home = Home::fixture(dir.path().join("home"));
    let notes = home.path(Area::Cleanup);
    if notes.exists() {
        fs::remove_dir_all(&notes).expect("a home without it");
    }
    let turn = Turn::take(&home, true).expect("a turn");
    assert!(turn.write());
}

/// The folder of the project's run graph, whose log is long and holds no result.
fn long_graph(after: &AfterAnswer, checkout: &Path) -> PathBuf {
    let place = fastgate_store::run_graphs::Place {
        project: &after.project,
        common_git_dir: checkout,
        prefix: "",
    };
    let folder = place.make(&after.home).expect("a folder");
    let mut graph = Graph::open(&folder).expect("a graph");
    let long = NewName {
        kind: 1,
        print: Print([1; 16]),
        text: vec![b'x'; 2 << 20],
    };
    let piece = Piece {
        names: vec![long],
        ..Piece::default()
    };
    graph.add(&piece).expect("a name");
    assert!(Graph::is_long(&folder));
    folder
}

/// It comes after every answer and waits for no look of the day.
#[test]
fn a_long_log_of_the_projects_run_graph_is_folded_after_the_answer() {
    let dir = tempfile::tempdir().expect("a folder");
    let after = after(&dir.path().join("home"), dir.path(), Vec::new());
    assert!(after.look().is_empty() && !Day::read(&after.home).is_over());
    let folder = long_graph(&after, dir.path());
    after.clean(true);
    assert!(!Graph::is_long(&folder));
    assert!(Graph::size(&folder) > 2 << 20, "it is only folded");
}

#[test]
fn the_look_of_the_day_says_which_run_graphs_it_began_anew() {
    let said = |anew| {
        said_of(&Swept {
            anew,
            ..Swept::default()
        })
    };
    let line = "began 1 run graph anew that took over 100 times the room of the newest results";
    assert_eq!(said(1), [line]);
    assert_eq!(said(2), [line.replace("1 run graph", "2 run graphs")]);
    assert!(said(0).is_empty());
}

/// As on a full disk. Each run would look again after its answer.
#[test]
fn without_a_note_of_it_there_is_no_look() {
    let dir = tempfile::tempdir().expect("a folder");
    let after = after(&dir.path().join("home"), dir.path(), Vec::new());
    let builds = left_behind(&after.home.path(Area::Cache), dir.path());
    drop(Turn::take(&after.home, false).expect("the lock is there"));
    let notes = after.home.path(Area::Cleanup);
    let close = |mode| {
        let mode = fs::Permissions::from_mode(mode);
        fs::set_permissions(&notes, mode).expect("the mode of its folder");
    };
    close(0o500);
    // Nothing is closed to root.
    let closed = fs::File::create(notes.join("probe")).is_err();
    let said = after.look();
    close(0o700);
    if closed {
        assert!(said.is_empty() && builds.exists(), "{said:?}");
        assert_eq!(after.look().len(), 1);
    }
    assert!(!builds.exists());
    assert!(!Day::read(&after.home).is_over());
}

#[test]
fn a_checkout_whose_path_is_no_text_is_cleaned_once() {
    let dir = tempfile::tempdir().expect("a folder");
    let root = dir.path().join(OsStr::from_bytes(b"caf\xe9"));
    if fs::create_dir(&root).is_err() {
        return;
    }
    let named = dir.path().join("named");
    fs::create_dir_all(named.join("src")).expect("a project");
    fs::write(named.join("src/lib.rs"), "").expect("its library");
    let manifest = "[package]\nname = 'a'\nversion = '0.1.0'\nedition = '2024'\n";
    fs::write(named.join("Cargo.toml"), manifest).expect("its manifest");
    let config =
        "[boundary.all]\npaths = ['**']\n[target.app]\nboundary = 'all'\nrunner = 'rust'\n";
    write_test_project(named.join("fastgate.toml"), config).expect("its config");
    let loaded = load(&LoadOptions::files_only(Find::Upward(named))).expect("a project");
    let runs: Vec<Run> = loaded.config.runs.values().cloned().collect();
    let after = after(&dir.path().join("home"), &root, runs);
    assert!(after.is_new(&Day::default()));
    after.look();
    assert!(!after.is_new(&Day::read(&after.home)));
}
