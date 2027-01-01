use super::*;
use fastgate_graph::{Graph, NewName, Piece, Print, RunGraph};
use fastgate_workspace::config::{Find, LoadOptions, load, test_project};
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
        root: root.to_owned(),
        runs,
        made_room: OnceLock::new(),
        advice: None,
    }
}

/// Builds of a check whose checkout is gone, in the home's `cache`.
fn left_behind(project: &Path, checkouts: &Path) -> PathBuf {
    let checkout = checkouts.join("gone");
    fs::create_dir(&checkout).expect("a checkout");
    let lint = project.join("lint");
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

/// Every home that an older fastgate made has it, and most never had a server.
#[test]
fn the_look_of_the_day_takes_the_folder_of_the_old_servers() {
    let dir = tempfile::tempdir().expect("a folder");
    let after = after(&dir.path().join("home"), dir.path(), Vec::new());
    let servers = after.home.root().join(old_servers::FOLDER);
    fs::create_dir_all(&servers).expect("the folder of an older fastgate");
    assert!(after.look().is_empty());
    assert!(!servers.exists() && !Day::read(&after.home).is_over());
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
        let swept = Swept {
            anew,
            ..Swept::default()
        };
        said_of(&swept, upkeep::KEPT)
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
    let cache = after.home.path(Area::Cache);
    let go = after.home.go_temp_root(&after.project);
    let unrelated = left_behind(&go, dir.path());
    let builds = left_behind(&cache.join("demo"), dir.path());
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
    assert!(unrelated.exists(), "Go temporary files are not a project");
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
    let tests = "language: rust\npaths: ['**']\ntest: { unit: {} }\n";
    test_project::write(&named, &[("boundaries/all.yaml", tests)]);
    let loaded = load(&LoadOptions::files_only(Find::Upward(named))).expect("a project");
    let runs: Vec<Run> = loaded.config.runs.values().cloned().collect();
    let after = after(&dir.path().join("home"), &root, runs);
    assert!(after.is_new(&Day::default()));
    after.look();
    assert!(!after.is_new(&Day::read(&after.home)));
}

/// Makes the lock of a build folder in the home, and the folder, last used so many days ago.
fn build(cache: &Path, name: &str, days: u64, bytes: usize) -> PathBuf {
    let dir = cache.join(name);
    fs::create_dir_all(&dir).expect("a build folder");
    fs::write(dir.join("object"), vec![b'x'; bytes]).expect("an object");
    let lock = open_lock_file(&dir.join("lock")).expect("its lock");
    let then = std::time::SystemTime::now() - Duration::from_millis(days * DAY_MS + 1000);
    lock.set_modified(then).expect("a time");
    dir
}

/// The warm build of a worktree that somebody works in would cost minutes at the next edit.
#[test]
fn a_full_disk_takes_the_build_unused_longest_first_and_never_one_in_use() {
    let dir = tempfile::tempdir().expect("a folder");
    let cache = dir.path();
    let key = |digit: &str, count| digit.repeat(count);
    let folders = [
        build(cache, "one/lanes/1", 0, 10),
        build(cache, "one/lanes/2", 0, 9_000),
        build(cache, "one/lanes/3", 2, 10),
        build(cache, &format!("two/cmake/{}", key("a", 24)), 2, 9_000),
        build(cache, &format!("two/lint/checkout-{}", key("b", 32)), 5, 10),
    ];
    let held = build(cache, "two/lanes/1", 9, 9_000);
    let lock = open_lock_file(&held.join("lock")).expect("its lock");
    let held_by_a_run = FileLock::try_exclusive(lock).expect("held");
    let foreign = [
        build(cache, "one/target", 365, 9_000),
        build(cache, "one/lanes/target", 365, 9_000),
        build(cache, "two/cmake/build", 365, 9_000),
        build(cache, "two/lint/node_modules", 365, 9_000),
    ];
    let went = std::cell::RefCell::new(Vec::new());
    let low = || {
        let gone = (0..folders.len()).filter(|&at| !folders[at].exists());
        let gone = gone
            .filter(|at| !went.borrow().contains(at))
            .collect::<Vec<_>>();
        went.borrow_mut().extend(gone);
        went.borrow().len() < 4
    };
    let said = unused_longest(cache, &low).expect("something went");
    assert_eq!(*went.borrow(), [4, 3, 2, 1], "days first, then size");
    assert!(folders[0].exists(), "the disk has room again");
    let line = "the 4 build folders that were unused longest (";
    assert!(said.contains(line), "{said}");
    assert!(unused_longest(cache, &|| true).is_some());
    assert!(!folders[0].exists());
    assert!(held.join("object").exists());
    assert!(foreign.iter().all(|dir| dir.join("object").exists()));
    assert_eq!(unused_longest(cache, &|| true), None);
    drop(held_by_a_run);
}

/// A folder of an older fastgate, last used so many days ago. Only the times of its files say so.
fn older_build(cache: &Path, name: &str, days: u64) -> PathBuf {
    let dir = cache.join(format!("{name}-{}", "c".repeat(32)));
    fs::create_dir_all(&dir).expect("a build folder");
    fs::write(dir.join("object"), "object").expect("an object");
    let then = std::time::SystemTime::now() - Duration::from_millis(days * DAY_MS + 1000);
    let times = fs::FileTimes::new().set_accessed(then).set_modified(then);
    for path in [dir.join("object"), dir.clone()] {
        let file = fs::File::open(path).expect("what was made");
        file.set_times(times).expect("its times");
    }
    dir
}

/// They lay there for weeks, while the disk stopped every run.
#[test]
fn a_full_disk_takes_old_folders_of_every_form_before_a_build_of_today() {
    let dir = tempfile::tempdir().expect("a folder");
    let cache = dir.path();
    let old = [
        older_build(cache, "one/lint/rust-checkout", 20),
        build(cache, "one/lanes/1", 10, 10),
        older_build(cache, "two/lint/mypy", 3),
    ];
    let today = build(cache, "two/lanes/1", 0, 9_000);
    let in_use = older_build(cache, "two/lint/bun-check", 40);
    let lock = open_lock_file(&in_use.with_extension("lock")).expect("the lock beside it");
    let check = FileLock::try_exclusive(lock).expect("a check that runs");
    // Each look at the disk tells which are gone by then.
    let went = std::cell::RefCell::new(Vec::new());
    let low = || {
        let there: Vec<bool> = old.iter().map(|dir| dir.exists()).collect();
        let is_low = there.contains(&true);
        went.borrow_mut().push(there);
        is_low
    };
    let said = unused_longest(cache, &low).expect("something went");
    assert!(said.contains("the 3 build folders that"), "{said}");
    let mut went = went.into_inner();
    went.dedup();
    let steps = [
        [true, true, true],
        [false, true, true],
        [false, false, true],
        [false, false, false],
    ];
    assert_eq!(went, steps, "the one unused longest first");
    assert!(today.exists() && in_use.exists());
    drop(check);
}

/// The look of the day has two seconds, and what they do not reach is for the next answer.
#[test]
fn a_look_without_time_clears_nothing_and_is_not_over() {
    let dir = tempfile::tempdir().expect("a folder");
    let home = Home::fixture(dir.path().join("home"));
    let set = RetentionSection {
        cache_days: 7,
        ..RetentionSection::default()
    };
    let project = ProjectId::explicit("demo").expect("an ID");
    let (logs, _) = home.project_dir(Area::Logs, &project).expect("its logs");
    build(&logs, "a-run", 8, 10);
    let log = logs.join("a-run/lock");
    let mut said = Vec::new();
    assert!(!by_days::clear(&home, &set, Instant::now(), &mut said));
    assert!(log.exists() && said.is_empty(), "{said:?}");
    let later = Instant::now() + Duration::from_secs(60);
    assert!(by_days::clear(&home, &set, later, &mut said));
    assert!(!log.exists(), "{said:?}");
}
