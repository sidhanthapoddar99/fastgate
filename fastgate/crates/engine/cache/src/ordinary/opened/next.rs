//! The next record of a target: what was known, with what a run learned put beside it.

use super::{Ended, Entry, Group, Look, PassedCase, Record, Saw, Tests, young};
use crate::files::{State, Thing};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::time::SystemTime;

/// A test's entry on the way into the next record, with its places in [`Next::things`].
enum Row {
    Passed {
        saw: BTreeSet<u32>,
        run: u32,
        cases: Vec<PassedCase>,
    },
    Other(Entry),
}

/// A group on the way into the next record.
#[derive(Default)]
struct Rows {
    identity: String,
    shared: BTreeSet<u32>,
    tests: BTreeMap<String, Row>,
}

pub(super) struct Next<'a> {
    look: &'a Look<'a>,
    base: String,
    places: HashMap<(Thing, String), u32>,
    things: Vec<(Thing, String)>,
    runs: Vec<(String, SystemTime)>,
    groups: BTreeMap<String, Rows>,
    /// What stands at each place that the run's tests saw.
    now: HashMap<u32, Option<(u32, State)>>,
}

impl<'a> Next<'a> {
    /// Starts from `was`, with each group that `is_same` keeps and each entry that is young enough.
    pub(super) fn new(
        was: Record,
        (origin, look): (&str, &'a Look<'a>),
        is_same: &dyn Fn(Group<'_>) -> bool,
    ) -> Self {
        let mut next = Self {
            look,
            base: was.base.clone(),
            places: HashMap::new(),
            things: Vec::new(),
            runs: vec![(origin.to_owned(), SystemTime::now())],
            groups: BTreeMap::new(),
            now: HashMap::new(),
        };
        let mut moved: HashMap<u32, u32> = HashMap::new();
        for (name, tests) in &was.groups {
            let group = Group {
                name,
                identity: &tests.identity,
            };
            if is_same(group) {
                let rows = next.carry(&was, tests, &mut moved);
                next.groups.insert(name.clone(), rows);
            }
        }
        next
    }

    fn carry(&mut self, was: &Record, tests: &Tests, moved: &mut HashMap<u32, u32>) -> Rows {
        let shared = tests.shared.iter().map(|at| self.moved(was, moved, *at));
        let mut rows = Rows {
            identity: tests.identity.clone(),
            shared: shared.collect::<Option<_>>().unwrap_or_default(),
            tests: BTreeMap::new(),
        };
        for (test, entry) in &tests.tests {
            let row = match entry {
                Entry::Passed { set, run, cases } => {
                    let run = was.runs.get(*run as usize).filter(|(_, at)| young(*at));
                    let own = tests.sets.get(*set as usize);
                    let Some((run, own)) = run.zip(own) else {
                        continue;
                    };
                    let saw = tests.common.iter().chain(own);
                    let saw = saw.map(|at| self.moved(was, moved, *at)).collect();
                    let Some(saw) = saw else { continue };
                    let run = self.run(run);
                    let cases = cases.clone();
                    Row::Passed { saw, run, cases }
                }
                other => Row::Other(other.clone()),
            };
            rows.tests.insert(test.clone(), row);
        }
        rows
    }

    /// The place in the next record of the place `at` of `was`.
    fn moved(&mut self, was: &Record, moved: &mut HashMap<u32, u32>, at: u32) -> Option<u32> {
        if let Some(to) = moved.get(&at) {
            return Some(*to);
        }
        let to = self.place(was.things.get(at as usize)?.clone());
        moved.insert(at, to);
        Some(to)
    }

    fn place(&mut self, thing: (Thing, String)) -> u32 {
        if let Some(at) = self.places.get(&thing) {
            return *at;
        }
        let at = u32::try_from(self.things.len()).expect("fewer paths than 4 billion");
        self.things.push(thing.clone());
        self.places.insert(thing, at);
        at
    }

    fn run(&mut self, run: &(String, SystemTime)) -> u32 {
        let at = self.runs.iter().position(|known| known == run);
        let at = at.unwrap_or_else(|| {
            self.runs.push(run.clone());
            self.runs.len() - 1
        });
        u32::try_from(at).expect("fewer runs than 4 billion")
    }

    /// Puts what a run learned of `group` in place of what was known. Fails with what counts for
    /// every test of the group and that nothing can stand for.
    pub(super) fn add(
        &mut self,
        group: Group<'_>,
        (shared, ended): (Option<Vec<u32>>, BTreeMap<String, Ended>),
        saw: &[Option<Saw>],
    ) -> Result<(), String> {
        let mut rows = self.groups.remove(group.name).unwrap_or_default();
        if rows.identity != group.identity {
            rows = Rows {
                identity: group.identity.to_owned(),
                ..Rows::default()
            };
        }
        if let Some(shared) = shared {
            self.shared(&mut rows, &shared, (&ended, saw))?;
        }
        for (test, ended) in ended {
            self.end(&mut rows.tests, test, ended, saw);
        }
        self.groups.insert(group.name.to_owned(), rows);
        Ok(())
    }

    /// Puts `shared`, what the group's tool opened for every test, in `rows`. A test that kept
    /// its older entry may need what the tool opened for it back then, so that stays.
    fn shared(
        &mut self,
        rows: &mut Rows,
        shared: &[u32],
        (ended, saw): (&BTreeMap<String, Ended>, &[Option<Saw>]),
    ) -> Result<(), String> {
        let place = |at: &u32| self.held(*at, saw, None).ok_or(*at);
        let shared: Result<BTreeSet<u32>, u32> = shared.iter().map(place).collect();
        let shared =
            shared.map_err(|at| format!("nothing can stand for {}", self.shown(at, saw)))?;
        let carried = |(test, row): (&String, &Row)| {
            matches!(row, Row::Passed { .. }) && !ended.contains_key(test)
        };
        if !rows.tests.iter().any(carried) {
            rows.shared.clear();
        }
        rows.shared.extend(shared);
        Ok(())
    }

    fn end(
        &mut self,
        rows: &mut BTreeMap<String, Row>,
        test: String,
        ended: Ended,
        saw: &[Option<Saw>],
    ) {
        let row = match ended {
            Ended::Passed {
                saw: own,
                start,
                cases,
            } => {
                let own = own.iter().map(|at| self.held(*at, saw, start).ok_or(*at));
                match own.collect::<Result<BTreeSet<_>, _>>() {
                    Ok(saw) => Row::Passed { saw, run: 0, cases },
                    Err(_) if matches!(rows.get(&test), Some(Row::Passed { .. })) => return,
                    // Nothing can stand for it, so the test has no record.
                    Err(at) if self.now.get(&at).is_some_and(Option::is_none) => {
                        rows.remove(&test);
                        return;
                    }
                    Err(at) => {
                        let saw = saw.get(at as usize).and_then(Option::as_ref);
                        let path = saw.map_or("", |saw| saw.thing.path());
                        Row::Other(Entry::Moved(path.to_owned()))
                    }
                }
            }
            Ended::Every(why) => Row::Other(Entry::Every(why)),
            Ended::Unfit => Row::Other(Entry::Unfit),
            Ended::Failed => {
                rows.remove(&test);
                return;
            }
        };
        rows.insert(test, row);
    }

    fn shown(&self, at: u32, saw: &[Option<Saw>]) -> String {
        let saw = saw.get(at as usize).and_then(Option::as_ref);
        saw.map_or_else(String::new, |saw| saw.thing.shown(self.look.root()))
    }

    /// The place of what a test that started at `start` saw, when it still stands there. Where
    /// nothing was, nothing is left to look at, and the test itself may have made something since.
    fn held(&mut self, at: u32, saw: &[Option<Saw>], start: Option<SystemTime>) -> Option<u32> {
        if !self.now.contains_key(&at) {
            let saw = saw.get(at as usize)?.as_ref()?;
            let state = match saw.missing {
                Some(true) => Some(State::missing()),
                _ => self.look.state(&saw.thing),
            };
            let state =
                state.filter(|state| saw.missing.is_none_or(|was| state.is_missing() == was));
            let now = state.map(|state| {
                let place = self.place((saw.thing.clone(), state.text.clone()));
                (place, state)
            });
            self.now.insert(at, now);
        }
        let (place, state) = self.now.get(&at)?.as_ref()?;
        start
            .is_none_or(|start| state.held_at(start))
            .then_some(*place)
    }

    /// The record, with what all tests of a group share written once.
    pub(super) fn packed(self) -> Record {
        let groups = self
            .groups
            .into_iter()
            .map(|(name, rows)| (name, pack(rows)));
        Record {
            groups: groups.collect(),
            base: self.base,
            things: self.things,
            runs: self.runs,
        }
    }
}

fn pack(rows: Rows) -> Tests {
    let mut tests = Tests {
        identity: rows.identity,
        shared: rows.shared,
        ..Tests::default()
    };
    let mut all = rows.tests.values().filter_map(|row| match row {
        Row::Passed { saw, .. } => Some(saw),
        Row::Other(_) => None,
    });
    tests.common = all.next().cloned().unwrap_or_default();
    for saw in all {
        tests.common.retain(|at| saw.contains(at));
    }
    let mut sets: HashMap<BTreeSet<u32>, u32> = HashMap::new();
    for (test, row) in rows.tests {
        let entry = match row {
            Row::Other(entry) => entry,
            Row::Passed {
                mut saw,
                run,
                cases,
            } => {
                saw.retain(|at| !tests.common.contains(at));
                let next = u32::try_from(sets.len()).expect("fewer tests than 4 billion");
                let set = *sets.entry(saw).or_insert_with_key(|saw| {
                    tests.sets.push(saw.clone());
                    next
                });
                Entry::Passed { set, run, cases }
            }
        };
        tests.tests.insert(test, entry);
    }
    tests
}
