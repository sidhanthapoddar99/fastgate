//! The one rule for what still counts. `find`, `add`, `accept` and the fold all ask here.

use crate::model::{Outcome, Proof, Seq, State};

/// What stands against the outcomes of a work.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Line {
    pub(crate) last_red: Seq,
    pub(crate) withdrawn: Seq,
}

impl Line {
    /// Whether an attempt that started then ran after everything that speaks against the work. One
    /// that started before it may have seen the same trouble and ended green by luck.
    pub(crate) fn is_behind(&self, started: Seq) -> bool {
        started > self.last_red && started > self.withdrawn
    }

    fn counts(&self, proof: &Proof) -> bool {
        let Outcome { state, found, .. } = &proof.outcome;
        *state == State::Green
            && found.is_none_or(|found| found.complete)
            && self.is_behind(proof.started)
    }

    /// The outcomes that count, oldest first. Of those that say the same, the one that started last.
    pub(crate) fn counting(&self, outcomes: &[Proof]) -> Vec<Proof> {
        let same = |a: &Proof, b: &Proof| {
            let (a, b) = (&a.outcome, &b.outcome);
            a.proof == b.proof && a.asked == b.asked && a.tied == b.tied
        };
        let counting: Vec<&Proof> = outcomes.iter().filter(|p| self.counts(p)).collect();
        let newer = |p: &Proof, q: &Proof| same(p, q) && q.started > p.started;
        let mut kept: Vec<Proof> = counting
            .iter()
            .filter(|p| !counting.iter().any(|q| newer(p, q)))
            .map(|p| (*p).clone())
            .collect();
        kept.sort_unstable_by_key(|p| p.seq);
        kept
    }

    /// What a fold keeps: the outcomes that count, and the newest one, which explains.
    pub(crate) fn worth_keeping(&self, outcomes: &[Proof]) -> Vec<Proof> {
        let mut kept = self.counting(outcomes);
        if let Some(last) = outcomes.iter().max_by_key(|p| p.seq)
            && kept.iter().all(|p| p.seq != last.seq)
        {
            kept.push(last.clone());
            kept.sort_unstable_by_key(|p| p.seq);
        }
        kept
    }
}
