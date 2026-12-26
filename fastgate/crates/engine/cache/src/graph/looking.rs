//! What the graph would answer to a question, from what it holds before the run writes anything of
//! that work.

use super::files::{Candidate, Seen};
use super::held::Held;
use super::keeper::{Keeper, VERSION};
use super::numbers::{Role, Says};
use super::question::{List, PassSide, Proved, Purpose, Question, Reply};
use super::row::{Built, Origin, Verdict, checkout};
use super::work::Work;
use crate::ordinary::may_answer;
use fastgate_base::secret::MASK;
use fastgate_graph::{
    Answer, Attempt, Chosen, End, How, Outcome, Piece, Print, Proof, RunGraph, Seq, State,
    Work as Known,
};
use serde::de::DeserializeOwned;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const ENDED_SINCE: &str =
    "a failure or a start since its result, or an end of all results of its target, is marked";

const TOLD_LESS: &str = "an older version wrote its result, which says too little to answer a run";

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
        let mut found = self.before_many(std::slice::from_ref(work))?;
        Ok(Before::Known(
            found.pop().flatten().map(Box::new),
            self.life,
        ))
    }

    /// Looks up all `works` in one batch, ending lost or unsigned open attempts once if any exist.
    pub(super) fn before_many(&mut self, works: &[Work]) -> Answer<Vec<Option<Known>>> {
        if works.is_empty() {
            return Ok(Vec::new());
        }
        let prints: Vec<_> = works.iter().map(Work::print).collect();
        let mut known = self.graph.find(&prints)?;
        if known.iter().flatten().any(|k| !k.open.is_empty()) {
            self.end_lost()?;
            known = self.graph.find(&prints)?;
        }
        if self.end_unsigned_many(works, &known)? {
            known = self.graph.find(&prints)?;
        }
        Ok(known)
    }

    /// Ends unsigned open attempts across all `works` in one write, returning whether any ended.
    fn end_unsigned_many(&mut self, works: &[Work], known: &[Option<Known>]) -> Answer<bool> {
        if !known.iter().flatten().any(|k| !k.open.is_empty()) {
            return Ok(false);
        }
        let Some(signed) = self.signs.runs() else {
            return Ok(false);
        };
        let mut ends = Vec::new();
        for (work, entry) in works.iter().zip(known) {
            let Some(entry) = entry else { continue };
            for open in &entry.open {
                if open.run != self.holder && !signed.contains(&open.run) {
                    ends.push(End {
                        attempt: Attempt {
                            work: open.work,
                            scope: work.scope.print,
                            started: open.started,
                        },
                        how: How::Lost,
                    });
                }
            }
        }
        if ends.is_empty() {
            return Ok(false);
        }
        let piece = Piece {
            ends,
            ..Piece::default()
        };
        match self.graph.add(&piece) {
            Err(trouble) if trouble.is_full() => Ok(false),
            added => added.map(|_| true),
        }
    }

    pub(super) fn accept(&mut self, chosen: &[Chosen]) -> Answer<Vec<bool>> {
        self.graph.accept(chosen)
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
        let purpose = question.purpose;
        if !known.open.is_empty() && purpose != Purpose::Confirms {
            let why = "another run of this work has not ended yet".to_owned();
            return Ok(Looked::Said(Reply::Unknown(why)));
        }
        let mut why = None;
        let mut candidates = Vec::new();
        // The newest first. What this run proved itself says nothing of what it could have reused.
        let run = self.run;
        let proofs = known.proofs.iter().rev();
        let counts = |proof: &&Proof| purpose != Purpose::Compares || proof.outcome.run != run;
        for proof in proofs.filter(counts) {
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
            let verdict = match purpose {
                Purpose::Compares => None,
                _ => self.said::<Verdict>(outcome, Says::Verdict)?,
            };
            if verdict.is_none() && purpose != Purpose::Compares {
                why.get_or_insert(TOLD_LESS);
                continue;
            }
            let candidate = self.candidate(question, outcome, fits.proved)?;
            candidates.push(Candidate {
                verdict,
                ..candidate
            });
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
        let saved = UNIX_EPOCH + Duration::from_millis(outcome.at);
        if !may_answer(saved) {
            return Ok(Err("its result is over 30 days old"));
        }
        if let Some(limit) = question.max_age
            && !SystemTime::now()
                .duration_since(saved)
                .is_ok_and(|age| age <= limit)
        {
            return Ok(Err("its result is older than allowed"));
        }
        if outcome.tied != Print::ABSENT && outcome.tied != checkout(root) {
            return Ok(Err("its result holds in another checkout alone"));
        }
        let Some(origin) = self.said::<Origin>(outcome, Says::Origin)? else {
            return Ok(Err("another version wrote its result"));
        };
        if question.here_only && origin.checkout != Some(checkout(root).0) {
            return Ok(Err("its result holds in another checkout"));
        }
        if question.marks.is_none() || origin.marks != question.marks {
            return Ok(Err(ENDED_SINCE));
        }
        let built = match self.built(question, outcome)? {
            Ok(built) => built,
            Err(why) => return Ok(Err(why)),
        };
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

    /// How the tests of `outcome` were built, when the run of `question` takes them from that build,
    /// or else why it does not.
    fn built(
        &mut self,
        question: &Question,
        outcome: &Outcome,
    ) -> Answer<Result<Built, &'static str>> {
        let built = match detail(outcome, Says::Built) {
            None => Some(Built::OneWay),
            Some(_) => {
                let words = self.bytes(outcome, Says::Built)?;
                words.as_deref().and_then(Built::read)
            }
        };
        let Some(built) = built else {
            return Ok(Err("another version wrote its result"));
        };
        if question.builds.sure.contains(&built) {
            return Ok(Ok(built));
        }
        if !question.builds.if_held.contains(&built) {
            return Ok(Err("its result is of another build of the tests"));
        }
        let held = self.said::<Held>(outcome, Says::Held)?;
        Ok(match held.map(|held| held.stands(&question.files.root)) {
            Some(true) => Ok(built),
            Some(false) => Err("the build folder does not hold the build of its result any more"),
            None => {
                Err("nobody knows whether the build folder still holds the build of its result")
            }
        })
    }

    /// `proved` with its keys and the files that it rests on beside its work.
    fn candidate(
        &mut self,
        question: &Question,
        outcome: &Outcome,
        mut proved: Proved,
    ) -> Answer<Candidate> {
        proved.parts = self.said(outcome, Says::Key)?.unwrap_or_default();
        proved.pass = self.said::<PassSide>(outcome, Says::Pass)?;
        let rests = self.bytes(outcome, Says::Rests)?.unwrap_or_default();
        let rests = self.seen(&rests)?;
        Ok(Candidate {
            proved,
            rests,
            verdict: None,
            chosen: Chosen {
                work: question.work.print(),
                proof: outcome.proof,
                asked: outcome.asked,
            },
        })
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
