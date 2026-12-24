//! The daily removal of run graphs that nobody needs. A graph only saves work, so one that is
//! missed costs a run and never an answer. That is why it goes by itself, and a project does not.

use crate::removal::{self, Swept};
use fastgate_graph::{Answer, Folded, Graph, RunGraph};
use fastgate_store::run_graphs::{self, Kept};
use fastgate_store::{Home, ProjectId};
use std::io;
use std::path::Path;
use std::time::{Duration, Instant, SystemTime};

const DAY: Duration = Duration::from_secs(24 * 60 * 60);
/// How long a graph stays that no run has used.
const UNUSED: Duration = DAY.saturating_mul(90);
/// How long it stays when its repository is gone, or when it does not say whose it is. A disk that
/// is not mounted looks as if everything on it were gone.
const GONE: Duration = DAY.saturating_mul(7);
/// How long a removal waits for whoever writes into a graph, which takes a moment.
const PATIENCE: Duration = Duration::from_millis(500);

/// Removes them as far as it comes until then. The caller holds the turn of removals.
pub(crate) fn sweep(home: &Home, now: SystemTime, until: Instant, swept: &mut Swept) {
    let listed = run_graphs::aside(home).and_then(|left| Ok((left, run_graphs::all(home)?)));
    let (left, all) = match listed {
        Ok(listed) => listed,
        Err(e) => return swept.failed.push(format!("the run graphs: {e}")),
    };
    for folder in left {
        swept.delete(&folder, until);
    }
    for graph in all.iter().filter(|graph| is_old(graph, now)) {
        if swept.more {
            return;
        }
        // In one step, so that nobody opens a half of it.
        let move_it = || {
            // A run may have come since the graphs were listed.
            let still = is_old(&graph.again(), now);
            still.then(|| removal::move_aside(&graph.folder))
        };
        match while_still(&graph.folder, move_it) {
            Ok(Some(Some(Ok(aside)))) => {
                swept.graphs += 1;
                swept.delete(&aside, until);
            }
            // Somebody is at it, so it is needed after all.
            Ok(None | Some(None)) => {}
            Ok(Some(Some(Err(e)))) | Err(e) => swept
                .failed
                .push(format!("{}: {e}", graph.folder.display())),
        }
    }
}

/// Folds the long logs of the graphs of `project`, for a command that gave its answer, until the time
/// is up. Gives how many of them had outgrown what their newest results need and were begun anew.
pub fn fold(home: &Home, project: &ProjectId, until: Instant) -> usize {
    let all = run_graphs::all(home).unwrap_or_default().into_iter();
    let own = all.filter(|graph| graph.project.as_ref() == Some(project));
    let long = own.filter(|graph| Graph::is_long(&graph.folder));
    // Trouble with a graph is for the next run that writes into it, which says it.
    let anew = |graph: &Kept| fold_one(&graph.folder, until).unwrap_or(false);
    long.filter(anew).count()
}

fn fold_one(folder: &Path, until: Instant) -> Answer<bool> {
    let mut graph = Graph::open(folder)?;
    let folded = graph.fold(&|| Instant::now() >= until)?;
    if folded != Folded::Done || !graph.has_outgrown()? {
        return Ok(false);
    }
    graph.begin_anew().map(|_| true)
}

/// Runs `step` while no run writes into the graph in `folder`, or gives `None` when somebody goes on
/// writing. What a run writes while the folder goes away would be lost, a failure too.
pub(crate) fn while_still<T>(folder: &Path, step: impl FnOnce() -> T) -> io::Result<Option<T>> {
    Graph::while_still(folder, PATIENCE, step).map_err(io::Error::other)
}

/// Whether nobody needs it. A time that is not known, or lies ahead, is no reason.
fn is_old(graph: &Kept, now: SystemTime) -> bool {
    let age = graph.used.and_then(|used| now.duration_since(used).ok());
    let stays = match graph.project.is_none() || graph.is_gone() {
        true => GONE,
        false => UNUSED,
    };
    age.is_some_and(|age| age > stays)
}

impl Swept {
    fn delete(&mut self, folder: &Path, until: Instant) {
        match removal::delete(folder, Some(until)) {
            Ok(whole) => self.more |= !whole,
            Err(fault) => self.failed.push(fault.cause),
        }
    }
}
