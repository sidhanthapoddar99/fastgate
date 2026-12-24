//! The run graphs that go by themselves, and those that stay.

use super::removals::id;
use crate::removal::{Removal, Swept};
use crate::{graphs, list};
use fastgate_store::run_graphs::{self, Place};
use fastgate_store::{Area, Home};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

const DAY: Duration = Duration::from_secs(24 * 60 * 60);

struct Fixture {
    dir: tempfile::TempDir,
    home: Home,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("temp");
        let home = Home::fixture(dir.path().join("home"));
        Self { dir, home }
    }

    /// A graph with a file in it, for a repository that is `there`, last used so many days ago.
    fn graph(&self, name: &str, there: bool, days: u32) -> PathBuf {
        let git = self.dir.path().join(name).join(".git");
        if there {
            fs::create_dir_all(&git).expect("mkdir");
        }
        let place = Place {
            project: &id(name),
            common_git_dir: &git,
            prefix: "",
        };
        let folder = place.make(&self.home).expect("made");
        fs::write(folder.join("1-1.log"), name).expect("write");
        aged(&folder.join("place.json"), days);
        folder
    }

    fn sweep(&self, until: Instant) -> Swept {
        let mut swept = Swept::default();
        let _turn = Removal::start(&self.home).expect("the turn");
        graphs::sweep(&self.home, SystemTime::now(), until, &mut swept);
        assert_eq!(swept.failed, [""; 0]);
        swept
    }
}

fn aged(file: &Path, days: u32) {
    let at = SystemTime::now() - DAY * days;
    let file = fs::File::options().append(true).open(file).expect("open");
    file.set_modified(at).expect("aged");
}

fn later() -> Instant {
    Instant::now() + Duration::from_secs(60)
}

#[test]
fn a_graph_goes_when_nothing_used_it_for_long_or_its_repository_is_gone() {
    let f = Fixture::new();
    let used = f.graph("used", true, 89);
    let unused = f.graph("unused", true, 91);
    let just_gone = f.graph("just-gone", false, 6);
    let gone = f.graph("gone", false, 8);
    let unnamed = f.graph("unnamed", true, 0);
    let note = unnamed.join("place.json");
    fs::write(&note, "").expect("cut off");
    aged(&note, 8);

    assert_eq!(f.sweep(later()).graphs, 3);

    assert!(used.join("1-1.log").exists() && just_gone.join("1-1.log").exists());
    assert!(!unused.exists() && !gone.exists() && !unnamed.exists());
    let left = fs::read_dir(f.home.path(Area::RunGraphs)).expect("listed");
    assert_eq!(left.count(), 2, "nothing is left beside them");
    assert_eq!(f.sweep(later()).graphs, 0);
}

/// Half a graph can not be opened, whenever the time is up.
#[test]
fn a_sweep_whose_time_is_up_leaves_no_half_and_the_next_one_ends_it() {
    let f = Fixture::new();
    let (one, two) = (f.graph("one", false, 8), f.graph("two", false, 8));
    let swept = f.sweep(Instant::now());
    assert!(swept.more && swept.graphs == 1);
    let whole = |folder: &PathBuf| folder.join("1-1.log").exists();
    assert!(!one.exists() && whole(&two));
    assert_eq!(run_graphs::aside(&f.home).expect("listed").len(), 1);
    let swept = f.sweep(later());
    assert!(!swept.more && swept.graphs == 1);
    let left = fs::read_dir(f.home.path(Area::RunGraphs)).expect("listed");
    assert_eq!(left.count(), 0);
}

#[test]
fn a_project_with_only_a_graph_is_listed_too() {
    let f = Fixture::new();
    f.graph("quiet", true, 1);
    let found = list::known(&f.home).expect("known");
    assert_eq!(found.keys().collect::<Vec<_>>(), ["quiet"]);
}
