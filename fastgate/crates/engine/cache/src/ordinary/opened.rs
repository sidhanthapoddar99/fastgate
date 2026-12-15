//! What each test of a target opened when it last passed, and what stood there. While all that a
//! test opened still stands as it stood, it would do the same again, so it keeps its result. A
//! test is whatever a runner starts on its own: a case, or a test file with its cases.
//!
//! The tests of a target come in groups, such as the cases of one test program. A group has an
//! identity, such as the program's revision, and a new identity ends the group's entries. What a
//! group's tool opens for every test counts for each of them.
//!
//! An entry says what was once true, so nothing that happens later makes it wrong: after an edit
//! and the edit that undoes it, the older pass holds again. A test that the caller says failed
//! loses its entry, such as one that failed although its entry held.

mod look;
mod next;

use super::{MAX_AGE, MAX_ENTRY, Results, feed, read, unavailable, write_ordinary};
use crate::Unkeyable;
use crate::files::Thing;
use fastgate_base::hex;
pub use look::{Look, asked};
use next::Next;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, SystemTime};

/// Counts up when a recorder or what an entry means changes, so an older record is never read.
const FORMAT: &str = "opened files v2";

/// Whether a file of this name can decide how the target's tools read other files. A tool may look
/// for one without any test asking, so it counts for each of them.
pub type Configures<'a> = dyn Fn(&str) -> bool + 'a;

/// Where a target's record lives.
#[derive(Debug, Clone, Copy)]
pub enum Place<'a> {
    /// In the project's store, for every checkout. Its paths are relative to the checkout's top,
    /// and a file counts by its content.
    Shared,
    /// Beside the checkout at this path, for it alone.
    Checkout(&'a Path),
}

/// What a test saw at a path.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Saw {
    pub thing: Thing,
    /// Whether nothing was there, when the recorder tells.
    pub missing: Option<bool>,
}

/// A group of tests, by its name and by what makes it the same one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Group<'a> {
    pub name: &'a str,
    pub identity: &'a str,
}

/// A test that passed, with its cases.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Passed {
    /// The run that started it, and when that run stored it.
    pub origin: String,
    pub saved: SystemTime,
    pub cases: Vec<PassedCase>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PassedCase {
    pub id: String,
    pub skipped: bool,
    pub took: Option<Duration>,
}

/// What the record says of a test.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Known {
    /// It passed, and nothing that it opened changed.
    Passed(Passed),
    /// No record can hold all that it does, for this reason.
    Every(String),
    /// It failed under the recorder and passed without it.
    Unfit,
    /// Nothing that holds now, for this reason.
    Open(String),
}

/// How a test ended that ran.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ended {
    /// It passed, and saw these places of [`Gathered`]. `start` is when it started, when a path
    /// may have changed while it ran.
    Passed {
        saw: Vec<u32>,
        start: Option<SystemTime>,
        cases: Vec<PassedCase>,
    },
    /// It passed, and no record can hold all that it does.
    Every(String),
    Unfit,
    /// It failed in a way that ends its entry, such as although its entry said that it would pass.
    Failed,
}

/// What a run learned, each path once.
#[derive(Default)]
pub struct Gathered {
    things: HashMap<Saw, u32>,
    groups: BTreeMap<(String, String), Learned>,
}

#[derive(Default)]
struct Learned {
    /// What the group's tool opened for every test, when it told.
    shared: Option<Vec<u32>>,
    tests: BTreeMap<String, Ended>,
}

impl Gathered {
    /// The number that stands for `saw` in an [`Ended`].
    pub fn thing(&mut self, saw: Saw) -> u32 {
        let next = u32::try_from(self.things.len()).expect("fewer paths than 4 billion");
        *self.things.entry(saw).or_insert(next)
    }

    pub fn ended(&mut self, group: Group<'_>, test: &str, ended: Ended) {
        let tests = &mut self.learned(group).tests;
        tests.insert(test.to_owned(), ended);
    }

    /// Says that every test of `group` depends on what is at the places `saw`.
    pub fn shared(&mut self, group: Group<'_>, saw: Vec<u32>) {
        self.learned(group).shared = Some(saw);
    }

    fn learned(&mut self, group: Group<'_>) -> &mut Learned {
        let group = (group.name.to_owned(), group.identity.to_owned());
        self.groups.entry(group).or_default()
    }

    pub fn is_empty(&self) -> bool {
        self.groups.is_empty()
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    base: String,
    /// Each path with a state that a test saw there. A path can stand here with more than one.
    things: Vec<(Thing, String)>,
    runs: Vec<(String, SystemTime)>,
    groups: BTreeMap<String, Tests>,
}

#[derive(Default, Clone, Serialize, Deserialize)]
struct Tests {
    identity: String,
    /// What counts for every test of the group, whatever it opened, as places in `things`.
    shared: BTreeSet<u32>,
    /// What every test that passed opened.
    common: BTreeSet<u32>,
    /// What some of them opened beside that.
    sets: Vec<BTreeSet<u32>>,
    tests: BTreeMap<String, Entry>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Entry {
    Passed {
        set: u32,
        run: u32,
        cases: Vec<PassedCase>,
    },
    Every(String),
    Unfit,
    /// This path changed after the test started, so nobody knows which of the two it saw.
    Moved(String),
}

/// What a run found where the record lives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Found {
    Nothing,
    /// A record from other settings.
    Other,
    Same,
}

/// The record of one target, as a run found it.
pub struct Records {
    path: PathBuf,
    record: Record,
    found: Found,
    /// Whether each of the record's things stands as it stood, once anyone asked.
    same: Vec<OnceLock<bool>>,
}

impl Results {
    /// The record of `target` at `place`. `base` is all that counts for every test beside what it
    /// opens.
    pub fn opened(&self, target: &str, place: Place<'_>, base: &[(&str, &str)]) -> Records {
        let mut hash = Sha256::new_with_prefix(FORMAT);
        for (name, value) in base {
            feed(&mut hash, name.as_bytes(), value.as_bytes());
        }
        // A pass that proved wrong ends every record of the target, in each checkout.
        feed(&mut hash, b"doubt", self.doubt(target).as_bytes());
        let base = hex::encode(hash.finalize());
        let path = match place {
            Place::Shared => opened_path(&self.folder, target),
            Place::Checkout(root) => self.memo_path(root, &name(target)),
        };
        let stored = read::<Record>(&path);
        let found = match &stored {
            None => Found::Nothing,
            Some(record) if record.base != base => Found::Other,
            Some(_) => Found::Same,
        };
        let record = stored.filter(|_| found == Found::Same);
        let record = record.unwrap_or_else(|| Record {
            base,
            ..Record::default()
        });
        Records {
            path,
            same: record.things.iter().map(|_| OnceLock::new()).collect(),
            record,
            found,
        }
    }
}

impl Records {
    /// Why the record holds nothing for this run, when it does not.
    pub fn none(&self) -> Option<&'static str> {
        match self.found {
            Found::Nothing => Some("no earlier run recorded what each test opens"),
            Found::Other => Some(
                "the settings, the environment, the tools, the installed packages, a config file \
                 or a link changed",
            ),
            Found::Same => None,
        }
    }

    /// What is known of `test` in `group`, with the checkout as `look` finds it.
    pub fn ask(&self, look: &Look<'_>, group: Group<'_>, test: &str) -> Known {
        self.find(look, group, test, &|at| self.cached(look, at))
    }

    /// Whether the entry of `test` still says that it passes, looking at each path again.
    pub fn holds_again(&self, look: &Look<'_>, group: Group<'_>, test: &str) -> bool {
        let now = self.find(look, group, test, &|at| self.same(look, at));
        matches!(now, Known::Passed(_))
    }

    /// The tests of `group` that keep their result. Fails with why none does, such as a change to
    /// what counts for each of them.
    pub fn holding(
        &self,
        look: &Look<'_>,
        group: Group<'_>,
    ) -> Result<BTreeMap<String, Passed>, String> {
        if let Some(why) = self.none() {
            return Err(why.into());
        }
        let Some(tests) = self.record.groups.get(group.name) else {
            return Ok(BTreeMap::new());
        };
        let changed = |at: &&u32| !self.cached(look, **at);
        if let Some(at) = tests.shared.iter().find(changed) {
            let thing = self.thing_changed(look, *at);
            return Err(format!("{thing}, and every test depends on it"));
        }
        let passed = tests.tests.keys().filter_map(|test| {
            match self.find(look, group, test, &|at| self.cached(look, at)) {
                Known::Passed(passed) => Some((test.clone(), passed)),
                _ => None,
            }
        });
        Ok(passed.collect())
    }

    fn find(
        &self,
        look: &Look<'_>,
        group: Group<'_>,
        test: &str,
        same: &dyn Fn(u32) -> bool,
    ) -> Known {
        const NEW: &str = "it has no record yet";
        let Some(tests) = self.record.groups.get(group.name) else {
            return Known::Open(NEW.into());
        };
        if tests.identity != group.identity {
            return Known::Open("its test program changed".into());
        }
        let (set, run, cases) = match tests.tests.get(test) {
            Some(Entry::Passed { set, run, cases }) => (*set, *run, cases),
            Some(Entry::Every(why)) => return Known::Every(why.clone()),
            Some(Entry::Unfit) => return Known::Unfit,
            Some(Entry::Moved(path)) => {
                let path = Path::new(path);
                let path = path.strip_prefix(look.root()).unwrap_or(path).display();
                return Known::Open(format!("`{path}` changed while it was recorded"));
            }
            None => return Known::Open(NEW.into()),
        };
        let run = self.record.runs.get(run as usize);
        let Some((origin, saved)) = run.filter(|(_, saved)| young(*saved)) else {
            return Known::Open("its record is older than 30 days".into());
        };
        let Some(own) = tests.sets.get(set as usize) else {
            return Known::Open("its record is broken".into());
        };
        let all = tests.shared.iter().chain(&tests.common).chain(own);
        match all.copied().find(|at| !same(*at)) {
            None => Known::Passed(Passed {
                origin: origin.clone(),
                saved: *saved,
                cases: cases.clone(),
            }),
            Some(at) => Known::Open(self.thing_changed(look, at)),
        }
    }

    fn thing_changed(&self, look: &Look<'_>, at: u32) -> String {
        match self.record.things.get(at as usize) {
            Some((thing, _)) => format!("{} changed", thing.shown(look.root())),
            None => "its record is broken".into(),
        }
    }

    fn cached(&self, look: &Look<'_>, at: u32) -> bool {
        let known = self.same.get(at as usize);
        known.is_some_and(|known| *known.get_or_init(|| self.same(look, at)))
    }

    fn same(&self, look: &Look<'_>, at: u32) -> bool {
        let thing = self.record.things.get(at as usize);
        thing.is_some_and(|(thing, was)| look.state(thing).is_some_and(|now| now.text == *was))
    }

    /// Puts what the run `origin` learned beside what was known, with the checkout as `look` finds
    /// it after the run. `is_same` says whether a group still has its identity; one that does not
    /// keeps nothing. A test keeps its older entry when something that it opened changed after its
    /// start, because nobody knows which of the two it saw.
    pub fn keep(
        self,
        gathered: Gathered,
        origin: &str,
        look: &Look<'_>,
        is_same: &dyn Fn(Group<'_>) -> bool,
    ) -> Result<(), Unkeyable> {
        // Another run may have stored its own meanwhile.
        let stored = read::<Record>(&self.path).filter(|now| now.base == self.record.base);
        let was = stored.unwrap_or(self.record);
        let mut next = Next::new(was, (origin, look), is_same);
        let Gathered { things, groups } = gathered;
        let mut saw: Vec<Option<Saw>> = vec![None; things.len()];
        for (thing, at) in things {
            saw[at as usize] = Some(thing);
        }
        for ((name, identity), learned) in groups {
            let group = Group {
                name: &name,
                identity: &identity,
            };
            if is_same(group) {
                next.add(group, (learned.shared, learned.tests), &saw)
                    .map_err(Unkeyable)?;
            }
        }
        let data = serde_json::to_vec(&next.packed()).map_err(unavailable)?;
        if data.len() > MAX_ENTRY {
            return Err(Unkeyable(
                "the record of what each test opens is too large".into(),
            ));
        }
        write_ordinary(&self.path, &data).map_err(unavailable)
    }

    /// Deletes the record, so that no test keeps its result until a run records all again.
    pub fn forget(self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn young(saved: SystemTime) -> bool {
    let age = SystemTime::now().duration_since(saved);
    age.is_ok_and(|age| age <= MAX_AGE)
}

fn name(target: &str) -> String {
    let mut hash = Sha256::new();
    feed(&mut hash, FORMAT.as_bytes(), target.as_bytes());
    hex::encode(hash.finalize())
}

/// Where the shared record of `target` lives. It must go when the target's passes do.
pub(super) fn opened_path(folder: &Path, target: &str) -> PathBuf {
    folder.join(format!("stat-{}.json", name(target)))
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_groups;
