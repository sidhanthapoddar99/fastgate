//! The daily clean-up of the run graphs, and the fold after an answer. A graph only saves work, so
//! one that is missed costs a run and never an answer. That is why it goes by itself, and a project
//! does not.

use crate::holds;
use crate::removal::{self, Swept};
use fastgate_graph::{Answer, Graph, RunGraph};
use fastgate_store::run_graphs::{self, Kept};
use fastgate_store::{Home, ProjectId};
use std::io;
use std::path::Path;
use std::time::{Duration, Instant, SystemTime};

const DAY: Duration = Duration::from_secs(24 * 60 * 60);
/// How long it stays when its repository is gone, or when it does not say whose it is. A disk that
/// is not mounted looks as if everything on it were gone.
const GONE: Duration = DAY.saturating_mul(7);
/// How long a clean-up waits for whoever writes into a graph, which takes a moment.
const PATIENCE: Duration = Duration::from_millis(500);
/// A graph up to this size is not looked at for how much of it is old. It costs nobody much room.
const SMALL: u64 = 1 << 20;

/// Removes those that nobody needs, as far as it comes until then, and begins those anew that hold
/// far too much. A graph that no run used stays for a day more than `kept`, how long its results are
/// good. The caller holds the turn of removals.
pub(crate) fn sweep(
    home: &Home,
    (now, kept): (SystemTime, Duration),
    until: Instant,
    swept: &mut Swept,
) {
    let listed = run_graphs::aside(home).and_then(|left| Ok((left, run_graphs::all(home)?)));
    let (left, all) = match listed {
        Ok(listed) => listed,
        Err(e) => return swept.failed.push(format!("the run graphs: {e}")),
    };
    for folder in left {
        swept.delete(&folder, until);
    }
    for graph in all.iter().filter(|graph| is_old(graph, now, kept)) {
        if swept.more {
            return;
        }
        // In one step, so that nobody opens a half of it.
        let move_it = || {
            // A run may have come since the graphs were listed.
            let still = is_old(&graph.again(), now, kept);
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
    let stay = all.iter().filter(|graph| graph.folder.is_dir());
    swept.anew += begin_outgrown(stay, until);
}

/// Begins each of `graphs` anew that has outgrown what its newest results need, and gives how many
/// those were. The largest come first, so one that goes on growing gets its turn, and a look that
/// began comes to its end. One that the time does not reach waits for another day and is no work that
/// is left, because a look at a graph that stays as it is brings nobody further.
fn begin_outgrown<'g>(graphs: impl Iterator<Item = &'g Kept>, until: Instant) -> usize {
    let sized = graphs.map(|graph| (Graph::size(&graph.folder), &graph.folder));
    let mut large: Vec<_> = sized.filter(|(size, _)| *size > SMALL).collect();
    large.sort_unstable_by(|one, other| other.cmp(one));
    let in_time = large.iter().take_while(|_| Instant::now() < until);
    // Trouble with a graph is for the next run that writes into it, which says it.
    let anew = |folder: &Path| begin_if_outgrown(folder).unwrap_or(false);
    in_time.filter(|(_, folder)| anew(folder)).count()
}

fn begin_if_outgrown(folder: &Path) -> Answer<bool> {
    let mut graph = Graph::open(folder)?;
    // Runs may write into it meanwhile. It only grows by that.
    if !graph.has_outgrown()? {
        return Ok(false);
    }
    graph.begin_anew(PATIENCE).map(|new| new.is_some())
}

/// Folds the long logs of the graphs of `project`, for a command that gave its answer. A fold always
/// comes to its end, because one that is broken off begins anew after the next answer, and on a disk
/// that is too slow for it the log would only grow.
pub fn fold(home: &Home, project: &ProjectId) {
    let all = run_graphs::all(home).unwrap_or_default().into_iter();
    let own = all.filter(|graph| graph.project.as_ref() == Some(project));
    for graph in own.filter(|graph| Graph::is_long(&graph.folder)) {
        let graph = Graph::open(&graph.folder);
        // Trouble with a graph is for the next run that writes into it, which says it.
        let _ = graph.and_then(|mut graph| graph.fold(&|| false));
    }
}

/// What the graphs of `project` take that a [`sweep`] removes, `None` when that is not known.
pub fn unused(home: &Home, project: &ProjectId, kept: Duration) -> Option<u64> {
    let now = SystemTime::now();
    let mut all = run_graphs::all(home).ok()?;
    all.retain(|graph| graph.project.as_ref() == Some(project) && is_old(graph, now, kept));
    holds::all_taken(Some(all.into_iter().map(|graph| graph.folder).collect()))
}

/// Runs `step` while no run writes into the graph in `folder`, or gives `None` when somebody goes on
/// writing. What a run writes while the folder goes away would be lost, a failure too.
pub(crate) fn while_still<T>(folder: &Path, step: impl FnOnce() -> T) -> io::Result<Option<T>> {
    Graph::while_still(folder, PATIENCE, step).map_err(io::Error::other)
}

/// Whether nobody needs it. A time that is not known, or lies ahead, is no reason.
fn is_old(graph: &Kept, now: SystemTime, kept: Duration) -> bool {
    let age = graph.used.and_then(|used| now.duration_since(used).ok());
    let stays = match graph.project.is_none() || graph.is_gone() {
        true => GONE,
        false => kept + DAY,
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
