//! Find proofs whose work and build match, then check the files they read.

use super::files::{Candidate, Seen};
use super::held::Held;
use super::keeper::{Keeper, VERSION};
use super::numbers::{Role, Says};
use super::question::{List, Proved, Purpose, Question, Reply};
use super::row::{Built, Origin, Verdict, checkout};
use super::work::Work;
use crate::ordinary::may_answer;
use fastgate_base::secret::MASK;
use fastgate_graph::{
    Answer, Attempt, Chosen, End, How, Outcome, Piece, Print, RunGraph, Seq, State, Work as Known,
};
use serde::de::DeserializeOwned;
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const TOLD_LESS: &str = "an older version wrote its result, which says too little to answer a run";

/// How far a look at the graph alone gets.
pub(super) enum Looked {
    Said(Reply),
    /// The answer rests on files that nobody has compared yet.
    IfStill(Vec<Candidate>),
}

impl Keeper {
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

    pub(super) fn look(&mut self, question: &Question, known: Option<Known>) -> Answer<Looked> {
        let Some(known) = known else {
            return Ok(unproved(Reply::NO_RESULT));
        };
        // Those of lost runs were ended before.
        let purpose = question.purpose;
        if !known.open.is_empty() && purpose != Purpose::Confirms {
            let why = "another run of this work has not ended yet".to_owned();
            return Ok(Looked::Said(Reply::Unknown(why)));
        }
        let mut why = None;
        let mut candidates = Vec::new();
        for proof in known.proofs.iter().rev() {
            let outcome = &proof.outcome;
            let fits = match self.fits(question, outcome)? {
                Ok(fits) => fits,
                Err(reason) => {
                    why.get_or_insert(reason);
                    continue;
                }
            };
            let Some(verdict) = self.said::<Verdict>(outcome, Says::Verdict)? else {
                why.get_or_insert(TOLD_LESS);
                continue;
            };
            let scripts = match self.scripts(question, outcome)? {
                Ok(scripts) => scripts,
                Err(reason) => {
                    why.get_or_insert(reason);
                    continue;
                }
            };
            candidates.push(self.candidate(question, outcome, fits, verdict, scripts)?);
        }
        if candidates.is_empty() {
            return Ok(unproved(why.unwrap_or_else(|| ended(&known))));
        }
        Ok(Looked::IfStill(candidates))
    }

    /// A script must have run in this particular directory, even when a
    /// previous checkout occupied the very same path.
    fn scripts(
        &mut self,
        question: &Question,
        outcome: &Outcome,
    ) -> Answer<Result<Option<[u8; 32]>, &'static str>> {
        let root = &question.files.root;
        if detail(outcome, Says::ScriptOutput).is_some() {
            if fastgate_base::path::checkout_id(root).is_ok_and(|id| Print(id) == outcome.tied) {
                return Ok(Ok(None));
            }
            if question.files.scripts.is_some() && !question.here_only {
                return Ok(self
                    .said(outcome, Says::ScriptOutput)?
                    .map(Some)
                    .ok_or(TOLD_LESS));
            }
        } else if outcome.tied == Print::ABSENT || outcome.tied == checkout(root) {
            return Ok(Ok(None));
        }
        Ok(Err("its result holds in another checkout alone"))
    }

    /// Whether `outcome` says what `question` asks, or why it does not.
    fn fits(
        &mut self,
        question: &Question,
        outcome: &Outcome,
    ) -> Answer<Result<Proved, &'static str>> {
        let root = &question.files.root;
        if !question.asked.iter().any(|it| it.print() == outcome.asked) {
            return Ok(Err(Reply::OTHER_PART));
        }
        let Some(found) = outcome.found else {
            return Ok(Err("another version wrote its result"));
        };
        let saved = UNIX_EPOCH + Duration::from_millis(outcome.at);
        if !may_answer(saved) {
            return Ok(Err("its result is over 30 days old"));
        }
        if let Some(limit) = question.max_age
            && !within_age(saved, SystemTime::now(), limit)
        {
            return Ok(Err("its result is older than allowed"));
        }
        let Some(origin) = self.said::<Origin>(outcome, Says::Origin)? else {
            return Ok(Err("another version wrote its result"));
        };
        if question.here_only && origin.checkout != Some(checkout(root).0) {
            return Ok(Err("its result holds in another checkout"));
        }
        let built = match self.built(question, outcome)? {
            Ok(built) => built,
            Err(why) => return Ok(Err(why)),
        };
        let list = List {
            names: found.names,
            life: self.life,
        };
        Ok(Ok(Proved {
            run: origin.run,
            built,
            list,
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
            return Ok(Err(Reply::OTHER_BUILD));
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
        proved: Proved,
        verdict: Verdict,
        scripts: Option<[u8; 32]>,
    ) -> Answer<Candidate> {
        let rests = self.bytes(outcome, Says::Rests)?.unwrap_or_default();
        let rests = self.seen(&rests)?;
        Ok(Candidate {
            scripts,
            proved,
            rests,
            verdict,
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
    pub(super) fn said<T: DeserializeOwned>(
        &mut self,
        outcome: &Outcome,
        says: Says,
    ) -> Answer<Option<T>> {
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
            true => "a run invalidated earlier passes and no result was stored since",
            false => Reply::STOPPED,
        };
    };
    if last.outcome.state != State::Green {
        return "this work failed, and it has no green result since";
    }
    if known.last_red > last.started {
        return "a later run invalidated its last green";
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

fn within_age(saved: SystemTime, now: SystemTime, limit: Duration) -> bool {
    now.duration_since(saved).is_ok_and(|age| age <= limit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pass_answers_for_a_day_to_the_second_and_never_from_the_future() {
        let day = Duration::from_hours(24);
        let saved = SystemTime::UNIX_EPOCH + Duration::from_hours(1_000);
        let second = Duration::from_secs(1);
        for (now, still) in [
            (saved, true),
            (saved + day, true),
            (saved + day + second, false),
            (saved - second, false),
        ] {
            assert_eq!(within_age(saved, now, day), still, "{now:?}");
        }
    }
}
