//! What a process that outlives a run tells the graphs in its place.

use super::*;
use fastgate_store::run_graphs::Place;
use fastgate_store::{Home, ProjectId};

fn graph_of(home: &Home, project: &ProjectId, dir: &str) -> PathBuf {
    let place = Place {
        project,
        common_git_dir: Path::new(dir),
        prefix: "",
    };
    place.make(home).expect("a folder")
}

/// A gate that ran out of memory had no time to end what it had begun. Only its own attempts end.
#[test]
fn a_run_that_was_stopped_says_nothing_for_and_nothing_against_a_result() {
    let mut case = Case::new();
    let (home, project) = (case.fixture.home.clone(), case.fixture.project.clone());
    case.graph = graph_of(&home, &project, "/one/.git");
    case.ran(1, "one", End::Green).unwrap();
    let green = case.answers("one");
    case.run(run_number("lost")).start(&case.work("one").0);
    assert_eq!(case.known("one").expect("the work").open.len(), 1);
    stopped_everywhere(&home, &project, "another");
    assert_eq!(case.known("one").expect("the work").open.len(), 1);
    assert!(case.answers("one").is_empty(), "nobody knows how it ends");
    stopped_everywhere(&home, &project, "lost");
    assert_eq!(case.known("one").expect("the work").open, []);
    assert_eq!(case.answers("one"), green);
}

/// A worker that was killed told nothing of its target, and what outlives it knows only the name.
#[test]
fn a_lost_run_takes_back_the_results_of_its_targets_in_every_graph_of_the_project() {
    let mut case = Case::new();
    let (home, project) = (case.fixture.home.clone(), case.fixture.project.clone());
    let other = ProjectId::explicit("other").unwrap();
    let folders = [
        (graph_of(&home, &project, "/one/.git"), false),
        (graph_of(&home, &project, "/clone/.git"), false),
        (graph_of(&home, &other, "/other/.git"), true),
    ];
    for (folder, _) in &folders {
        let graph = std::mem::replace(&mut case.graph, folder.clone());
        case.ran(1, "one", End::Green).unwrap();
        case.graph = graph;
    }
    withdraw_everywhere(&home, &project, &["t".to_owned()].into());
    for (folder, stays) in folders {
        case.graph = folder;
        assert_eq!(!case.answers("one").is_empty(), stays, "{:?}", case.graph);
    }
}

#[test]
fn the_number_of_a_run_is_that_of_its_name_alone() {
    assert_eq!(run_number("run-1"), run_number("run-1"));
    assert_ne!(run_number("run-1"), run_number("run-2"));
}
