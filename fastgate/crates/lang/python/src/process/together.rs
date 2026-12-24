//! pytest processes that run at the same time. Each is judged the moment it ends, so a run can act
//! on what one showed while the others still run.

use super::child::{Done, Ended, Ready};
use super::{Bench, Job, Ran, cannot};
use fastgate_base::fs::atomic;
use fastgate_run::CaseResult;
use fastgate_run::events::Events;
use fastgate_run::process::clock;
use std::path::PathBuf;
use std::thread::{Scope, ScopedJoinHandle};
use std::time::Duration;

/// How often the results are read while the processes run.
const LOOK: Duration = Duration::from_millis(20);

/// Decides over the processes of a run while they run. A process is named by its place: the jobs
/// come first, in their order, and then each one that was added.
pub(crate) trait Watch {
    /// A process ended. The job this gives starts in its place, and none of its cases are `live`.
    fn ended(&mut self, _place: usize, _ran: &Ran) -> Option<Job> {
        None
    }

    /// The files after which a process that still runs is to end, once that is known. With an empty
    /// list it ends after its present case. Its teardowns run both ways, so it leaves nothing behind
    /// that the next process would meet. Asked after each read of its results, and a later answer
    /// replaces one before it. Only a job that `stops` can be told.
    fn until(&mut self, _place: usize, _ran: &Ran) -> Option<Vec<String>> {
        None
    }

    /// The job this gives starts beside the processes that run, in the place of one that ended, and
    /// its cases are `live`. Asked after each look at all of them.
    fn more(&mut self, _all: &mut [&mut Ran]) -> Option<Job> {
        None
    }

    /// The failures that nothing can explain away any more, each once. Asked after `ended` and
    /// `until`, so a run tells them while its processes still run.
    fn told(&mut self) -> Vec<CaseResult> {
        Vec::new()
    }
}

/// Every process runs to its end.
pub(super) struct Wait;

impl Watch for Wait {}

/// What a process reported and what it printed.
pub(super) type Left = (Ran, fastgate_diag::Result<String>);

struct Child<'scope> {
    events: Events,
    ran: Ran,
    thread: Option<ScopedJoinHandle<'scope, Done>>,
    /// Its cases are handed on the moment they end well.
    live: bool,
    /// The file that tells the process where to end, and what it was told.
    ends: Option<PathBuf>,
    told: Option<Vec<String>>,
    printed: fastgate_diag::Result<String>,
}

impl Child<'_> {
    /// Reads what the process reported since the last look, and judges it when it has ended.
    fn look(
        &mut self,
        place: usize,
        live: &mut dyn FnMut(CaseResult),
        watch: &mut dyn Watch,
    ) -> Option<Job> {
        let live: &mut dyn FnMut(_) = if self.live { live } else { &mut |_| {} };
        // Asked before the results are read, so a process that is over has all of them read.
        if let Some(thread) = self.thread.take_if(|thread| thread.is_finished()) {
            let stopped = |_| Err(cannot(&"its thread stopped"));
            self.close(thread.join().unwrap_or_else(stopped), live);
            let more = watch.ended(place, &self.ran);
            watch.told().into_iter().for_each(live);
            return more;
        }
        if self.thread.is_some() {
            let Self { events, ran, .. } = self;
            // Every later call gives a fault again, so it is judged at the end.
            let _ = events.more(&mut |event| ran.take(event, live));
            self.tell(place, watch);
            watch.told().into_iter().for_each(live);
        }
        None
    }

    fn tell(&mut self, place: usize, watch: &mut dyn Watch) {
        let until = watch.until(place, &self.ran);
        let Some(ends) = &self.ends else {
            return;
        };
        if until.is_some() && until != self.told {
            // A process that cannot be told runs on to its own end, which costs time alone.
            let list = serde_json::to_vec(&until).unwrap_or_default();
            let _ = atomic::write_unflushed(ends, &list);
            self.told = until;
        }
    }

    fn close(&mut self, done: Done, live: &mut dyn FnMut(CaseResult)) {
        let ended = match done {
            Ok((ended, printed)) => {
                self.printed = Ok(printed);
                ended
            }
            Err(why) => {
                self.printed = Err(why);
                Ended::default()
            }
        };
        self.ran.finish(&mut self.events, ended, live);
    }
}

/// What every process of a run starts with.
#[derive(Clone, Copy)]
pub(super) struct Start<'a> {
    pub bench: &'a Bench<'a>,
    /// Each process has a tree of its own.
    pub beside: bool,
}

impl<'a> Start<'a> {
    fn child<'scope>(self, scope: &'scope Scope<'scope, '_>, ready: Ready) -> Child<'scope>
    where
        'a: 'scope,
    {
        let Bench { ctx, until, .. } = self.bench;
        let (launcher, folder) = (ctx.launcher, ctx.folder);
        let cwd = ctx.run.cwd.as_deref().unwrap_or(ctx.root);
        let left = until.saturating_duration_since(clock::now());
        let events = Events::follow(&ready.events).telling(launcher.running());
        let ends = ready.ends.clone();
        let mut ran = Ran::default();
        ran.claims.clone_from(&ready.claims);
        let copy = self.bench.workers.map(|w| &w.binding);
        let thread = scope.spawn(move || match self.beside {
            true => ready.beside(launcher, folder, cwd, left, copy),
            false => ready.alone(launcher, left),
        });
        Child {
            events,
            ran,
            thread: Some(thread),
            live: true,
            ends,
            told: None,
            printed: Ok(String::new()),
        }
    }

    /// Starts every process and waits until all have ended, those that `watch` adds too.
    pub(super) fn all(
        self,
        ready: Vec<Ready>,
        live: &mut dyn FnMut(CaseResult),
        watch: &mut dyn Watch,
    ) -> fastgate_diag::Result<Vec<Left>> {
        std::thread::scope(|scope| {
            let start = |ready| self.child(scope, ready);
            let mut children: Vec<_> = ready.into_iter().map(start).collect();
            while children.iter().any(|child| child.thread.is_some()) {
                std::thread::sleep(LOOK);
                let mut place = 0;
                while place < children.len() {
                    let more = children[place].look(place, live, watch);
                    // A job that cannot be written down is not started. Nothing counts on it.
                    let more = more.and_then(|job| self.bench.ready(&job).ok());
                    children.extend(more.map(start).map(|child| Child {
                        live: false,
                        ..child
                    }));
                    place += 1;
                }
                let mut all: Vec<_> = children.iter_mut().map(|child| &mut child.ran).collect();
                if let Some(job) = watch.more(&mut all) {
                    // No other process has its files any more, so without it the run is broken.
                    children.push(start(self.bench.ready(&job)?));
                }
            }
            let left = children.into_iter();
            Ok(left.map(|child| (child.ran, child.printed)).collect())
        })
    }
}
