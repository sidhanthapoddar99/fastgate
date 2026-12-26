//! The way from a run to its graph: a thread of its own, which no run waits for long.

use super::desk::{Await, Desk, Job, Said, Step};
use super::question::{Question, Reply, Written};
use super::row::{Over, Row};
use super::work::{RunNumbers, Scope, Work};
use fastgate_store::{Home, ProjectId, run_graphs};
use fastgate_workspace::config::keys::global::RunGraph;
use fastgate_workspace::config::run_graph;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

/// A step takes a millisecond or two, and one that reaches the disk some more. A run that waited
/// this long once goes on without its graph.
const PATIENCE: Duration = Duration::from_secs(1);

/// As [`PATIENCE`], for a graph that decides. A run that goes on without it starts everything, which
/// takes longer than any wait here.
const DECIDING: Duration = Duration::from_secs(10);

/// Finds the graph when the first step needs it, so a run in which nothing is asked opens none. A
/// step that only asks makes no folder, and gets `None` where there is none.
pub type Opens = Box<dyn FnMut(Folder) -> Result<Option<Found>, String> + Send>;

/// The graph that a run found for itself.
pub struct Found {
    pub folder: PathBuf,
    pub numbers: RunNumbers,
    pub masks: Masks,
}

/// Gives a name as anybody may read it, when a part of it can be a secret.
pub type Masks = Box<dyn Fn(&str) -> Option<String> + Send>;

/// What a step needs of the graph's folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Folder {
    IfThere,
    Made,
}

/// Says one line about trouble with the graph where a person who looks for it finds it.
type Says = Box<dyn Fn(&str) + Send>;

/// The graph beside the passes of one run. Every copy leads to the same one.
#[derive(Clone)]
pub struct Beside {
    jobs: mpsc::Sender<Job>,
    /// Whether the run gave the graph up, because it took too long.
    given_up: Arc<AtomicBool>,
    /// Whether the run has started anything.
    started: Arc<AtomicBool>,
    says: Arc<Mutex<Says>>,
    patience: Duration,
}

impl Beside {
    /// `None` when the system starts no thread any more.
    pub fn new(opens: Opens, says: Says) -> Option<Self> {
        Self::within(PATIENCE, opens, says)
    }

    /// As [`Self::new`], for a run that acts on what the graph says.
    pub fn deciding(opens: Opens, says: Says) -> Option<Self> {
        Self::within(DECIDING, opens, says)
    }

    pub(super) fn within(patience: Duration, opens: Opens, says: Says) -> Option<Self> {
        let (jobs, todo) = mpsc::channel::<Job>();
        let says = Arc::new(Mutex::new(says));
        let started = Arc::new(AtomicBool::new(false));
        let told = Arc::clone(&says);
        let say_so = Box::new(move |line: &str| say(&told, line));
        let mut desk = Desk::new(opens, Arc::clone(&started), say_so);
        let thread = std::thread::Builder::new().name("run-graph".into());
        thread.spawn(move || desk.work(&todo)).ok()?;
        Some(Self {
            jobs,
            given_up: Arc::default(),
            started,
            says,
            patience,
        })
    }

    /// Opens the graph meanwhile, for the questions that will come.
    pub fn prepare(&self) {
        self.send(Step::Open);
    }

    /// Asks what the graph would have done about a work. No run waits for the reply before
    /// [`Self::replies`].
    pub fn look(&self, question: Question) {
        self.send(Step::Look(Box::new(question)));
    }

    /// The reply to the last question about each work, by the name of its target or check.
    pub fn replies(&self) -> BTreeMap<String, Reply> {
        // The thread needs a moment to hand over what it has.
        let until = Instant::now() + self.patience / 2;
        let Some(Said::Replies(replies)) = self.ask(Step::Replies(until)) else {
            return BTreeMap::new();
        };
        let wait = |reply| match reply {
            Await::Here(reply) => reply,
            Await::Later(comes) => {
                let left = until.saturating_duration_since(Instant::now());
                let late = |_| Reply::Unknown("its files were not all compared in time".into());
                comes.recv_timeout(left).unwrap_or_else(late)
            }
        };
        let replies = replies.into_iter();
        replies.map(|(scope, it)| (scope.name, wait(it))).collect()
    }

    /// Says that `work` is about to run. It is written before the first process starts.
    pub fn start(&self, work: &Work) {
        self.started.store(true, Ordering::SeqCst);
        self.ask(Step::Start(work.clone()));
    }

    /// Says that each of `works` is about to run, in one write to the graph.
    pub fn starts(&self, works: &[Work]) {
        if works.is_empty() {
            return;
        }
        self.started.store(true, Ordering::SeqCst);
        self.ask(Step::Starts(works.to_vec()));
    }

    /// Says that a failure was seen in `scope`. It is on the disk on return, so that a person may be
    /// told.
    pub fn red(&self, scope: &Scope) {
        self.ask(Step::Red(scope.clone()));
    }

    /// Records failures for all of `scopes` in one write to the graph.
    pub fn reds(&self, scopes: &[Scope]) {
        if scopes.is_empty() {
            return;
        }
        self.ask(Step::Reds(scopes.to_vec()));
    }

    /// Takes back every result of the target `name`, or of the `check` of a tool.
    pub fn withdraw(&self, check: bool, name: &str) {
        let name = name.to_owned();
        self.ask(Step::Withdraw { check, name });
    }

    /// Writes the results of a run and ends each start that has none. Gives for each of `rows` what
    /// became of it.
    pub fn finish(&self, rows: Vec<Row>) -> Vec<Written> {
        let names: Vec<_> = rows.iter().map(|row| row.work.scope.name.clone()).collect();
        match self.ask(Step::Finish(rows)) {
            Some(Said::Written(written)) => written,
            _ => Written::lost(names, "the run graph did not answer"),
        }
    }

    /// Writes a green that waited, which the process that ran it left as bytes. All that it waited
    /// for has ended well.
    pub fn word(&self, waiting: Vec<u8>) {
        self.ask(Step::Word(waiting));
    }

    /// Says that a run in the checkout of `over`, whose files these are, used `works` last, whether
    /// it ran them or took their results over. That gives no result a new age.
    pub fn here(&self, over: Over, works: Vec<Work>) {
        self.ask(Step::Here(over, works));
    }

    /// Hands `step` over and waits for nothing.
    fn send(&self, step: Step) {
        let (done, _) = mpsc::sync_channel(1);
        // A thread that is gone has said why.
        let _ = self.jobs.send((step, done));
    }

    /// `None` when the graph did not answer in time, now or before.
    pub(super) fn ask(&self, step: Step) -> Option<Said> {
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

/// Whether any graph of `project` may answer a run on this machine.
pub(crate) fn may_answer(home: &Home, project: &ProjectId) -> bool {
    run_graph(home.root()) == RunGraph::Decide
        && run_graphs::all(home)
            .unwrap_or_default()
            .iter()
            .any(|graph| graph.project.as_ref().is_none_or(|it| it == project))
}

/// Takes back every result of the targets and checks `names` in each graph of `project`, for a
/// process that outlives the one that ran them. It knows neither the files that they began with nor
/// the checkout.
pub fn withdraw_everywhere(home: &Home, project: &ProjectId, names: &BTreeSet<String>) {
    if names.is_empty() {
        return;
    }
    // No attempt is made here, so no run is named.
    in_each_graph((home, project), "", |beside| {
        for name in names {
            for check in [false, true] {
                beside.withdraw(check, name);
            }
        }
    });
}

/// Ends the attempts that were left without an end below the share of the machine that the run
/// `holder` had, in each graph of `project`. It is for a process that outlives them and knows two
/// things: they were stopped, and nothing of them had failed. They say nothing then, neither for a
/// result from before nor against one.
pub fn stopped_everywhere(home: &Home, project: &ProjectId, holder: &str) {
    in_each_graph((home, project), holder, |beside| {
        beside.ask(Step::Stopped);
    });
}

fn in_each_graph((home, project): (&Home, &ProjectId), holder: &str, tell: impl Fn(&Beside)) {
    if run_graph(home.root()) == RunGraph::Off {
        return;
    }
    // A graph that can not be listed or read answers nobody either.
    let graphs = run_graphs::all(home).unwrap_or_default().into_iter();
    for graph in graphs.filter(|graph| graph.project.as_ref().is_none_or(|it| it == project)) {
        let numbers = RunNumbers::new(holder, holder);
        // It writes no name but those of targets, which the config holds.
        let found = move || Found {
            folder: graph.folder.clone(),
            numbers,
            masks: Box::new(|_| None),
        };
        let opens = move |_| Ok(Some(found()));
        if let Some(beside) = Beside::new(Box::new(opens), Box::new(|_| {})) {
            tell(&beside);
        }
    }
}

fn say(says: &Mutex<Says>, line: &str) {
    if let Ok(says) = says.lock() {
        says(line);
    }
}
