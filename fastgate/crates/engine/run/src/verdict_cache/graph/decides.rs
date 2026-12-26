//! The run graph as what decides, when the machine lets it. Only a green in the graph answers a
//! target then. Where anything is in doubt, such as a graph that does not answer, the target runs.
//!
//! The passes are looked up all the same and stored as ever. Their look says whether the target may
//! reuse anything at all, their marks end the results in the graph too, and the notes say what they
//! would have done. So a machine can go back to them at any time.
//!
//! A target that always runs records its green in the graph too, for a whole gate's 24-hour
//! reuse of it. The passes still decide in a run that checks the passes themselves (`--cache-shadow`
//! audit) or that starts nothing.

use super::super::decide::{Looked, run_parallel};
use super::super::narrowed::{Builds, Place};
use super::super::{Pending, Run};
use super::compared::key_of;
use fastgate_cache::Unkeyable;
use fastgate_cache::declared::Stamps;
use fastgate_cache::graph::{Answer, Asked, Beside, Files, Purpose, Question, ReadFiles, Reply};
use fastgate_cache::input::InputStamp;
use fastgate_cache::ordinary::{Cases, Lookup, PassKeys, Passes, Results, SampleRate, VerdictPass};
use fastgate_workspace::config::Reuse;
use fastgate_workspace::config::keys::global::RunGraph;
use std::sync::Arc;

/// The result in the graph that answers a target, and what it was asked with.
#[derive(Clone)]
pub(in crate::verdict_cache) struct ByGraph {
    question: Question,
    answer: Answer,
}

impl Run<'_> {
    /// Whether the graph decides what this run starts.
    pub(in crate::verdict_cache) fn graph_decides(&self) -> bool {
        !self.audit && self.graph.rule() == RunGraph::Decide
    }

    /// The decision on the target of `looked`: what the graph says where it decides, and else `found`,
    /// what the passes say. `whole` are the keys of the whole target, when the run makes a part.
    pub(in crate::verdict_cache) fn graph_decision(
        &mut self,
        looked: &mut Looked,
        found: (Lookup<VerdictPass>, Place),
        whole: Option<&Builds>,
        (stamps, sample): (&Arc<Stamps>, SampleRate),
    ) -> (Lookup<VerdictPass>, Place) {
        if !self.graph_decides() || self.only_keeps(&looked.target) {
            return found;
        }
        let answer = self.graph_answer(looked, whole, stamps);
        let matched = looked.pending.choice.matched;
        self.graph_replied(looked, matched, &answer);
        let (_, own) = found;
        match answer {
            // A run repeats only what it can compare.
            Ok((pass, place)) if sample.draw(1).is_some() => match place.checkable {
                true => (Lookup::Sample(pass), place),
                false => (Lookup::Miss(TO_CHECK.to_owned()), own),
            },
            Ok((pass, place)) => (Lookup::Hit(pass), place),
            Err(Reply::Unproved(why) | Reply::Unknown(why)) => {
                // Where the passes have nothing either, they say better what changed.
                if matched {
                    looked.note.why = format!("the run graph decides, and {why}");
                }
                (Lookup::Miss(why), own)
            }
            Err(Reply::Proved(_)) => (Lookup::Miss(NOT_LOOKED_AT.to_owned()), own),
        }
    }

    /// Keeps what the graph said, beside whether a pass `matched`, for the note of the target.
    fn graph_replied(
        &mut self,
        looked: &Looked,
        matched: bool,
        answer: &Result<(VerdictPass, Place), Reply>,
    ) {
        let reply = match answer {
            Ok((_, place)) => {
                let by = place.by_graph.as_ref().expect("the graph gave this place");
                Reply::Proved(Box::new(by.answer.proved.clone()))
            }
            Err(reply) => reply.clone(),
        };
        let is_another_ones = self.graph.leaves_misses && answer.is_err();
        if self.confirms || is_another_ones {
            return;
        }
        let side = self.side(looked, matched);
        self.graph.asked.insert(looked.target.clone(), side);
        self.graph.replied.insert(looked.target.clone(), reply);
    }

    /// Looks for a green of the target of `looked`: of the whole target, which may answer a part, and
    /// then of what the run makes.
    fn graph_answer(
        &self,
        looked: &Looked,
        whole: Option<&Builds>,
        stamps: &Arc<Stamps>,
    ) -> Result<(VerdictPass, Place), Reply> {
        let nobody = || Reply::Unknown("no run graph could be asked".to_owned());
        let beside = self.graph_beside().ok_or_else(nobody)?;
        let target = looked.target.as_str();
        let own = self.asked(target);
        let is_part = own != Asked::All;
        let keeps_parts = self.target_reuse(target) != Reuse::Whole;
        // Shadow mode runs the target to compare it with the pass, so a whole-target green can
        // only answer a narrowed run when a filter recalls the chosen cases.
        let whole_checkable = self.shadow.is_none() || self.filters.on(target).is_some();
        let asked = [
            (Asked::All, true, is_part && whole_checkable),
            (own, false, !is_part || keeps_parts),
        ];
        let (mut unsaid, mut none) = (None, None);
        for (asked, is_whole, _) in asked.into_iter().filter(|(.., counts)| *counts) {
            let question = self.graph_question(looked, asked, stamps);
            let read = (&self.store, &*self.graph.read);
            let answer = match beside.answer(question.clone(), read) {
                Ok(answer) => answer,
                Err(why) => {
                    none = Some(why);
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
                by_graph: Some(Box::new(ByGraph { question, answer })),
            };
            return Ok((pass, place));
        }
        Err(unsaid.or(none).unwrap_or_else(nobody))
    }

    fn graph_question(&self, looked: &Looked, asked: Asked, stamps: &Arc<Stamps>) -> Question {
        let choice = &looked.pending.choice;
        let era = self.graph.era.get_or_init(|| self.store.era());
        Question {
            work: self.graph_work(&looked.target, choice),
            asked: vec![asked],
            builds: choice.builds.clone(),
            evidence: None,
            marks: choice.marks_in(era.as_deref()),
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
                let covered = beside.covered_by(proved);
                let covered = covered.filter(|files| files.len() == counts.passed.get());
                let named = covered.and_then(|files| serde_json::to_string(&files).ok());
                Cases::named(named.ok_or(UNNAMED)?)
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
        let decides = self.graph_decides();
        Confirms {
            beside: decides.then(|| self.graph_beside()).flatten(),
            store: &self.store,
            read: &self.graph.read,
            era: self.store.era(),
            files: Files::new(self.graph_root(), Arc::clone(stamps)),
        }
    }

    /// Keeps the stamps of the files that the graph's results rest on, for the next run.
    pub(in crate::verdict_cache) fn graph_learned(&self) {
        if self.graph_decides() && !self.selecting {
            self.graph.read.store(&self.store, self.graph_root());
        }
    }
}

const TO_CHECK: &str = "it runs to check a result, and the one in the run graph is of more than this \
                        run can repeat";
const ENDED: &str = "its result in the run graph was ended during the lookup";
const NOT_LOOKED_AT: &str = "nobody looked at the files of the result";

/// The second look at the results of the graph.
pub(in crate::verdict_cache) struct Confirms<'r> {
    beside: Option<&'r Beside>,
    store: &'r Results,
    read: &'r ReadFiles,
    era: Option<String>,
    files: Files,
}

impl Confirms<'_> {
    /// Whether the graph still gives the result `by`, which the first look found, for the target of
    /// `pending`, and each file that it rests on is the same on this look. Gives those files.
    pub(in crate::verdict_cache) fn look(
        &self,
        pending: &Pending,
        by: &ByGraph,
    ) -> Result<Vec<InputStamp>, String> {
        let beside = self.beside.ok_or("no run graph could be asked")?;
        let choice = &pending.choice;
        let taken_back = self.store.taken_back(choice.failed.target());
        let marks = choice
            .key
            .marks_in(self.era.as_deref(), taken_back.as_deref());
        let question = Question {
            marks,
            files: self.files.clone(),
            ..by.question.clone()
        };
        let answer = match beside.answer(question, (self.store, self.read)) {
            Ok(answer) => answer,
            Err(Reply::Unproved(why) | Reply::Unknown(why)) => return Err(why),
            Err(Reply::Proved(_)) => return Err(NOT_LOOKED_AT.to_owned()),
        };
        if !answer.is(&by.answer) {
            return Err("another run ended with another result during the lookup".to_owned());
        }
        Ok(answer.artifacts)
    }

    /// Whether each of `taken`, whose files are the same, answers its target at the end. The graph says
    /// so of all of them at one moment. Whoever ends a result tells the store of passes first, so its
    /// marks are read last.
    pub(in crate::verdict_cache) fn accept(
        &self,
        passes: Passes<'_>,
        taken: &[(&Pending, &ByGraph)],
        width: usize,
    ) -> Vec<Result<(), Unkeyable>> {
        let answers: Vec<_> = taken.iter().map(|(_, by)| &by.answer).collect();
        let count = match self.beside.filter(|_| !answers.is_empty()) {
            Some(beside) => beside.accept(&answers),
            None => vec![false; answers.len()],
        };
        let taken: Vec<_> = taken.iter().zip(count).collect();
        run_parallel(&taken, width, |((pending, _), counts)| {
            if !counts {
                return Err(Unkeyable::new(ENDED.to_owned()));
            }
            let keys = PassKeys {
                pass: &pending.choice.key,
                failed: &pending.choice.failed,
            };
            let last = passes.may_answer(&pending.attempt, keys);
            last.map_err(|why| Unkeyable::new(why.to_owned()))
        })
    }
}
