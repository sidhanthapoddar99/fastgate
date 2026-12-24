//! The bytes of one thing, which are the same in the log and in the packed files. A fold copies
//! them and does not make them anew.

use crate::format::bytes::{Bytes, each_in_list, put, put_list, put_sized};
use crate::model::{
    Attempt, Detail, Entry, Found, Name, NameSet, Outcome, Print, Proof, Seq, Snapshot, State,
    Waiting,
};

/// A set: for each role its names as one list.
pub(crate) fn put_set(out: &mut Vec<u8>, entries: &[Entry]) {
    let mut entries = entries.to_vec();
    entries.sort_unstable();
    entries.dedup();
    let mut list = Vec::new();
    for role in entries.chunk_by(|a, b| a.role == b.role) {
        let names: Vec<u32> = role.iter().map(|e| e.name.0).collect();
        list.clear();
        put_list(&mut list, &names);
        out.push(role[0].role);
        put_sized(out, &list);
    }
}

#[inline]
pub(crate) fn each_entry(set: &[u8], mut each: impl FnMut(u8, u32)) -> Option<()> {
    let mut bytes = Bytes(set);
    while !bytes.is_empty() {
        let role = bytes.byte()?;
        each_in_list(Bytes(bytes.sized()?), |name| each(role, name))?;
    }
    Some(())
}

/// Names with a print each, by name.
pub(crate) fn put_prints(out: &mut Vec<u8>, of: &[(Name, Print)]) {
    let mut end = 0;
    for (name, print) in of {
        put(out, u64::from(name.0 - end));
        out.extend_from_slice(&print.0);
        end = name.0;
    }
}

pub(crate) fn each_print(mut bytes: Bytes<'_>, mut each: impl FnMut(Name, Print)) -> Option<()> {
    let mut end = 0u32;
    while !bytes.is_empty() {
        end = end.checked_add(bytes.small()?)?;
        each(Name(end), bytes.print()?);
    }
    Some(())
}

/// Sorts by name, and of two for one name the later one stays.
pub(crate) fn one_each(of: &[(Name, Print)]) -> Vec<(Name, Print)> {
    let mut of = of.to_vec();
    of.reverse();
    of.sort_by_key(|(name, _)| *name);
    of.dedup_by_key(|(name, _)| *name);
    of
}

/// A snapshot: the number of its parent and one, and its files.
pub(crate) fn put_snapshot(out: &mut Vec<u8>, parent: Option<Snapshot>, files: &[(Name, Print)]) {
    put(out, parent.map_or(0, |p| u64::from(p.0) + 1));
    put_prints(out, &one_each(files));
}

pub(crate) fn read_snapshot(bytes: &[u8]) -> Option<(Option<u32>, Bytes<'_>)> {
    let mut bytes = Bytes(bytes);
    let parent = bytes.number()?;
    let parent = parent.checked_sub(1).map(u32::try_from).transpose().ok()?;
    Some((parent, bytes))
}

const STATE: u8 = 0b11;
const ASKED: u8 = 1 << 2;
const FOUND: u8 = 1 << 3;
const COMPLETE: u8 = 1 << 4;
const TIED: u8 = 1 << 5;
const SNAPSHOT: u8 = 1 << 6;

const STATES: [State; 3] = [State::Green, State::Red, State::Flaky];

fn flags(outcome: &Outcome) -> u8 {
    let flag = |on: bool, flag: u8| if on { flag } else { 0 };
    outcome.state as u8
        | flag(outcome.asked != Print::ABSENT, ASKED)
        | flag(outcome.found.is_some(), FOUND)
        | flag(outcome.found.is_some_and(|f| f.complete), COMPLETE)
        | flag(outcome.tied != Print::ABSENT, TIED)
        | flag(outcome.snapshot.is_some(), SNAPSHOT)
}

pub(crate) fn put_outcome(out: &mut Vec<u8>, outcome: &Outcome, started: Seq, seq: Seq) {
    out.push(flags(outcome));
    put(out, started.0);
    put(out, seq.0 - started.0);
    out.extend_from_slice(&outcome.proof.0);
    if outcome.asked != Print::ABSENT {
        out.extend_from_slice(&outcome.asked.0);
    }
    put(out, u64::from(outcome.reads.0));
    if let Some(found) = outcome.found {
        put(out, u64::from(found.names.0));
    }
    put(out, outcome.run);
    put(out, outcome.at);
    if outcome.tied != Print::ABSENT {
        out.extend_from_slice(&outcome.tied.0);
    }
    if let Some(snapshot) = outcome.snapshot {
        put(out, u64::from(snapshot.0));
    }
    put(out, outcome.made.len() as u64);
    for (name, content) in &outcome.made {
        put(out, u64::from(name.0));
        out.extend_from_slice(&content.0);
    }
    for (role, detail) in &outcome.details {
        out.push(*role);
        put(out, u64::from(detail.0));
    }
}

pub(crate) fn read_outcome(bytes: &[u8]) -> Option<Proof> {
    let mut b = Bytes(bytes);
    let flags = b.byte()?;
    let has = |flag: u8| flags & flag != 0;
    let started = b.number()?;
    let seq = started.checked_add(b.number()?)?;
    let proof = b.print()?;
    let asked = if has(ASKED) {
        b.print()?
    } else {
        Print::ABSENT
    };
    let reads = NameSet(b.small()?);
    let found = match has(FOUND) {
        true => Some(Found {
            names: NameSet(b.small()?),
            complete: has(COMPLETE),
        }),
        false => None,
    };
    let (run, at) = (b.number()?, b.number()?);
    let tied = if has(TIED) { b.print()? } else { Print::ABSENT };
    let snapshot = if has(SNAPSHOT) {
        Some(Snapshot(b.small()?))
    } else {
        None
    };
    let outcome = Outcome {
        proof,
        asked,
        reads,
        found,
        state: *STATES.get(usize::from(flags & STATE))?,
        run,
        at,
        tied,
        snapshot,
        made: read_made(&mut b)?,
        details: read_details(b)?,
    };
    let (started, seq) = (Seq(started), Seq(seq));
    Some(Proof {
        outcome,
        started,
        seq,
    })
}

/// A green that waits, for the process that hears the word.
impl Waiting {
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = self.life.to_le_bytes().to_vec();
        out.extend_from_slice(&self.attempt.work.0);
        out.extend_from_slice(&self.attempt.scope.0);
        put_outcome(
            &mut out,
            &self.outcome,
            self.attempt.started,
            self.attempt.started,
        );
        out
    }

    /// `None` when the bytes are not what [`Self::to_bytes`] gives.
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let (life, rest) = bytes.split_first_chunk()?;
        let mut b = Bytes(rest);
        let (work, scope) = (b.print()?, b.print()?);
        let Proof {
            outcome, started, ..
        } = read_outcome(b.0)?;
        Some(Self {
            life: u64::from_le_bytes(*life),
            attempt: Attempt {
                work,
                scope,
                started,
            },
            outcome,
        })
    }
}

pub(crate) fn read_made(bytes: &mut Bytes<'_>) -> Option<Vec<(Name, Print)>> {
    let count = bytes.number()?;
    (0..count)
        .map(|_| Some((Name(bytes.small()?), bytes.print()?)))
        .collect()
}

fn read_details(mut bytes: Bytes<'_>) -> Option<Vec<(u8, Detail)>> {
    let mut details = Vec::new();
    while !bytes.is_empty() {
        details.push((bytes.byte()?, Detail(bytes.small()?)));
    }
    Some(details)
}

/// The name of a work and what its failures count for, in front of all that is said of it.
pub(crate) fn put_owner(out: &mut Vec<u8>, work: Print, name: Name, scope: Print) {
    let own = work == scope;
    put(out, u64::from(name.0) << 1 | u64::from(!own));
    if !own {
        out.extend_from_slice(&scope.0);
    }
}

pub(crate) fn read_owner(bytes: &mut Bytes<'_>, work: Print) -> Option<(Name, Print)> {
    let token = bytes.number()?;
    let name = Name(u32::try_from(token >> 1).ok()?);
    let scope = if token & 1 == 0 { work } else { bytes.print()? };
    Some((name, scope))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::play::make::print;

    #[test]
    fn an_outcome_comes_back_with_and_without_what_is_optional() {
        let bare = Outcome {
            proof: print("proof", 1),
            asked: Print::ABSENT,
            reads: NameSet(7),
            found: None,
            state: State::Flaky,
            run: u64::MAX,
            at: 0,
            tied: Print::ABSENT,
            snapshot: None,
            made: Vec::new(),
            details: Vec::new(),
        };
        let full = Outcome {
            asked: print("asked", 1),
            found: Some(Found {
                names: NameSet(9),
                complete: true,
            }),
            tied: print("tied", 1),
            snapshot: Some(Snapshot(3)),
            made: vec![(Name(5), print("file", 1)), (Name(2), Print::ABSENT)],
            details: vec![(3, Detail(0)), (1, Detail(70_000))],
            ..bare.clone()
        };
        for outcome in [bare, full] {
            let mut out = Vec::new();
            put_outcome(&mut out, &outcome, Seq(300), Seq(301));
            let back = read_outcome(&out).expect("whole");
            assert_eq!(back.outcome, outcome);
            assert_eq!((back.started, back.seq), (Seq(300), Seq(301)));
            // Cut at the end of the outputs, what is left still reads as an outcome with fewer
            // details. The check sum over it is what tells.
            assert_eq!(read_outcome(&out[..20]), None);
        }
    }
}
