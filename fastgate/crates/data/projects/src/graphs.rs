//! The daily removal of run graphs that nobody needs. A graph only saves work, so one that is
//! missed costs a run and never an answer. That is why it goes by itself, and a project does not.

use crate::removal::{self, Swept};
use fastgate_store::Home;
use fastgate_store::run_graphs::{self, Kept};
use std::path::Path;
use std::time::{Duration, Instant, SystemTime};

const DAY: Duration = Duration::from_secs(24 * 60 * 60);
/// How long a graph stays that no run has used.
const UNUSED: Duration = DAY.saturating_mul(90);
/// How long it stays when its repository is gone, or when it does not say whose it is. A disk that
/// is not mounted looks as if everything on it were gone.
const GONE: Duration = DAY.saturating_mul(7);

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
        match removal::move_aside(&graph.folder) {
            Ok(aside) => {
                swept.graphs += 1;
                swept.delete(&aside, until);
            }
            Err(e) => swept
                .failed
                .push(format!("{}: {e}", graph.folder.display())),
        }
    }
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
