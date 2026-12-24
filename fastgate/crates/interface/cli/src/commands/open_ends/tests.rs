use super::*;
use fastgate_store::CacheShare;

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
            let sent = Command::new("kill").args(["-TERM", &me]).status();
            assert!(sent.expect("kill runs").success());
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
