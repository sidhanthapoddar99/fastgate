//! Lays what the run graph would have done beside what the passes did, or the other way round where
//! the graph decides. Where the passes do, they decide first and wait for nothing here. The graph is
//! asked before the run writes anything of a target into it, and both answers are compared once the
//! run is over.

use super::super::Run;
use super::super::decide::Looked;
use fastgate_cache::declared::Stamps;
use fastgate_cache::graph::{
    Asked, Built, Files, PassSide, Proved, Purpose, Question, Reply, Written,
};
use fastgate_cache::ordinary::compared::{Afterwards, Compared, Keys, Together};
use fastgate_cache::ordinary::{VerdictKey, VerdictState};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

const CHOSEN_CASES: &str = "the run graph is not asked for chosen cases yet";

/// What the passes did with a target.
#[derive(Clone, Copy)]
pub(in crate::verdict_cache) enum Passes {
    /// One matches, also when the target runs to check it. The number is that of the files it rests
    /// on beside its key, when they were looked at.
    Match(Option<i64>),
    Run,
}

/// The passes' side of a comparison.
pub(super) enum Side {
    Match,
    Runs(Box<Miss>),
    /// Nobody asked the graph, for this reason.
    NotAsked(&'static str),
}

/// What the passes looked for and did not find.
pub(super) struct Miss {
    /// The key of the target's work, which the graph finds it by too.
    work: VerdictKey,
    alone: VerdictKey,
    grouped: Option<VerdictKey>,
    why: String,
}

/// How the targets ended that ran. One that could not run is not red here.
#[derive(Default)]
pub(super) struct Ends {
    pub(super) red: BTreeSet<String>,
    /// Those of `red` whose files stood still while they ran.
    pub(super) stood_still: BTreeSet<String>,
}

impl Run<'_> {
    /// Opens the graph meanwhile, for a run that is about to decide.
    pub(in crate::verdict_cache) fn graph_prepare(&mut self) {
        self.graph.era.take();
        if !self.confirms
            && let Some(beside) = self.graph_beside()
        {
            beside.prepare();
        }
    }

    /// Asks the graph about a target that the passes have decided.
    pub(in crate::verdict_cache) fn graph_ask(
        &mut self,
        looked: &Looked,
        passes: Passes,
        stamps: &Arc<Stamps>,
    ) {
        let (target, choice) = (looked.target.as_str(), &looked.pending.choice);
        let is_another_ones = self.graph.leaves_misses && matches!(passes, Passes::Run);
        if self.confirms || is_another_ones || self.only_keeps(target) {
            return;
        }
        let work = self.graph_work(target, choice);
        // It was already asked when it decided; a worker applying a handoff asks now.
        if self.graph_decides() && self.graph.asked.contains_key(target) {
            match passes {
                Passes::Match(_) => self.graph.matched.insert(target.to_owned(), work),
                Passes::Run => self.graph.matched.remove(target),
            };
            return;
        }
        let Some(beside) = self.graph_beside() else {
            return;
        };
        let era = self.graph.era.get_or_init(|| self.store.era());
        let marks = choice.marks_in(era.as_deref());
        let evidence = match passes {
            Passes::Match(evidence) => evidence,
            Passes::Run => None,
        };
        let side = if self.filters.on(target).is_some() {
            Side::NotAsked(CHOSEN_CASES)
        } else {
            let mut asked = vec![self.asked(target)];
            if asked[0] != Asked::All {
                asked.push(Asked::All);
            }
            beside.look(Question {
                work: work.clone(),
                asked,
                builds: choice.builds.clone(),
                evidence,
                marks,
                files: Files::new(self.graph_root(), Arc::clone(stamps)),
                purpose: Purpose::Compares,
                here_only: false,
                max_age: self
                    .always_runs(target)
                    .then_some(super::super::always::DAY),
            });
            self.side(looked, matches!(passes, Passes::Match(_)))
        };
        // The last look at a target counts.
        match passes {
            Passes::Match(_) => self.graph.matched.insert(target.to_owned(), work),
            Passes::Run => self.graph.matched.remove(target),
        };
        self.graph.asked.insert(target.to_owned(), side);
    }

    /// The passes' side for the target of `looked`, as its note says it so far.
    pub(super) fn side(&self, looked: &Looked, matched: bool) -> Side {
        if matched {
            return Side::Match;
        }
        let choice = &looked.pending.choice;
        Side::Runs(Box::new(Miss {
            work: self.work_key(&looked.target, choice).clone(),
            alone: choice.key.clone(),
            grouped: choice.grouped.clone(),
            why: looked.note.why.clone(),
        }))
    }

    /// The replies to what this run asked, by target.
    pub(in crate::verdict_cache) fn graph_replies(&mut self) -> BTreeMap<String, Reply> {
        if self.graph_decides() {
            let mut replies = std::mem::take(&mut self.graph.replied);
            let needs_more = self
                .graph
                .asked
                .keys()
                .any(|target| !replies.contains_key(target));
            if needs_more && let Some(beside) = self.graph_beside() {
                for (target, reply) in beside.replies() {
                    replies.entry(target).or_insert(reply);
                }
            }
            return replies;
        }
        match self.graph_beside() {
            Some(beside) if !self.graph.asked.is_empty() => beside.replies(),
            _ => BTreeMap::new(),
        }
    }

    /// Notes for each target that the graph was asked about how both answers stand to each other.
    /// `others` says how what a target found differs from the result that would have answered it.
    pub(in crate::verdict_cache) fn graph_compare(
        &mut self,
        mut replies: BTreeMap<String, Reply>,
        others: &BTreeMap<String, Vec<String>>,
    ) {
        let asked = std::mem::take(&mut self.graph.asked);
        let decides = self.graph_decides();
        for (target, side) in asked {
            let Some((_, note)) = self.decisions.get_mut(&target) else {
                continue;
            };
            // What came after the question, such as a config that changed, refused what answered.
            let answered = match decides {
                true => matches!(replies.get(&target), Some(Reply::Proved(_))),
                false => matches!(side, Side::Match),
            };
            if answered && note.state == VerdictState::Fresh {
                continue;
            }
            let mut compared = side.beside(replies.remove(&target));
            compared.decided = decides;
            if note.state != VerdictState::Reused && compared.origin.is_some() {
                let ends = &self.graph.ends;
                afterwards(&mut compared, &target, (ends, others.get(&target)));
            }
            let is_wrong = compared.afterwards == Some(Afterwards::WrongGreen);
            let origin = compared.origin.clone().filter(|_| is_wrong);
            note.graph = Some(compared);
            if let Some(origin) = origin {
                let line = format!(
                    "WRONG GREEN: the run graph would have answered `{target}` with the green of \
                     the run {origin}, but this run ended red over the same files"
                );
                super::say(&self.dir.path().join(super::LOG), &line);
            }
        }
    }
}

/// Says how the target went on that the graph would have answered.
fn afterwards(
    compared: &mut Compared,
    target: &str,
    (ends, others): (&Ends, Option<&Vec<String>>),
) {
    let is_red = ends.red.contains(target);
    compared.afterwards = Some(match others {
        _ if is_red && ends.stood_still.contains(target) => Afterwards::WrongGreen,
        _ if is_red => Afterwards::Red,
        None => Afterwards::Unknown,
        Some(others) if others.is_empty() => Afterwards::Same,
        Some(others) => {
            compared.others.clone_from(others);
            Afterwards::OtherCases
        }
    });
}

impl Side {
    fn beside(self, reply: Option<Reply>) -> Compared {
        let with = |result, why: &str| Compared {
            why: Some(why.to_owned()),
            ..Compared::new(result)
        };
        match (self, reply) {
            (Self::NotAsked(why), _) => with(Together::NotCompared, why),
            (_, None) => with(Together::NotCompared, "the run graph did not answer"),
            (_, Some(Reply::Unknown(why))) => with(Together::NotCompared, &why),
            (Self::Match, Some(Reply::Unproved(why))) => with(Together::OnlyPassesReuse, &why),
            (Self::Runs(_), Some(Reply::Unproved(why))) => with(Together::BothRun, &why),
            (Self::Match, Some(Reply::Proved(proved))) => Compared {
                origin: Some(proved.run),
                ..Compared::new(Together::BothReuse)
            },
            (Self::Runs(miss), Some(Reply::Proved(proved))) => miss.beside(*proved),
        }
    }
}

impl Miss {
    /// The passes run what the graph would have answered with `proved`.
    fn beside(self, proved: Proved) -> Compared {
        let key = key_of(&proved.built, (&self.alone, self.grouped.as_ref()));
        let now = PassSide::new(key, &self.work);
        let then = proved.pass.as_ref();
        let mut saw = then.map_or_else(Vec::new, |then| now.saw(then));
        // The passes' own words name a file, or say that a pass is too old.
        saw.push(self.why);
        Compared {
            origin: Some(proved.run),
            saw,
            keys: Some(Keys {
                graph: proved.parts,
                passes: key.parts.clone(),
            }),
            ..Compared::new(Together::OnlyGraphReuses)
        }
    }
}

/// How what each target found differs from the result that would have answered it.
pub(super) fn others(written: &mut [Written]) -> BTreeMap<String, Vec<String>> {
    let written = written.iter_mut();
    let of = written.filter_map(|it| Some((it.name.clone(), it.others.take()?)));
    of.collect()
}

/// The key of the pass that a build as `built` stores.
pub(super) fn key_of<'k>(
    built: &Built,
    (alone, grouped): (&'k VerdictKey, Option<&'k VerdictKey>),
) -> &'k VerdictKey {
    match built {
        Built::Group(_) => grouped.unwrap_or(alone),
        Built::OneWay | Built::Alone => alone,
    }
}
