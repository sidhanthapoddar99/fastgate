//! The thread that keeps one graph open for a run. It does what the run tells it, and it looks at
//! the run's questions when the run waits for nothing.

use super::beside::{Folder, Opens};
use super::keeper::{Keeper, anew};
use super::looking::{Before, Looked};
use super::numbers::Role;
use super::question::{List, Question, Reply, Written};
use super::row::{Over, Row};
use super::work::{Scope, Work};
use fastgate_graph::{Answer, Chosen, Trouble};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::mpsc;

pub(super) enum Step {
    Open,
    /// What the graph says to a question whose answer the run waits for and acts on.
    Answer(Box<Question>),
    /// Batch lookup of many questions (e.g. per-program passes) in one graph read.
    Answers(Vec<Question>),
    /// Whether the results that the run was given still count, all from one moment.
    Accept(Vec<Chosen>),
    /// What a result found.
    Names(List),
    Start(Work),
    Starts(Vec<Work>),
    Red(Scope),
    Reds(Vec<Scope>),
    Withdraw {
        check: bool,
        name: String,
    },
    Finish(Vec<Row>),
    /// Every process below the share of the machine is gone. They were stopped and saw no failure.
    Stopped,
    Word(Vec<u8>),
    Here(Over, Vec<Work>),
}

/// What a step gives back.
pub(super) enum Said {
    Looked(Looked),
    LookedMany(Vec<Looked>),
    Accepted(Vec<bool>),
    Names(Option<Vec<(Role, String)>>),
    Written(Vec<Written>),
}

pub(super) type Job = (Step, mpsc::SyncSender<Said>);

/// The thread of one graph with all that it keeps.
pub(super) struct Desk {
    state: State,
    say: Box<dyn Fn(&str) + Send>,
}

impl Desk {
    pub(super) fn new(opens: Opens, say: Box<dyn Fn(&str) + Send>) -> Self {
        Self {
            state: State::Closed(opens),
            say,
        }
    }

    pub(super) fn work(&mut self, todo: &mpsc::Receiver<Job>) {
        for (step, done) in todo {
            // A run that no longer listens still wants its failures on the disk.
            let _ = done.send(self.step(step));
        }
    }

    fn step(&mut self, step: Step) -> Said {
        match step {
            Step::Answer(question) => Said::Looked(self.state.look(&question, None, &self.say)),
            Step::Answers(questions) => {
                Said::LookedMany(self.state.look_many(&questions, &self.say))
            }
            Step::Accept(chosen) => {
                let accept = |keeper: &mut Keeper| keeper.accept(&chosen);
                let accepted = self.state.with(Folder::IfThere, &self.say, accept);
                Said::Accepted(accepted.and_then(Result::ok).unwrap_or_default())
            }
            Step::Names(list) => {
                let names = |keeper: &mut Keeper| keeper.names(list);
                let names = self.state.with(Folder::IfThere, &self.say, names);
                Said::Names(names.and_then(Result::ok).flatten())
            }
            step => {
                let names = step.names();
                let written = self.state.take(step, &self.say);
                Said::Written(written.unwrap_or_else(|why| Written::lost(names, &why)))
            }
        }
    }
}

enum State {
    Closed(Opens),
    Open(Box<Keeper>),
    /// The graph can not be used in this run, for the reason that a line said once.
    Gone(String),
}

impl State {
    /// Does `step`, or says why the graph did not take it.
    fn take(&mut self, step: Step, say: &dyn Fn(&str)) -> Result<Vec<Written>, String> {
        let folder = match &step {
            // Nothing was told, so there is nothing to end.
            Step::Finish(rows) if rows.is_empty() && matches!(self, Self::Closed(_)) => {
                return Ok(Vec::new());
            }
            Step::Open | Step::Stopped | Step::Word(_) | Step::Here(..) => Folder::IfThere,
            _ => Folder::Made,
        };
        let again = step.once_more();
        let done = self.with(folder, say, |keeper| step.run(keeper));
        // Where there is no graph, a step that makes none has nothing to do.
        let done = done.unwrap_or_else(|| Ok(Vec::new()));
        // The new graph knows no start of this run, so only what stands by itself goes into it.
        if let (Err(why), Some(again)) = (&done, again)
            && why == ANEW
        {
            self.with(folder, say, |keeper| again.run(keeper));
        }
        done
    }

    /// What the graph knows of `work` now.
    fn before(&mut self, work: &Work, say: &dyn Fn(&str)) -> Before {
        let found = self.with(Folder::IfThere, say, |keeper| keeper.before(work));
        match found {
            None => Before::NoGraph,
            Some(Ok(before)) => before,
            Some(Err(why)) => Before::Lost(why),
        }
    }

    /// What the graph says to `question`, from `before` where the run has written of its work since.
    fn look(&mut self, question: &Question, before: Option<Before>, say: &dyn Fn(&str)) -> Looked {
        let before = before.unwrap_or_else(|| self.before(&question.work, say));
        let looked = match before {
            Before::NoGraph => {
                return Looked::Said(Reply::Unproved("there is no run graph yet".into()));
            }
            Before::Lost(why) => Err(why),
            Before::Known(known, life) => {
                let look = |keeper: &mut Keeper| keeper.look(question, known, life);
                let looked = self.with(Folder::IfThere, say, look);
                looked.unwrap_or_else(|| Err(ANEW.to_owned()))
            }
        };
        looked.unwrap_or_else(|why| Looked::Said(Reply::Unknown(why)))
    }

    /// Batch version of [`Self::look`] for many questions in one graph lookup.
    fn look_many(&mut self, questions: &[Question], say: &dyn Fn(&str)) -> Vec<Looked> {
        if questions.is_empty() {
            return Vec::new();
        }
        let works: Vec<_> = questions.iter().map(|q| q.work.clone()).collect();
        let looked = self.with(Folder::IfThere, say, |keeper| {
            let known = keeper.before_many(&works)?;
            let life = keeper.life;
            questions
                .iter()
                .zip(known)
                .map(|(q, k)| keeper.look(q, k.map(Box::new), life))
                .collect::<Answer<Vec<_>>>()
        });
        match looked {
            None => (0..questions.len())
                .map(|_| Looked::Said(Reply::Unproved("there is no run graph yet".into())))
                .collect(),
            Some(Ok(results)) => results,
            Some(Err(why)) => (0..questions.len())
                .map(|_| Looked::Said(Reply::Unknown(why.clone())))
                .collect(),
        }
    }

    /// Runs `step` with the graph, which it opens before. After trouble it is begun anew, and then
    /// `step` has not been done. `None` when there is no graph and `folder` lets nobody make it.
    fn with<T>(
        &mut self,
        folder: Folder,
        say: &dyn Fn(&str),
        step: impl FnOnce(&mut Keeper) -> Answer<T>,
    ) -> Option<Result<T, String>> {
        let before = std::mem::replace(self, Self::Gone(String::new()));
        // A fault in the graph's code must not reach the run either.
        let done = catch_unwind(AssertUnwindSafe(|| before.done(folder, say, step)));
        let (after, done) = done.unwrap_or_else(|_| {
            let why = "the run graph broke off".to_owned();
            say(&why);
            (Self::Gone(why.clone()), Some(Err(why)))
        });
        *self = after;
        done
    }

    /// The state after `step`, and what it gave.
    fn done<T>(
        self,
        folder: Folder,
        say: &dyn Fn(&str),
        step: impl FnOnce(&mut Keeper) -> Answer<T>,
    ) -> (Self, Option<Result<T, String>>) {
        let gone = |why: String| {
            say(&why);
            (Self::Gone(why.clone()), Some(Err(why)))
        };
        let mut keeper = match self {
            Self::Open(keeper) => keeper,
            Self::Gone(why) => return (Self::Gone(why.clone()), Some(Err(why))),
            Self::Closed(mut opens) => match opens(folder) {
                Ok(None) => return (Self::Closed(opens), None),
                Ok(Some(found)) => match Keeper::open(found, say) {
                    Ok(keeper) => Box::new(keeper),
                    Err(trouble) => return gone(trouble.to_string()),
                },
                Err(why) => return gone(why),
            },
        };
        let trouble = match step(&mut keeper) {
            Ok(done) => return (Self::Open(keeper), Some(Ok(done))),
            // What speaks against a result goes into the room that is kept for it.
            Err(trouble) if trouble.is_full() => {
                let why = trouble.to_string();
                if !std::mem::replace(&mut keeper.full, true) {
                    say(&why);
                }
                return (Self::Open(keeper), Some(Err(why)));
            }
            Err(trouble) => trouble,
        };
        if matches!(trouble, Trouble::Spoiled { .. }) {
            say(&anew(&trouble));
        }
        match keeper.begin_anew(trouble) {
            Ok(keeper) => (Self::Open(Box::new(keeper)), Some(Err(ANEW.to_owned()))),
            Err(trouble) => gone(trouble.to_string()),
        }
    }
}

const ANEW: &str = "the run graph was begun anew";

impl Step {
    fn run(self, keeper: &mut Keeper) -> Answer<Vec<Written>> {
        let none = |()| Vec::new();
        match self {
            // To have it open is all.
            Self::Open | Self::Answer(_) | Self::Answers(_) | Self::Accept(_) | Self::Names(_) => {
                Ok(Vec::new())
            }
            Self::Start(work) => keeper.start(&work).map(none),
            Self::Starts(works) => keeper.starts(&works).map(none),
            Self::Red(scope) => keeper.red(&scope).map(none),
            Self::Reds(scopes) => keeper.reds(&scopes).map(none),
            Self::Withdraw { check, name } => keeper.withdraw(check, &name).map(none),
            Self::Finish(rows) => keeper.finish(rows),
            Self::Stopped => keeper.stopped().map(none),
            Self::Word(waiting) => keeper.word(&waiting).map(none),
            Self::Here(over, works) => keeper.here(&over, &works).map(none),
        }
    }

    /// The same step for a graph that was begun anew, unless it needs what the old one held.
    fn once_more(&self) -> Option<Self> {
        match self {
            Self::Start(work) => Some(Self::Start(work.clone())),
            Self::Starts(works) => Some(Self::Starts(works.clone())),
            Self::Red(scope) => Some(Self::Red(scope.clone())),
            Self::Reds(scopes) => Some(Self::Reds(scopes.clone())),
            Self::Withdraw { check, name } => Some(Self::Withdraw {
                check: *check,
                name: name.clone(),
            }),
            _ => None,
        }
    }

    fn names(&self) -> Vec<String> {
        match self {
            Self::Finish(rows) => rows.iter().map(|row| row.work.scope.name.clone()).collect(),
            _ => Vec::new(),
        }
    }
}
