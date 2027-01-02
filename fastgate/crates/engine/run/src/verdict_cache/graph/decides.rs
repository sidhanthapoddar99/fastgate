//! A check runs unless the graph can prove its result over the same inputs.

use super::super::Run;
use super::super::checks;
use super::super::decide::Looked;
use super::super::narrowed::{Builds, Place};
use fastgate_cache::Unkeyable;
use fastgate_cache::declared::Stamps;
use fastgate_cache::graph::{
    Answer, Asked, Beside, Built, Files, Purpose, Question, ReadFiles, Reply,
};
use fastgate_cache::input::InputStamp;
use fastgate_cache::ordinary::{Results, VerdictKey, VerdictPass};
use fastgate_workspace::config::Reuse;
use std::sync::Arc;

/// The result in the graph that answers a target, and what it was asked with.
#[derive(Clone)]
pub(in crate::verdict_cache) struct ByGraph {
    question: Question,
    pub(in crate::verdict_cache) answer: Answer,
}

impl Run<'_> {
    /// Only a whole, unsampled miss over matching work can ask the runner for a proof.
    pub(crate) fn script_candidate(&self, target: &str) -> Option<[u8; 32]> {
        let choice = &self.pending.get(target)?.choice;
        if self.audit
            || self.selecting
            || choice.matched
            || choice.sampled.is_some()
            || self.drawn.contains(target)
            || self.only_keeps(target)
        {
            return None;
        }
        choice.scripts
    }

    pub(crate) fn checked_scripts(&self, target: &str, digest: [u8; 32], state: [u8; 32]) -> bool {
        let Some(pending) = self.pending.get(target) else {
            return false;
        };
        let work = self.graph_work(target, &pending.choice);
        self.store.verified_scripts(
            self.graph_root(),
            self.invocation,
            target,
            work.print().0,
            digest,
            state,
        )
    }

    /// Looks for a green of the target of `looked`: of the whole target, which may answer a part, and
    /// then of what the run makes.
    pub(in crate::verdict_cache) fn graph_answer(
        &self,
        looked: &mut Looked,
        whole: Option<&Builds>,
        stamps: &Arc<Stamps>,
        already_drawn: bool,
    ) -> Result<(VerdictPass, Place), Reply> {
        let nobody = || Reply::Unknown("no run graph could be asked".to_owned());
        let beside = self.graph_beside().ok_or_else(nobody)?;
        let target = looked.target.as_str();
        let own = self.asked(target);
        let is_part = own != Asked::All;
        let keeps_parts = self.target_reuse(target) != Reuse::Whole;
        let asked = [
            (Asked::All, true, is_part),
            (own, false, !is_part || keeps_parts),
        ];
        let (mut unsaid, mut none) = (None, None);
        for (asked, is_whole, _) in asked.into_iter().filter(|(.., counts)| *counts) {
            let mut question = self.graph_question(looked, asked, stamps);
            // A peer's open attempt bars reuse. A sample drawn before waiting
            // runs fresh regardless and only needs a still-matching reference.
            if already_drawn {
                question.purpose = Purpose::Confirms;
            }
            if !is_part
                && !self.selecting
                && !self.audit
                && !self.scoped.contains_key(target)
                && self.loaded.config.runs.get(target).is_some_and(|run| {
                    matches!(run.kind, fastgate_workspace::config::RunKind::Rust(_))
                })
            {
                question
                    .files
                    .for_scripts(self.invocation, target, question.work.print().0);
            }
            let read = (&self.store, &*self.graph.read);
            let answer = match beside.answer(question.clone(), read) {
                Ok(answer) => answer,
                Err(why) => {
                    looked.pending.choice.scripts = question.files.wanted_scripts();
                    if why.other_part() {
                        none.get_or_insert(why);
                    } else {
                        none = Some(why);
                    }
                    continue;
                }
            };
            let recalls = is_whole && self.filters.on(target).is_some();
            let pass = match self.graph_pass(beside, target, (&answer, recalls)) {
                Ok(pass) => pass,
                Err(why) => {
                    unsaid.get_or_insert(Reply::Unproved(why.to_owned()));
                    continue;
                }
            };
            let choice = &looked.pending.choice;
            let keys = match whole.filter(|_| is_whole) {
                Some(whole) => (&whole.alone, whole.grouped.as_ref()),
                None => (&choice.key, choice.grouped.as_ref()),
            };
            let place = Place {
                key: key_of(&answer.proved.built, keys).clone(),
                whole: is_whole,
                checkable: !is_whole || recalls,
                by_graph: Box::new(ByGraph { question, answer }),
            };
            return Ok((pass, place));
        }
        Err(unsaid.or(none).unwrap_or_else(nobody))
    }

    fn graph_question(&self, looked: &Looked, asked: Asked, stamps: &Arc<Stamps>) -> Question {
        let choice = &looked.pending.choice;
        Question {
            work: self.graph_work(&looked.target, choice),
            asked: vec![asked],
            builds: choice.builds.clone(),
            files: Files::new(self.graph_root(), Arc::clone(stamps)),
            purpose: match self.confirms {
                true => Purpose::Confirms,
                false => Purpose::Decides,
            },
            here_only: self.selecting,
            max_age: self
                .always_runs(&looked.target)
                .then_some(super::super::always::DAY),
        }
    }

    /// The pass that `answer` stands for. One of the whole target `recalls` the cases that the run
    /// keeps to.
    fn graph_pass(
        &self,
        beside: &Beside,
        target: &str,
        (answer, recalls): (&Answer, bool),
    ) -> Result<VerdictPass, &'static str> {
        const UNNAMED: &str = "its result does not name every file that it covered";
        let (proved, verdict) = (&answer.proved, &answer.verdict);
        let counts = verdict.counts;
        let cases = match &verdict.cases {
            Some(cases) => cases.clone(),
            None => {
                let files = beside.checked_files(proved);
                let files = files.filter(|files| files.supplied() == counts.passed.get());
                files.as_ref().and_then(checks::named).ok_or(UNNAMED)?
            }
        };
        let pass = VerdictPass {
            left_over: verdict.left_over.clone(),
            ..VerdictPass::new(proved.run.as_str(), counts, cases)
        };
        if !recalls {
            return Ok(pass);
        }
        // Two cases of one name are one name in the graph.
        let names = beside.cases_of(proved).filter(|names| {
            (names.passed.len(), names.skipped.len()) == (counts.passed.get(), counts.skipped)
        });
        let recalled = self.recalled(target, pass, names)?;
        recalled.ok_or("its result holds none of the chosen cases")
    }

    /// What the second look asks the graph with, whose stamps `stamps` holds.
    pub(in crate::verdict_cache) fn graph_confirms(&self, stamps: &Arc<Stamps>) -> Confirms<'_> {
        Confirms {
            beside: self.graph_beside(),
            store: &self.store,
            read: &self.graph.read,
            files: Files::new(self.graph_root(), Arc::clone(stamps)),
        }
    }

    /// Keeps the stamps of the files that the graph's results rest on, for the next run.
    pub(in crate::verdict_cache) fn graph_learned(&self) {
        if !self.audit && !self.selecting {
            self.graph.read.store(&self.store, self.graph_root());
        }
    }
}

const ENDED: &str = "its result in the run graph was ended during the lookup";

/// The second look at the results of the graph.
pub(in crate::verdict_cache) struct Confirms<'r> {
    beside: Option<&'r Beside>,
    store: &'r Results,
    read: &'r ReadFiles,
    files: Files,
}

impl Confirms<'_> {
    /// Whether the graph still gives the result `by`, which the first look found, for the target of
    /// `pending`, and each file that it rests on is the same on this look. Gives those files.
    pub(in crate::verdict_cache) fn look(&self, by: &ByGraph) -> Result<Vec<InputStamp>, String> {
        let beside = self.beside.ok_or("no run graph could be asked")?;
        let question = Question {
            files: self.files.clone().confirm_scripts(&by.question.files),
            ..by.question.clone()
        };
        let answer = match beside.answer(question, (self.store, self.read)) {
            Ok(answer) => answer,
            Err(Reply::Unproved(why) | Reply::Unknown(why)) => return Err(why),
        };
        if !answer.is(&by.answer) {
            return Err("another run ended with another result during the lookup".to_owned());
        }
        Ok(answer.artifacts)
    }

    /// Confirm every selected proof against one view of the graph.
    pub(in crate::verdict_cache) fn accept(
        &self,
        taken: &[&ByGraph],
    ) -> Vec<Result<(), Unkeyable>> {
        let answers: Vec<_> = taken.iter().map(|by| &by.answer).collect();
        let count = match self.beside.filter(|_| !answers.is_empty()) {
            Some(beside) => beside.accept(&answers),
            None => vec![false; answers.len()],
        };
        count
            .into_iter()
            .map(|valid| {
                valid
                    .then_some(())
                    .ok_or_else(|| Unkeyable::new(ENDED.to_owned()))
            })
            .collect()
    }
}

fn key_of<'k>(
    built: &Built,
    (alone, grouped): (&'k VerdictKey, Option<&'k VerdictKey>),
) -> &'k VerdictKey {
    match built {
        Built::Group(_) => grouped.unwrap_or(alone),
        Built::OneWay | Built::Alone => alone,
    }
}
