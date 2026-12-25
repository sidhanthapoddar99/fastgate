//! Whoever ends results tells the passes first and then the graph. The marks of the passes end the
//! results in the graph too, so a run that is killed between the two leaves nothing that answers.

use super::super::graph::stopped;
use super::super::told::Asks;
use super::super::*;
use super::{only_the_graph, store};
use fastgate_base::fs::flock::{FileLock, open_lock_file};
use fastgate_cache::ordinary::{Results, Why};
use fastgate_store::run_graphs;
use std::time::{Duration, Instant};

/// The names of all marks in the store of the passes, and what took the target back last.
fn marks(store: &Results) -> (BTreeSet<std::path::PathBuf>, Option<String>) {
    let marks = fs::read_dir(store.folder().join("marks")).unwrap();
    let marks = marks.map(|entry| entry.unwrap().path()).collect();
    (marks, store.taken_back("t.unit"))
}

#[test]
fn the_passes_are_ended_before_the_graph_is_told() {
    type Way = fn(&mut Run<'_>);
    let ways: [(&str, Way); 2] = [
        ("a red end over unknown files", |run| {
            run.mark_red_unknown("t.unit");
        }),
        ("files that moved", |run| {
            run.take_back("t.unit", Why::Moved).unwrap();
        }),
    ];
    for (what, end) in ways {
        let case = only_the_graph();
        let graph = run_graphs::all(&case.checkout.home).unwrap().remove(0);
        let writes = graph.folder.join("1-write");
        case.told(
            Asks::All,
            || stopped(&case),
            |run| {
                let passes = store(&case);
                let before = marks(&passes);
                // Nobody can write into the graph until the marks are there, or for a while.
                let held = FileLock::exclusive(open_lock_file(&writes).unwrap()).unwrap();
                let first = std::thread::scope(|scope| {
                    let marked = scope.spawn(|| {
                        let held = held;
                        let until = Instant::now() + Duration::from_millis(500);
                        while marks(&passes) == before && Instant::now() < until {
                            std::thread::sleep(Duration::from_millis(2));
                        }
                        let marked = marks(&passes) != before;
                        drop(held);
                        marked
                    });
                    end(run);
                    marked.join().unwrap()
                });
                assert!(first, "{what}");
            },
        );
    }
}
