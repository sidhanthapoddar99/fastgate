//! Writes into one graph what a run tells of its works. It lives on the thread of
//! [`super::Beside`].

pub(super) mod worktree;

use super::beside::{self, Masks};
use super::numbers::{Kind, Role, Says};
use super::question::Written;
use super::row::{Asked, Row, Things};
use super::work::{Scope, Work, new_name, print_of};
use crate::key::feed;
use fastgate_graph::{
    Added, Answer, Attempt, End, Entry, Found, Graph, How, Name, NewDetail, NewName, NewSet,
    Outcome, Piece, Print, RunGraph, Start, State, Trouble, Waiting,
};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use worktree::Lists;

/// Of the bytes of every detail here. Raise it when they say something else.
pub(super) const VERSION: u16 = 1;

pub(super) struct Keeper {
    folder: PathBuf,
    pub(super) graph: Graph,
    /// The number that the results of this run bear.
    pub(super) run: u64,
    /// The number that its attempts bear.
    holder: u64,
    masks: Masks,
    /// How often this process has begun the graph anew. A number of a thing in it says nothing in
    /// the next one.
    pub(super) life: u32,
    /// The attempts of this process that have not ended.
    open: HashMap<Scope, Attempt>,
    /// The scopes in which this process saw a failure.
    failed: HashSet<Print>,
    lists: Lists,
}

impl Keeper {
    pub(super) fn open(found: beside::Found) -> Answer<Self> {
        let (folder, numbers) = (found.folder, found.numbers);
        let graph = match Graph::open(&folder) {
            Err(Trouble::Spoiled { .. }) => Graph::start_over(&folder, None)?,
            graph => graph?,
        };
        Ok(Self {
            folder,
            graph,
            run: numbers.run,
            holder: numbers.holder,
            masks: found.masks,
            life: 0,
            open: HashMap::new(),
            failed: HashSet::new(),
            lists: Lists::default(),
        })
    }

    /// Goes on with the graph that is there after `trouble`, or with a new one. The attempts of the
    /// old one are gone with it. Trouble that a new look does not mend comes back.
    pub(super) fn begin_anew(self, trouble: Trouble) -> Answer<Self> {
        let graph = match trouble {
            Trouble::Renewed => Graph::open(&self.folder)?,
            Trouble::Spoiled { .. } => Graph::start_over(&self.folder, Some(self.graph))?,
            other => return Err(other),
        };
        Ok(Self {
            graph,
            life: self.life + 1,
            open: HashMap::new(),
            lists: Lists::default(),
            ..self
        })
    }

    /// Says that `work` is about to run. A target can start once for each of its parents, and that
    /// is one attempt, because the run judges it once.
    pub(super) fn start(&mut self, work: &Work) -> Answer<()> {
        if self.open.contains_key(&work.scope) {
            return Ok(());
        }
        let name = self.name_of(&work.scope)?;
        let start = Start {
            work: work.print,
            name,
            scope: work.scope.print,
            run: self.holder,
        };
        let added = self.graph.add(&Piece {
            starts: vec![start],
            ..Piece::default()
        })?;
        let attempt = added.attempts.first().copied();
        let attempt = attempt.ok_or(Trouble::Unknown("start"))?;
        self.open.insert(work.scope.clone(), attempt);
        Ok(())
    }

    /// A failure counts from the moment it is seen, also when a later try is green. It is on the
    /// disk on return.
    pub(super) fn red(&mut self, scope: &Scope) -> Answer<()> {
        self.graph.add(&Piece {
            reds: vec![scope.print],
            ..Piece::default()
        })?;
        self.failed.insert(scope.print);
        Ok(())
    }

    /// Takes back everything that is known of a target, after a failure over files that nobody knows
    /// any more.
    pub(super) fn withdraw(&mut self, check: bool, name: &str) -> Answer<()> {
        let name = self.number(new_name(Kind::of(check), name.as_bytes()))?;
        self.graph.add(&Piece {
            withdrawn: vec![name],
            ..Piece::default()
        })?;
        Ok(())
    }

    /// Ends each attempt without an end below the same share of the machine, whose process is gone.
    /// It was stopped, and no failure was seen before that.
    pub(super) fn stopped(&mut self) -> Answer<()> {
        let left = self.graph.open_of(self.holder)?;
        if left.is_empty() {
            return Ok(());
        }
        let stopped = |attempt| End {
            attempt,
            how: How::Stopped,
        };
        self.graph.add(&Piece {
            ends: left.into_iter().map(stopped).collect(),
            ..Piece::default()
        })?;
        Ok(())
    }

    /// Writes `rows` in one go and then ends every attempt that none of them ended.
    pub(super) fn finish(&mut self, rows: Vec<Row>) -> Answer<Vec<Written>> {
        let mut written = Vec::new();
        let mut attempts = Vec::new();
        let mut judged = Vec::new();
        for row in rows {
            match self.open.remove(&row.work.scope) {
                Some(attempt) if attempt.work == row.work.print => {
                    attempts.push(attempt);
                    judged.push(row);
                }
                Some(attempt) => {
                    self.open.insert(row.work.scope.clone(), attempt);
                    let why = "its files moved between its look and its start";
                    written.push(Written::not(row.work.scope.name, why));
                }
                None => {
                    let why = "the run graph does not know its start";
                    written.push(Written::not(row.work.scope.name, why));
                }
            }
        }
        let outcomes = self.outcomes(&judged)?;
        let mut others = Vec::new();
        for (row, outcome) in judged.iter().zip(&outcomes) {
            let old = row.expects.filter(|list| list.life == self.life);
            let of = old.map(|list| list.names).zip(outcome.found);
            others.push(
                of.map(|(old, new)| self.others(old, new.names))
                    .transpose()?,
            );
        }
        let mut waiting = Vec::new();
        let ends = attempts.iter().zip(&judged).zip(outcomes);
        let ends = ends.map(|((attempt, row), outcome)| {
            let waits = row.waits && outcome.state == State::Green;
            let word = waits.then(|| self.graph.waiting(*attempt, outcome.clone()));
            waiting.push(word.map(|word| word.to_bytes()));
            End {
                attempt: *attempt,
                how: match waits {
                    true => How::Stopped,
                    false => How::Judged(outcome),
                },
            }
        });
        let ends: Vec<End> = ends.collect();
        let rest = self.open.drain().map(|(_, attempt)| End {
            attempt,
            how: match self.failed.contains(&attempt.scope) {
                true => How::Lost,
                false => How::Stopped,
            },
        });
        let ends: Vec<End> = ends.into_iter().chain(rest).collect();
        if ends.is_empty() {
            return Ok(written);
        }
        let added = self.graph.add(&Piece {
            ends,
            ..Piece::default()
        })?;
        let judged = judged.into_iter().zip(others).zip(waiting).zip(&attempts);
        written.extend(judged.map(|(((row, others), waiting), attempt)| Written {
            name: row.work.scope.name,
            kept: match waiting {
                Some(_) => Err(WAITS.to_owned()),
                None => became(&added, attempt),
            },
            others,
            waiting,
        }));
        Ok(written)
    }

    /// Writes a green that waited, now that its word is there. One that failed elsewhere meanwhile
    /// is not taken.
    pub(super) fn word(&mut self, waiting: &[u8]) -> Answer<()> {
        let waiting = Waiting::from_bytes(waiting).ok_or(Trouble::Unknown("green"))?;
        self.graph.add(&Piece {
            waited: vec![waiting],
            ..Piece::default()
        })?;
        Ok(())
    }

    /// The outcome of each of `rows`, with every name, list and detail that it points at in the
    /// graph.
    fn outcomes(&mut self, rows: &[Row]) -> Answer<Vec<Outcome>> {
        let over = rows.iter().map(|row| &row.over);
        let snapshots = over.map(|over| over.as_ref().map(|over| self.list_of(over)).transpose());
        let snapshots: Vec<_> = snapshots.collect::<Answer<_>>()?;
        let mut names: Vec<NewName> = Vec::new();
        let mut lists: Vec<Vec<(u8, usize)>> = Vec::new();
        let mut known: HashMap<Print, usize> = HashMap::new();
        let mut list = |entries: Vec<(Role, NewName)>| {
            let place = |(role, name): (Role, NewName)| {
                let place = *known.entry(name.print).or_insert_with(|| {
                    names.push(name);
                    names.len() - 1
                });
                (role as u8, place)
            };
            lists.push(entries.into_iter().map(place).collect());
        };
        for row in rows {
            let rests = row.rests.iter();
            let rests = rests.map(|rest| (rest.role, new_name(Kind::File, &rest.path)));
            list(named(&row.holds).chain(rests).collect());
            list(named(&row.found).collect());
        }
        let prints: Vec<Print> = names.iter().map(|name| name.print).collect();
        let numbers = self.numbers(names)?;
        let set = |list: &Vec<(u8, usize)>| {
            let mut hash = Sha256::new();
            for (role, place) in list {
                feed(&mut hash, &[*role], &prints[*place].0);
            }
            let entry = |&(role, place): &(u8, usize)| Entry {
                role,
                name: numbers[place],
            };
            NewSet {
                print: print_of(hash),
                entries: list.iter().map(entry).collect(),
            }
        };
        let details: Vec<Vec<(u8, NewDetail)>> = rows.iter().map(details).collect();
        let piece = Piece {
            sets: lists.iter().map(set).collect(),
            details: details.iter().flatten().map(|(_, it)| it.clone()).collect(),
            ..Piece::default()
        };
        let added = self.graph.add(&piece)?;
        let mut numbers = added.details.into_iter();
        let at = fastgate_base::time::now_ms();
        // Two lists were added for each row, in this order.
        let (sets, _) = added.sets.as_chunks::<2>();
        let rows = rows.iter().zip(&details).zip(sets).zip(snapshots);
        Ok(rows
            .map(|(((row, details), [reads, found]), snapshot)| Outcome {
                proof: row.proof(),
                asked: row.question(),
                reads: *reads,
                found: Some(Found {
                    names: *found,
                    complete: row.complete,
                }),
                state: row.state(),
                run: self.run,
                at,
                tied: row.tied,
                snapshot,
                made: Vec::new(),
                details: details
                    .iter()
                    .map(|(says, _)| *says)
                    .zip(numbers.by_ref())
                    .collect(),
            })
            .collect())
    }

    fn name_of(&mut self, scope: &Scope) -> Answer<Name> {
        self.number(new_name(scope.kind, scope.name.as_bytes()))
    }

    /// The number of one name, which the graph gets when it does not know it.
    fn number(&mut self, name: NewName) -> Answer<Name> {
        let number = self.numbers(vec![name])?.first().copied();
        number.ok_or(Trouble::Unknown("name"))
    }

    /// The number of each of `names`, which the graph gets where it does not know them. One that can
    /// hold a secret goes there masked. What stands for its whole text tells it from the others.
    fn numbers(&mut self, mut names: Vec<NewName>) -> Answer<Vec<Name>> {
        for name in &mut names {
            if let Some(shown) = (self.masks)(&String::from_utf8_lossy(&name.text)) {
                name.text = shown.into_bytes();
            }
        }
        let piece = Piece {
            names,
            ..Piece::default()
        };
        Ok(self.graph.add(&piece)?.names)
    }
}

/// Why there is no row yet of a green that waits.
const WAITS: &str = "its row comes once the service that it shares has ended well";

/// What the graph did with the result of `attempt`.
fn became(added: &Added, attempt: &Attempt) -> Result<(), String> {
    if added.only_blocks {
        return Err("the disk is full".into());
    }
    match added.refused.contains(attempt) {
        true => Err("it failed elsewhere while it ran".into()),
        false => Ok(()),
    }
}

fn named(things: &Things) -> impl Iterator<Item = (Role, NewName)> {
    let named = |(role, kind, text): &(Role, Kind, Vec<u8>)| (*role, new_name(*kind, text));
    things.0.iter().map(named)
}

/// What else a later reader needs to judge `row`, or to say why two of them are not one.
fn details(row: &Row) -> Vec<(u8, NewDetail)> {
    let mut all = vec![
        (Says::Key, json(&row.parts)),
        (Says::Origin, json(&row.origin)),
    ];
    if let Asked::Some(words) = &row.asked {
        all.push((Says::Asked, words.clone()));
    }
    if !row.facts.0.is_empty() {
        all.push((Says::Facts, json(&row.facts)));
    }
    all.extend(row.built.words().map(|words| (Says::Built, words)));
    all.extend(row.pass.iter().map(|pass| (Says::Pass, json(pass))));
    if !row.rests.is_empty() {
        let mut rests = Vec::new();
        for rest in &row.rests {
            rests.push(rest.role as u8);
            rests.extend(new_name(Kind::File, &rest.path).print.0);
            rests.extend(rest.digest);
        }
        all.push((Says::Rests, rests));
    }
    let one = |(says, bytes): (Says, Vec<u8>)| {
        let mut hash = Sha256::new();
        feed(&mut hash, &[says as u8], &VERSION.to_le_bytes());
        feed(&mut hash, b"bytes", &bytes);
        let detail = NewDetail {
            print: print_of(hash),
            version: VERSION,
            bytes,
        };
        (says as u8, detail)
    };
    all.into_iter().map(one).collect()
}

fn json(value: &impl serde::Serialize) -> Vec<u8> {
    serde_json::to_vec(value).expect("maps of text and numbers are JSON")
}
