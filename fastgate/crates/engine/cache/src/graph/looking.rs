//! What the graph would answer to a question, from what it holds before the run writes anything of
//! that work.

use super::files::{Candidate, Seen};
use super::keeper::{Keeper, VERSION};
use super::numbers::{Role, Says};
use super::question::{List, PassSide, Proved, Question, Reply};
use super::row::{Built, Origin, checkout};
use super::work::Work;
use crate::ordinary::may_answer;
use fastgate_base::secret::MASK;
use fastgate_graph::{Answer, Name, NameSet, Outcome, Print, RunGraph, Seq, State, Work as Known};
use serde::de::DeserializeOwned;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{Duration, UNIX_EPOCH};

/// The most names that a comparison of two lists tells.
const TOLD: usize = 8;

const ENDED_SINCE: &str =
    "a failure or a start since its result, or an end of all results of its target, is marked";

/// How far a look at the graph alone gets.
pub(super) enum Looked {
    Said(Reply),
    /// The answer rests on files that nobody has compared yet.
    IfStill(Vec<Candidate>),
}

/// A result that fits the question, as far as the graph itself can tell.
struct Fits {
    proved: Proved,
    /// What the history calls all that it rests on beside its work.
    evidence: Option<i64>,
}

/// What the graph knew of a work before the run wrote of it.
pub(super) enum Before {
    NoGraph,
    /// Nobody knows, for this reason.
    Lost(String),
    /// In the graph as it was begun for this many times.
    Known(Option<Box<Known>>, u32),
}

impl Keeper {
    pub(super) fn before(&mut self, work: &Work) -> Answer<Before> {
        let mut known = self.graph.find(&[work.print()])?.pop().flatten();
        if known.as_ref().is_some_and(|known| !known.open.is_empty()) {
            self.end_lost()?;
            known = self.graph.find(&[work.print()])?.pop().flatten();
        }
        Ok(Before::Known(known.map(Box::new), self.life))
    }

    /// What `known`, from the graph's life `life`, says to `question`.
    pub(super) fn look(
        &mut self,
        question: &Question,
        known: Option<Box<Known>>,
        life: u32,
    ) -> Answer<Looked> {
        // The numbers in `known` say nothing in the graph that is there now.
        if life != self.life {
            let why = "the run graph was begun anew".to_owned();
            return Ok(Looked::Said(Reply::Unknown(why)));
        }
        let Some(known) = known else {
            return Ok(unproved("it holds no result of this work"));
        };
        // Those of lost runs were ended before.
        if !known.open.is_empty() {
            let why = "another run of this work has not ended yet".to_owned();
            return Ok(Looked::Said(Reply::Unknown(why)));
        }
        let mut why = None;
        let mut candidates = Vec::new();
        // The newest first. What this run proved itself says nothing of what it could have reused.
        let run = self.run;
        let proofs = known.proofs.iter().rev();
        for proof in proofs.filter(|proof| proof.outcome.run != run) {
            let outcome = &proof.outcome;
            let fits = match self.fits(question, outcome)? {
                Ok(fits) => fits,
                Err(reason) => {
                    why.get_or_insert(reason);
                    continue;
                }
            };
            // The passes have just looked at the very same files.
            if question.evidence.is_some() && question.evidence == fits.evidence {
                return Ok(Looked::Said(Reply::Proved(Box::new(fits.proved))));
            }
            candidates.push(self.candidate(outcome, fits.proved)?);
        }
        if candidates.is_empty() {
            return Ok(unproved(why.unwrap_or_else(|| ended(&known))));
        }
        Ok(Looked::IfStill(candidates))
    }

    /// Whether `outcome` says what `question` asks, or why it does not.
    fn fits(
        &mut self,
        question: &Question,
        outcome: &Outcome,
    ) -> Answer<Result<Fits, &'static str>> {
        let root = &question.files.root;
        if !question.asked.iter().any(|it| it.print() == outcome.asked) {
            return Ok(Err("its result is of other packages or cases"));
        }
        let Some(found) = outcome.found else {
            return Ok(Err("another version wrote its result"));
        };
        // The clean-up of the passes forgets a mark once no pass from before it is this young.
        if !may_answer(UNIX_EPOCH + Duration::from_millis(outcome.at)) {
            return Ok(Err("its result is over 30 days old"));
        }
        if outcome.tied != Print::ABSENT && outcome.tied != checkout(root) {
            return Ok(Err("its result holds in another checkout alone"));
        }
        let Some(origin) = self.said::<Origin>(outcome, Says::Origin)? else {
            return Ok(Err("another version wrote its result"));
        };
        if question.marks.is_none() || origin.marks != question.marks {
            return Ok(Err(ENDED_SINCE));
        }
        let built = match detail(outcome, Says::Built) {
            None => Built::OneWay,
            Some(_) => {
                let words = self.bytes(outcome, Says::Built)?;
                match words.as_deref().and_then(Built::read) {
                    Some(built) => built,
                    None => return Ok(Err("another version wrote its result")),
                }
            }
        };
        if !question.builds.sure.contains(&built) {
            return Ok(Err(match question.builds.if_held.contains(&built) {
                true => {
                    "nobody looked whether the build folder still holds the build of its result"
                }
                false => "its result is of another build of the tests",
            }));
        }
        let list = List {
            names: found.names,
            life: self.life,
        };
        Ok(Ok(Fits {
            proved: Proved {
                run: origin.run,
                built,
                parts: BTreeMap::new(),
                pass: None,
                list,
            },
            evidence: origin.evidence,
        }))
    }

    /// `proved` with its keys and the files that it rests on beside its work.
    fn candidate(&mut self, outcome: &Outcome, mut proved: Proved) -> Answer<Candidate> {
        proved.parts = self.said(outcome, Says::Key)?.unwrap_or_default();
        proved.pass = self.said::<PassSide>(outcome, Says::Pass)?;
        let rests = self.bytes(outcome, Says::Rests)?.unwrap_or_default();
        let rests = self.seen(&rests)?;
        Ok(Candidate { proved, rests })
    }

    /// The files in the bytes of a detail that [`Says::Rests`] names: a role, the print of a path
    /// and a digest for each.
    fn seen(&mut self, rests: &[u8]) -> Answer<Vec<Seen>> {
        const PRINT: usize = 16;
        let (each, _) = rests.as_chunks::<{ 1 + PRINT + 32 }>();
        let split = |it: &[u8; 1 + PRINT + 32]| {
            let print = Print(*it[1..].first_chunk().expect("a print"));
            let digest = *it[1 + PRINT..].first_chunk().expect("a digest");
            (it[0], print, digest)
        };
        let each: Vec<_> = each.iter().map(split).collect();
        let prints: Vec<_> = each.iter().map(|(_, print, _)| *print).collect();
        let names = self.graph.numbers(&prints)?;
        let mut seen = Vec::with_capacity(each.len());
        for ((role, _, digest), name) in each.into_iter().zip(names) {
            let path = match name {
                Some(name) => String::from_utf8(self.graph.text(name)?.1).ok(),
                None => None,
            };
            // A masked name leads to no file.
            let path = path.filter(|path| !path.contains(MASK));
            seen.push(Seen {
                place: Role::beside_of(role).zip(path.map(PathBuf::from)),
                digest,
            });
        }
        Ok(seen)
    }

    /// How the list `new` differs from `old`, a line for each name and at most [`TOLD`] of them.
    pub(super) fn others(&mut self, old: NameSet, new: NameSet) -> Answer<Vec<String>> {
        if old == new {
            return Ok(Vec::new());
        }
        let mut roles = |set| -> Answer<BTreeMap<Name, u8>> {
            let entries = self.graph.entries(set)?.into_iter();
            Ok(entries.map(|entry| (entry.name, entry.role)).collect())
        };
        let (old, new) = (roles(old)?, roles(new)?);
        let gone = old.keys().filter(|name| !new.contains_key(name));
        let gone = gone.map(|name| (*name, "is gone"));
        let come = new.iter().filter_map(|(name, role)| match old.get(name) {
            None => Some((*name, "is new")),
            Some(was) if was != role => Some((*name, "ended another way")),
            Some(_) => None,
        });
        let all: Vec<_> = come.chain(gone).collect();
        let mut told = Vec::new();
        for (name, how) in all.iter().take(TOLD) {
            let (_, text) = self.graph.text(*name)?;
            told.push(format!("`{}` {how}", String::from_utf8_lossy(&text)));
        }
        if all.len() > TOLD {
            told.push(format!("and {} more", all.len() - TOLD));
        }
        Ok(told)
    }

    /// What `outcome` says under `says`, when this version can read it.
    fn said<T: DeserializeOwned>(&mut self, outcome: &Outcome, says: Says) -> Answer<Option<T>> {
        let bytes = self.bytes(outcome, says)?;
        Ok(bytes.and_then(|bytes| serde_json::from_slice(&bytes).ok()))
    }

    fn bytes(&mut self, outcome: &Outcome, says: Says) -> Answer<Option<Vec<u8>>> {
        let Some(detail) = detail(outcome, says) else {
            return Ok(None);
        };
        let (version, bytes) = self.graph.detail(detail)?;
        Ok((version == VERSION).then_some(bytes))
    }
}

fn detail(outcome: &Outcome, says: Says) -> Option<fastgate_graph::Detail> {
    let mut all = outcome.details.iter();
    all.find(|(it, _)| *it == says as u8).map(|(_, it)| *it)
}

/// Why a work with no green that counts has none.
fn ended(known: &Known) -> &'static str {
    let Some(last) = &known.last else {
        return match known.last_red > Seq::default() {
            true => "this work failed or its run was lost, and it has no result since",
            false => "no attempt of this work ended with a result",
        };
    };
    if last.outcome.state != State::Green || known.last_red > last.started {
        return "this work failed, or its run was lost, since its last green";
    }
    if known.withdrawn > last.started {
        return "every result of its name was taken back";
    }
    match last.outcome.found.is_none_or(|found| found.complete) {
        true => "only this run has a result of it",
        false => "its result does not name all that it found",
    }
}

fn unproved(why: &str) -> Looked {
    Looked::Said(Reply::Unproved(why.to_owned()))
}
