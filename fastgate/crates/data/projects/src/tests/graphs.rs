//! The run graphs that go by themselves, and those that stay.

use super::removals::id;
use crate::removal::{Removal, Swept};
use crate::{graphs, list};
use fastgate_graph::{
    End, Graph, How, NewDetail, NewName, NewSet, NewSnapshot, Outcome, Piece, Print, RunGraph,
    Start, State, Worktree,
};
use fastgate_store::run_graphs::{self, Place};
use fastgate_store::{Area, Home};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

const DAY: Duration = Duration::from_secs(24 * 60 * 60);
/// How long the results of a graph are good here.
const KEPT: Duration = DAY.saturating_mul(30);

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
        graphs::sweep(&self.home, (SystemTime::now(), KEPT), until, &mut swept);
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
    let used = f.graph("used", true, 30);
    let unused = f.graph("unused", true, 32);
    let just_gone = f.graph("just-gone", false, 6);
    let gone = f.graph("gone", false, 8);
    let unnamed = f.graph("unnamed", true, 0);
    let note = unnamed.join("place.json");
    fs::write(&note, "").expect("cut off");
    aged(&note, 8);

    let of = |name| graphs::unused(&f.home, &id(name), KEPT);
    assert_eq!((of("used"), of("just-gone")), (Some(0), Some(0)));
    assert!(of("unused") > Some(0) && of("gone") > Some(0));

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

/// A run opens the graph after the sweep has found it unused. What it writes, a failure too, must not
/// go away with the folder.
#[test]
fn a_graph_that_a_run_takes_up_during_the_sweep_stays() {
    let f = Fixture::new();
    let folder = f.graph("old", true, 32);
    let note = folder.join("place.json");
    let hold = |millis, used: bool| {
        let (folder, note) = (folder.clone(), note.clone());
        let (tell, held) = std::sync::mpsc::channel();
        let run = std::thread::spawn(move || {
            let write = || {
                tell.send(()).expect("the test listens");
                std::thread::sleep(Duration::from_millis(millis));
                if used {
                    aged(&note, 0);
                }
            };
            Graph::while_still(&folder, Duration::ZERO, write).expect("the lock")
        });
        held.recv().expect("the lock is held");
        run
    };
    let run = hold(1_000, false);
    assert_eq!(f.sweep(later()).graphs, 0, "somebody goes on writing");
    assert_eq!(run.join().expect("no panic"), Some(()));
    let run = hold(100, true);
    assert_eq!(f.sweep(later()).graphs, 0, "it was used just now");
    assert_eq!(run.join().expect("no panic"), Some(()));
    assert!(folder.join("1-1.log").exists());
}

/// Writes results of one name into the graph in `folder`, each with 16 KB of its own. A worktree
/// used the last one.
fn results(folder: &Path, count: u8) {
    let mut graph = Graph::open(folder).expect("a graph");
    let print = |kind: u8, n: u8| Print([kind; 16].map(|byte| byte.wrapping_mul(31) ^ n));
    let name = NewName {
        kind: 1,
        print: print(1, 0),
        text: b"t".to_vec(),
    };
    let names = Piece {
        names: vec![name],
        ..Piece::default()
    };
    let name = graph.add(&names).expect("a name").names[0];
    for n in 0..count {
        let detail = NewDetail {
            print: print(2, n),
            version: 1,
            bytes: [n, 1, 2, 3].repeat(4 << 10),
        };
        let start = Start {
            work: print(3, n),
            name,
            scope: print(3, n),
            run: 1,
        };
        let piece = Piece {
            sets: vec![NewSet {
                print: print(4, 0),
                entries: Vec::new(),
            }],
            details: vec![detail],
            starts: vec![start],
            ..Piece::default()
        };
        let added = graph.add(&piece).expect("a start");
        let outcome = Outcome {
            proof: print(5, n),
            asked: Print::ABSENT,
            reads: added.sets[0],
            found: None,
            state: State::Green,
            run: 1,
            at: 1,
            tied: Print::ABSENT,
            snapshot: None,
            made: Vec::new(),
            details: vec![(1, added.details[0])],
        };
        let end = End {
            attempt: added.attempts[0],
            how: How::Judged(outcome),
        };
        let files = NewSnapshot {
            parent: None,
            files: Vec::new(),
        };
        let end = Piece {
            ends: vec![end],
            snapshots: vec![files],
            ..Piece::default()
        };
        let ended = graph.add(&end).expect("an end");
        let worktree = Worktree {
            path: print(6, 0),
            snapshot: ended.snapshots[0],
            used: vec![(name, start.work)],
        };
        let worktree = Piece {
            worktrees: vec![worktree],
            ..Piece::default()
        };
        graph.add(&worktree).expect("a worktree");
    }
}

fn size(folder: &Path) -> u64 {
    let files = fs::read_dir(folder).expect("listed");
    files
        .map(|file| file.unwrap().metadata().unwrap().len())
        .sum()
}

/// A graph for a project of its own, with so many results of one target.
fn with_results(f: &Fixture, name: &str, count: u8) -> PathBuf {
    let folder = f.graph(name, true, 0);
    fs::remove_file(folder.join("1-1.log")).expect("no graph yet");
    results(&folder, count);
    folder
}

#[test]
fn a_long_log_is_folded_after_an_answer_and_nothing_goes_that_the_graph_holds() {
    let f = Fixture::new();
    let (own, other) = (with_results(&f, "own", 160), with_results(&f, "other", 80));
    graphs::fold(&f.home, &id("own"));
    assert!(!Graph::is_long(&own) && Graph::is_long(&other));
    assert!(size(&own) > 2 << 20, "{}", size(&own));
}

/// It may have a long log or a folded one.
#[test]
fn the_look_of_the_day_begins_a_graph_anew_that_outgrew_its_results() {
    let f = Fixture::new();
    let (own, large) = (with_results(&f, "own", 80), with_results(&f, "large", 160));
    let folded = with_results(&f, "folded", 160);
    graphs::fold(&f.home, &id("folded"));
    // Each byte of this one is more than its results need, and it is too small to matter.
    with_results(&f, "empty", 0);
    let late = f.sweep(Instant::now());
    // The next look would begin at the first graph again, so nothing is said to be left.
    assert!(late.anew == 0 && !late.more, "no time was left");
    let swept = f.sweep(later());
    assert_eq!((swept.anew, swept.graphs), (2, 0));
    assert!(size(&large) < 1 << 19 && size(&folded) < 1 << 19);
    assert!(size(&own) > 1 << 20, "{}", size(&own));
    assert_eq!(f.sweep(later()).anew, 0);
}

/// A run that writes meanwhile must find what it wrote.
#[test]
fn a_graph_that_somebody_writes_into_is_begun_anew_on_another_day() {
    let f = Fixture::new();
    let large = with_results(&f, "large", 160);
    let swept = graphs::while_still(&large, || f.sweep(later())).expect("locked");
    assert_eq!(swept.expect("nobody else").anew, 0);
    assert!(size(&large) > 2 << 20);
}

#[test]
fn a_project_with_only_a_graph_is_listed_too() {
    let f = Fixture::new();
    f.graph("quiet", true, 1);
    let found = list::known(&f.home).expect("known");
    assert_eq!(found.keys().collect::<Vec<_>>(), ["quiet"]);
}
