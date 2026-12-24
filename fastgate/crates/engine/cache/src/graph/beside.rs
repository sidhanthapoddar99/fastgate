//! The way from a run to its graph: a thread of its own, which no run waits for long.

use super::keeper::{Keeper, Written};
use super::row::Row;
use super::work::{Scope, Work};
use fastgate_graph::{Answer, Trouble};
use fastgate_store::{Home, ProjectId, run_graphs};
use fastgate_workspace::config::keys::global::RunGraph;
use fastgate_workspace::config::run_graph;
use std::collections::BTreeSet;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

/// A step takes a millisecond or two, and one that reaches the disk some more. A run that waited
/// this long once goes on without its graph.
const PATIENCE: Duration = Duration::from_secs(1);

/// Finds the graph when the first step needs it, so a run in which nothing runs opens none. It gives
/// the graph's folder and the number of the run.
pub type Opens = Box<dyn FnOnce() -> Result<(PathBuf, u64), String> + Send>;

/// Says one line about trouble with the graph where a person who looks for it finds it.
type Says = Box<dyn Fn(&str) + Send>;

enum Step {
    Start(Work),
    Red(Scope),
    Withdraw { check: bool, name: String },
    Finish(Vec<Row>),
}

type Job = (Step, mpsc::SyncSender<Written>);

/// The graph beside the passes of one run. Every copy leads to the same one.
#[derive(Clone)]
pub struct Beside {
    jobs: mpsc::Sender<Job>,
    /// Whether the run gave the graph up, because it took too long.
    given_up: Arc<AtomicBool>,
    says: Arc<Mutex<Says>>,
    patience: Duration,
}

impl Beside {
    /// `None` when the system starts no thread any more.
    pub fn new(opens: Opens, says: Says) -> Option<Self> {
        Self::within(PATIENCE, opens, says)
    }

    pub(super) fn within(patience: Duration, opens: Opens, says: Says) -> Option<Self> {
        let (jobs, todo) = mpsc::channel::<Job>();
        let says = Arc::new(Mutex::new(says));
        let told = Arc::clone(&says);
        let work = move || {
            let mut state = State::Closed(opens);
            for (step, done) in todo {
                // A run that no longer listens still wants its failures on the disk.
                let _ = done.send(state.take(step, &|line| say(&told, line)));
            }
        };
        let thread = std::thread::Builder::new().name("run-graph".into());
        thread.spawn(work).ok()?;
        Some(Self {
            jobs,
            given_up: Arc::default(),
            says,
            patience,
        })
    }

    /// Says that `work` is about to run. It is written before the first process starts.
    pub fn start(&self, work: &Work) {
        self.ask(Step::Start(work.clone()));
    }

    /// Says that a failure was seen in `scope`. It is on the disk on return, so that a person may be
    /// told.
    pub fn red(&self, scope: &Scope) {
        self.ask(Step::Red(scope.clone()));
    }

    /// Takes back every result of the target `name`, or of the `check` of a tool.
    pub fn withdraw(&self, check: bool, name: &str) {
        let name = name.to_owned();
        self.ask(Step::Withdraw { check, name });
    }

    /// Writes the results of a run and ends each start that has none. Gives for each of `rows`
    /// whether it was written, or why not.
    pub fn finish(&self, rows: Vec<Row>) -> Written {
        let names: Vec<_> = rows.iter().map(|row| row.work.scope.name.clone()).collect();
        self.ask(Step::Finish(rows)).unwrap_or_else(|| {
            let lost = |name| (name, Err("the run graph did not answer".into()));
            names.into_iter().map(lost).collect()
        })
    }

    /// `None` when the graph did not answer in time, now or before.
    fn ask(&self, step: Step) -> Option<Written> {
        let (done, answer) = mpsc::sync_channel(1);
        self.jobs.send((step, done)).ok()?;
        if self.given_up.load(Ordering::Relaxed) {
            return None;
        }
        let answer = answer.recv_timeout(self.patience);
        if answer.is_err() && !self.given_up.swap(true, Ordering::Relaxed) {
            say(
                &self.says,
                "the run graph did not answer in time, so the run goes on without it",
            );
        }
        answer.ok()
    }
}

/// Takes back every result of the targets and checks `names` in each graph of `project`, for a
/// process that outlives the one that ran them. It knows neither the files that they began with nor
/// the checkout.
pub fn withdraw_everywhere(home: &Home, project: &ProjectId, names: &BTreeSet<String>) {
    if names.is_empty() || run_graph(home.root()) == RunGraph::Off {
        return;
    }
    // A graph that can not be listed or read answers nobody either.
    let graphs = run_graphs::all(home).unwrap_or_default().into_iter();
    for graph in graphs.filter(|graph| graph.project.as_ref().is_none_or(|it| it == project)) {
        // The run of these is over, and no attempt is made here.
        let opens = move || Ok((graph.folder, 0));
        let Some(beside) = Beside::new(Box::new(opens), Box::new(|_| {})) else {
            return;
        };
        for name in names {
            for check in [false, true] {
                beside.withdraw(check, name);
            }
        }
    }
}

fn say(says: &Mutex<Says>, line: &str) {
    if let Ok(says) = says.lock() {
        says(line);
    }
}

enum State {
    Closed(Opens),
    Open(Box<Keeper>),
    /// The graph can not be used in this run, for the reason that a line said once.
    Gone(String),
}

impl State {
    fn take(&mut self, step: Step, say: &dyn Fn(&str)) -> Written {
        let names = step.names();
        let before = std::mem::replace(self, Self::Gone(String::new()));
        // A fault in the graph's code must not reach the run either.
        let taken = catch_unwind(AssertUnwindSafe(|| before.then(step, say)));
        let (after, written) = taken.unwrap_or_else(|_| {
            let why = "the run graph broke off";
            say(why);
            (Self::Gone(why.into()), None)
        });
        let written = written.unwrap_or_else(|| {
            let why = match &after {
                Self::Gone(why) => why.as_str(),
                _ => "the run graph was begun anew",
            };
            let lost = |name| (name, Err(why.to_owned()));
            names.into_iter().map(lost).collect()
        });
        *self = after;
        written
    }

    /// The state after `step`, and what became of its rows, where the graph took them.
    fn then(self, step: Step, say: &dyn Fn(&str)) -> (Self, Option<Written>) {
        let gone = |why: String| {
            say(&why);
            (Self::Gone(why), None)
        };
        let mut keeper = match self {
            // Nothing was told, so there is nothing to end.
            Self::Closed(opens) if step.is_an_empty_end() => {
                return (Self::Closed(opens), Some(Written::new()));
            }
            Self::Closed(opens) => {
                let opened = opens().and_then(|(folder, run)| {
                    Keeper::open(folder, run).map_err(|trouble| trouble.to_string())
                });
                match opened {
                    Ok(keeper) => Box::new(keeper),
                    Err(why) => return gone(why),
                }
            }
            Self::Open(keeper) => keeper,
            Self::Gone(why) => return (Self::Gone(why), None),
        };
        let again = step.once_more();
        let trouble = match step.run(&mut keeper) {
            Ok(written) => return (Self::Open(keeper), Some(written)),
            Err(trouble) => trouble,
        };
        if matches!(trouble, Trouble::Spoiled { .. }) {
            say(&format!("{trouble}, so it was begun anew"));
        }
        let mut keeper = match keeper.begin_anew(trouble) {
            Ok(keeper) => Box::new(keeper),
            Err(trouble) => return gone(trouble.to_string()),
        };
        // The new graph knows no start of this run, so only what stands by itself goes into it.
        match again.map(|again| again.run(&mut keeper)) {
            Some(Err(trouble)) => gone(trouble.to_string()),
            Some(Ok(_)) | None => (Self::Open(keeper), None),
        }
    }
}

impl Step {
    fn run(self, keeper: &mut Keeper) -> Answer<Written> {
        let none = |()| Written::new();
        match self {
            Self::Start(work) => keeper.start(&work).map(none),
            Self::Red(scope) => keeper.red(&scope).map(none),
            Self::Withdraw { check, name } => keeper.withdraw(check, &name).map(none),
            Self::Finish(rows) => keeper.finish(rows),
        }
    }

    fn is_an_empty_end(&self) -> bool {
        matches!(self, Self::Finish(rows) if rows.is_empty())
    }

    /// The same step for a graph that was begun anew, unless it needs what the old one held.
    fn once_more(&self) -> Option<Self> {
        match self {
            Self::Start(work) => Some(Self::Start(work.clone())),
            Self::Red(scope) => Some(Self::Red(scope.clone())),
            Self::Withdraw { check, name } => Some(Self::Withdraw {
                check: *check,
                name: name.clone(),
            }),
            Self::Finish(_) => None,
        }
    }

    fn names(&self) -> Vec<String> {
        match self {
            Self::Finish(rows) => rows.iter().map(|row| row.work.scope.name.clone()).collect(),
            _ => Vec::new(),
        }
    }
}
