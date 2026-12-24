//! The keys that do something in an opened run.

use super::Hint;
use crate::app::App;
use crate::app::act::{Act, By};
use crate::app::opened::{Opened, Pane, What};
use crate::model::shape::Shows;
use crate::shell::opened::InView;

pub(super) fn keys((app, run): (&App, &Opened), at: impl Fn(Act, &str, u8) -> Hint) -> Vec<Hint> {
    let read = run.log.read().is_some();
    let whole = run.pane == Pane::Whole;
    let mut hints = Vec::new();
    let in_view = InView::of(run, app.size);
    let shape = &app.scope.shape;
    let picture = in_view == InView::Picture;
    // In the time line they do what `Tab` does.
    if picture && shape.shows == Shows::Graph {
        hints.push(at(Act::Move(By::Rows(1)), "graph", 4));
    } else if read && !picture {
        hints.push(at(Act::Move(By::Rows(1)), "log", 4));
    }
    if run.targets().len() > 1 {
        hints.push(at(Act::Target(1), "target", 3));
    }
    if whole && let What::Run(of) = &run.what {
        hints.push(at(Act::Shape, name_of(app.turns_to()), 6));
        if in_view != InView::Log && shape.shows == Shows::Graph && of.graph.is_some() {
            let word = if shape.opens(&of.id) {
                "fold"
            } else {
                "unfold"
            };
            hints.push(at(Act::Folds, word, 8));
        }
    }
    if read && !run.failures().is_empty() {
        hints.push(at(Act::Failure(1), "failure", 1));
    }
    if read && !run.find.is_empty() {
        hints.push(at(Act::Match(1), "next match", 2));
    }
    if read {
        hints.push(at(Act::Find, "search", 5));
    }
    if whole && read {
        let (word, first) = if picture { ("log", 1) } else { ("log only", 8) };
        hints.push(at(Act::Enter, word, first));
    }
    hints.push(at(Act::Copy, "copy", 7));
    if run.run_id().is_some() {
        hints.push(at(Act::CopyId, "copy ID", 9));
    }
    let back = match (run.find.is_empty(), whole) {
        (false, _) => "clear search",
        (true, true) => "back",
        (true, false) => name_of(shape.shows),
    };
    hints.push(at(Act::Back, back, 0));
    hints.push(at(Act::Explain, "explain", 6));
    hints.push(at(Act::Quit, "quit", 2));
    hints
}

/// A picture of a run in the words of a key.
pub(super) fn name_of(shows: Shows) -> &'static str {
    match shows {
        Shows::TimeLine => "time line",
        Shows::Graph => "graph",
    }
}
