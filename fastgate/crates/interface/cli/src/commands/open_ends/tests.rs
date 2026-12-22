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
