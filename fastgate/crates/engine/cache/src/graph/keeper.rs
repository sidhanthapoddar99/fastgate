//! Writes into one graph what a run tells of its works. It lives on the thread of
//! [`super::Beside`].

mod signs;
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
use signs::Signs;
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
    pub(super) holder: u64,
    pub(super) masks: Masks,
    /// How often this process has begun the graph anew. A number of a thing in it says nothing in
    /// the next one.
    pub(super) life: u32,
    /// The attempts of this process that have not ended.
    open: HashMap<Scope, Attempt>,
    /// The scopes in which this process saw a failure.
    failed: HashSet<Print>,
    pub(super) lists: Lists,
    pub(super) signs: Signs,
    /// Whether it looked for attempts that a lost run left.
    looked: bool,
    /// Whether the disk had no room for something.
    pub(super) full: bool,
}

impl Keeper {
    /// Opens the graph, or begins one that is spoiled anew and says so.
    pub(super) fn open(found: beside::Found, say: &dyn Fn(&str)) -> Answer<Self> {
        let (folder, numbers) = (found.folder, found.numbers);
        let graph = match Graph::open(&folder) {
            Err(trouble @ Trouble::Spoiled { .. }) => {
                let graph = Graph::start_over(&folder, None)?;
                say(&anew(&trouble));
                graph
            }
            graph => graph?,
        };
        Ok(Self {
            signs: Signs::new(&folder, numbers.holder),
            looked: false,
            full: false,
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

    /// Ends what was begun by runs that are gone. A run looks for them once: before its first attempt,
    /// or when an attempt of another one lies in its way. Nobody knows what they saw, so each of their
    /// attempts is a failure from now on: no older green answers any more, and one of a run that begins
    /// after this does.
    pub(super) fn end_lost(&mut self) -> Answer<()> {
        if std::mem::replace(&mut self.looked, true) {
            return Ok(());
        }
        let graph = &mut self.graph;
        let ended: Answer<()> = self.signs.end_lost(|run| {
            let ends = graph.open_of(run)?.into_iter().map(|attempt| End {
                attempt,
                how: How::Lost,
            });
            graph.add(&Piece {
                ends: ends.collect(),
                ..Piece::default()
            })?;
            Ok(())
        });
        match ended {
            // Nothing from before them answers while they are open. The next run tries again.
            Err(trouble) if trouble.is_full() => Ok(()),
            ended => ended,
        }
    }

    /// Says that each of `works` is about to run, in one write to the graph.
    pub(super) fn starts(&mut self, works: &[Work], replace: bool) -> Answer<()> {
        let mut seen = HashSet::new();
        let pending: Vec<&Work> = works
            .iter()
            .filter(|w| !self.open.contains_key(&w.scope) && seen.insert(&w.scope))
            .collect();
        if pending.is_empty() {
            return Ok(());
        }
        self.end_lost()?;
        self.signs.live().map_err(|why| Trouble::Disk {
            path: self.folder.clone(),
            what: "given a sign of this run",
            why,
        })?;
        let new_names: Vec<_> = pending.iter().map(|w| w.scope.owner()).collect();
        let names = self.numbers(new_names)?;
        let starts: Vec<_> = pending
            .iter()
            .zip(names)
            .map(|(work, name)| Start {
                work: work.print,
                name,
                scope: work.scope.print,
                run: self.holder,
            })
            .collect();
        let reds = if replace {
            starts.iter().map(|start| start.scope).collect()
        } else {
            Vec::new()
        };
        let added = self.graph.add(&Piece {
            reds,
            starts,
            ..Piece::default()
        })?;
        if added.attempts.len() != pending.len() {
            return Err(Trouble::Unknown("start"));
        }
        for (work, attempt) in pending.into_iter().zip(added.attempts) {
            self.open.insert(work.scope.clone(), attempt);
        }
        Ok(())
    }

    /// A failure counts from the moment it is seen, also when a later try is green. It is on the
    /// disk on return.
    pub(super) fn red(&mut self, scope: &Scope) -> Answer<()> {
        self.reds(std::slice::from_ref(scope))
    }

    /// Records failures for all of `scopes` in one write to the graph.
    pub(super) fn reds(&mut self, scopes: &[Scope]) -> Answer<()> {
        if scopes.is_empty() {
            return Ok(());
        }
        let reds: Vec<_> = scopes.iter().map(|s| s.print).collect();
        self.graph.add(&Piece {
            reds,
            ..Piece::default()
        })?;
        self.failed.extend(scopes.iter().map(|s| s.print));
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
        let written = self.end_all(rows)?;
        self.signs.end();
        Ok(written)
    }

    // A check that created declared files has a second row immediately after the first.
    // Its late start covers concurrent failures from then on. Check the earlier interval too.
    fn created_still_counts(&mut self, original: &Scope, work: &Work) -> Answer<bool> {
        let Some(first) = self.open.get(original) else {
            return Ok(false);
        };
        let known = self.graph.find(&[work.print()])?.pop().flatten();
        Ok(known
            .is_some_and(|entry| first.started > entry.last_red && first.started > entry.withdrawn))
    }

    fn end_all(&mut self, mut rows: Vec<Row>) -> Answer<Vec<Written>> {
        for at in (1..rows.len()).rev() {
            let (first, second) = (&rows[at - 1], &rows[at]);
            if first.target() == second.target()
                && first.work().scope() != second.work().scope()
                && !self.created_still_counts(first.work().scope(), second.work())?
            {
                rows.remove(at);
            }
        }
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
                    let why = match self.full {
                        true => FULL,
                        false => "the run graph does not know its start",
                    };
                    written.push(Written::not(row.work.scope.name, why));
                }
            }
        }
        let outcomes = match self.outcomes(&judged) {
            Err(trouble) if trouble.is_full() => {
                for (row, attempt) in judged.into_iter().zip(attempts) {
                    if row.state() != State::Green {
                        self.failed.insert(attempt.scope);
                    }
                    written.push(Written::not(row.work.scope.name.clone(), FULL));
                    self.open.insert(row.work.scope, attempt);
                }
                self.end_open(Vec::new())?;
                return Ok(written);
            }
            outcomes => outcomes?,
        };
        let changes = self.changes(&judged, &outcomes);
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
        let ends = ends.collect();
        let added = self.end_open(ends)?;
        let judged = judged.into_iter().zip(waiting).zip(&attempts);
        written.extend(
            judged
                .zip(changes)
                .map(|(((row, waiting), attempt), changes)| Written {
                    changes,
                    name: row.work.scope.name,
                    kept: match waiting {
                        Some(_) => Err(WAITS.to_owned()),
                        None => became(&added, attempt),
                    },
                    waiting,
                }),
        );
        Ok(written)
    }

    /// Writes `ends`, and ends every attempt that is open beside them. One that saw a failure is lost,
    /// and one that saw none says nothing.
    fn end_open(&mut self, mut ends: Vec<End>) -> Answer<Added> {
        ends.extend(self.open.drain().map(|(_, attempt)| End {
            attempt,
            how: match self.failed.contains(&attempt.scope) {
                true => How::Lost,
                false => How::Stopped,
            },
        }));
        self.graph.add(&Piece {
            ends,
            ..Piece::default()
        })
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
        let explain = rows
            .iter()
            .flat_map(|row| &row.over)
            .any(|over| over.compare.is_some());
        let over = rows.iter().map(|row| &row.over);
        let snapshots = over.map(|over| {
            over.as_ref()
                .map(|over| self.list_of(over, explain))
                .transpose()
        });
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
        let added = self.things(&piece)?;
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
        Ok(self.things(&piece)?.names)
    }

    /// Adds things whose numbers the next piece needs. A full disk takes none of them.
    fn things(&mut self, piece: &Piece) -> Answer<Added> {
        let added = self.graph.add(piece)?;
        match added.only_blocks {
            true => Err(Trouble::Full),
            false => Ok(added),
        }
    }
}

const FULL: &str = "the disk is full";

/// The line for a graph that a new one takes the place of.
pub(super) fn anew(trouble: &Trouble) -> String {
    format!("{trouble}, so it was begun anew")
}

/// Why there is no row yet of a green that waits.
const WAITS: &str = "its row comes once the service that it shares has ended well";

/// What the graph did with the result of `attempt`.
fn became(added: &Added, attempt: &Attempt) -> Result<(), String> {
    if added.only_blocks {
        return Err(FULL.into());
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
    if !row.tools.is_empty() {
        all.push((Says::Tools, json(&row.tools)));
    }
    if !row.facts.0.is_empty() {
        all.push((Says::Facts, json(&row.facts)));
    }
    all.extend(row.built.words().map(|words| (Says::Built, words)));
    all.extend(
        row.scripts
            .iter()
            .map(|value| (Says::ScriptOutput, json(value))),
    );
    let verdict = row.verdict.iter();
    all.extend(verdict.map(|verdict| (Says::Verdict, json(verdict))));
    all.extend(row.held.iter().map(|held| (Says::Held, json(held))));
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
