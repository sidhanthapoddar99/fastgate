use super::*;
use fastgate_base::fs::flock::{FileLock, open_lock_file};
use fastgate_store::CacheShare;
use std::time::{Duration, Instant};

const LEASE: &str = "lease";

fn fixture() -> (tempfile::TempDir, Home, ProjectId) {
    let folder = tempfile::tempdir().expect("a folder");
    let home = Home::fixture(folder.path().join("home"));
    let project = ProjectId::explicit("p").expect("a project");
    (folder, home, project)
}

fn ends<'a>(home: &'a Home, project: &'a ProjectId, run: &'a str) -> OpenEnds<'a> {
    OpenEnds {
        home,
        project,
        lease: LEASE,
        run,
    }
}

#[test]
fn a_note_stays_until_the_passes_are_ended() {
    let (_folder, home, project) = fixture();
    let ends = ends(&home, &project, "run");
    ends.note("t", &BTreeMap::from([("t", false)]));
    let store = home.cache_dir(CacheShare::Results, &project);
    let (store, _) = store.expect("the store's folder");
    std::fs::remove_dir(&store).expect("an empty folder");
    std::fs::write(&store, "no folder").expect("a file");
    end_lost((&home, &project), LEASE, false);
    let left = ends.left(false).leaves;
    assert_eq!(left, BTreeSet::from(["t".into()]), "no pass was ended");
    std::fs::remove_file(&store).expect("removed");
    end_lost((&home, &project), LEASE, false);
    assert_eq!(ends.left(false).leaves, BTreeSet::new());
}

/// The run graph would answer with what was green before the worker was lost.
#[test]
fn a_lost_worker_ends_what_the_run_graph_knows_too() {
    let (folder, home, project) = fixture();
    let place = fastgate_store::run_graphs::Place {
        project: &project,
        common_git_dir: folder.path(),
        prefix: "",
    };
    let graph = place.make(&home).expect("a folder");
    let written = || {
        let files = std::fs::read_dir(&graph).expect("listed");
        let is_log = |path: &PathBuf| path.extension().is_some_and(|end| end == "log");
        let log = files.map(|file| file.expect("a file").path()).find(is_log);
        log.map(|log| std::fs::read(log).expect("a log"))
    };
    let ends = ends(&home, &project, "run");
    end_lost((&home, &project), LEASE, false);
    assert_eq!(written(), None, "nothing was lost");
    ends.note("lost", &BTreeMap::from([("the-lost-target", false)]));
    end_lost((&home, &project), LEASE, false);
    let log = written().expect("a graph");
    let name = b"the-lost-target";
    assert!(log.windows(name.len()).any(|text| text == name));
}

/// The marks end what the run graph knows too, so a process that is killed between the two leaves
/// nothing that answers.
#[test]
fn a_lost_worker_ends_the_passes_before_the_graph_is_told() {
    let (folder, home, project) = fixture();
    let place = fastgate_store::run_graphs::Place {
        project: &project,
        common_git_dir: folder.path(),
        prefix: "",
    };
    let writes = place.make(&home).expect("a folder").join("1-write");
    ends(&home, &project, "run").note("lost", &BTreeMap::from([("t", false)]));
    let store = Results::open_verdict(&home, &project).expect("a store");
    let marks = store.folder().join("marks");
    let marked = || std::fs::read_dir(&marks).is_ok_and(|mut marks| marks.next().is_some());
    assert!(!marked());
    let lock = open_lock_file(&writes).and_then(FileLock::exclusive);
    let lock = lock.expect("nobody can write into the graph");
    let first = std::thread::scope(|scope| {
        let first = scope.spawn(|| {
            let lock = lock;
            let until = Instant::now() + Duration::from_millis(500);
            while !marked() && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(2));
            }
            let first = marked();
            drop(lock);
            first
        });
        end_lost((&home, &project), LEASE, false);
        first.join().expect("a look")
    });
    assert!(first);
}

/// A script can run two commands side by side under its lease, and stop one of them.
#[test]
fn a_command_that_is_stopped_leaves_the_notes_of_the_one_beside_it() {
    let (_folder, home, project) = fixture();
    let [stopped, beside] = ["stopped", "beside"].map(|run| ends(&home, &project, run));
    for ends in [&stopped, &beside] {
        ends.note("t", &BTreeMap::from([("t", false)]));
    }
    end((&home, &project), (&stopped.name(""), LEASE), true);
    assert_eq!(stopped.left(false).leaves, BTreeSet::new());
    assert_eq!(beside.left(false).leaves, BTreeSet::from(["t".into()]));
}

/// A gate that is stopped reads what had failed by then, once, and no lost end is counted twice.
#[test]
fn a_gate_takes_the_first_failure_of_each_target_that_its_worker_noted() {
    use fastgate_run::case::{CaseId, CaseResult, Reported};
    use fastgate_run::driver::{CaseEvent, Event};
    use fastgate_run::judge::said::Folders;
    use fastgate_run::verdict::TargetStatus;
    let (_folder, home, project) = fixture();
    let (place, root) = ((&home, &project), std::path::Path::new("/nonexistent"));
    let case = |notes: &mut failed::Notes<'_>, target: &str, name: &str, reported| {
        let result = CaseResult::new(CaseId(name.into()), reported, None);
        notes.see(&Event::Case(CaseEvent {
            target,
            part: None,
            result: &result,
            filterable: true,
            log: std::path::Path::new("log"),
            folders: Folders { root, cwd: root },
        }));
    };
    let clear = std::cell::Cell::new(true);
    let notes = |lease, run| failed::Notes::of(place, (lease, run), || clear.get());
    let [mut one, mut other] = ["one", "other"].map(|run| notes(LEASE, run));
    case(&mut one, "a", "green", Reported::Passed);
    case(&mut one, "a", "slow", Reported::TimedOut);
    assert_eq!(failed::take(place, LEASE), []);
    case(&mut one, "a", "first", Reported::Failed);
    case(&mut one, "a", "second", Reported::Failed);
    one.see(&Event::End("a", TargetStatus::Failed));
    other.see(&Event::End("b", TargetStatus::Failed));
    other.see(&Event::End("c", TargetStatus::NotRun));
    notes("another", "run").see(&Event::End("d", TargetStatus::Failed));
    // What fails once a program was killed for memory may have failed by that.
    clear.set(false);
    case(&mut one, "e", "lost its child", Reported::Failed);
    other.see(&Event::End("f", TargetStatus::Failed));
    end_lost(place, LEASE, false);
    let failed = |target: &str, case: Option<&str>| failed::Failed {
        target: target.into(),
        case: case.map(Into::into),
    };
    let known = [failed("a", Some("first")), failed("b", None)];
    assert_eq!(failed::take(place, LEASE), known);
    assert_eq!(failed::take(place, LEASE), []);
}

#[cfg(all(test, unix))]
mod signal {
    use super::*;
    use std::process::Command;

    const FOLDER: &str = "FG_TEST_SIGNAL_FOLDER";
    const NAME: &str = "commands::open_ends::tests::signal::\
                        a_signal_reaches_the_hook_of_a_command_that_started_nothing";

    /// The test starts itself once more, and that process ends on a signal.
    #[test]
    fn a_signal_reaches_the_hook_of_a_command_that_started_nothing() {
        let project = ProjectId::explicit("p").expect("a project");
        if let Some(folder) = std::env::var_os(FOLDER) {
            let home = Home::fixture(folder);
            let ends = ends(&home, &project, "run");
            ends.note("t", &BTreeMap::from([("t", true)]));
            ends.end_at_stop();
            let me = std::process::id().to_string();
            // The stop ends and collects each program of this process, so it can take `kill` away from
            // this wait. The exit code below says whether the signal came.
            let _ = Command::new("kill").args(["-TERM", &me]).status();
            std::thread::sleep(std::time::Duration::from_mins(1));
            return;
        }
        let folder = tempfile::tempdir().expect("a folder");
        let home = folder.path().join("home");
        let out = Command::new(std::env::current_exe().expect("this program"))
            .args(["--exact", NAME, "--nocapture"])
            .env(FOLDER, &home)
            .output();
        let out = out.expect("the test starts");
        assert_eq!(out.status.code(), Some(owned::STOPPED_EXIT), "{out:?}");
        let home = Home::fixture(home);
        let left = ends(&home, &project, "run").left(false).leaves;
        assert_eq!(left, BTreeSet::new());
    }
}
