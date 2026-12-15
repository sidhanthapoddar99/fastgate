//! What each test file of a target opened in its last green run, and the cases it passed. A test
//! file whose record still matches the checkout keeps its result. A record is content checked, so
//! every checkout of the project shares the target's one record.

mod checkout;

use super::{Results, VerdictKey, read, unavailable, write_ordinary};
use crate::Unkeyable;
use crate::declared::Whole;
use crate::key::feed;
use checkout::{Checkout, Thing, With};
use fastgate_base::hex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Counts up when the recorder or what a record means changes, so an older record is never read.
const FORMAT: &str = "opened files v1";

/// What a tool's recorder wrote. Paths are relative to the checkout's top, with `/`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Recorded {
    v: u32,
    /// Why the record is not whole, so nothing may rest on it.
    pub why: Option<String>,
    /// What belongs to no single test file, so it counts for each.
    shared: Opened,
    tests: BTreeMap<String, Opened>,
}

/// What one test file opened.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct Opened {
    /// Each file that it read or looked for, there or not.
    files: BTreeSet<String>,
    /// Each folder whose names it listed.
    folders: BTreeSet<String>,
    /// Each folder that it listed with everything below.
    trees: BTreeSet<String>,
    /// The last part of each path that it imported, which a new file could answer.
    names: BTreeSet<String>,
    /// Why no record can hold all that it read.
    always: BTreeSet<String>,
}

/// A test file that passed, with the cases it has.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PassedFile {
    /// The run that started it, and when that run stored it.
    pub origin: String,
    pub saved: SystemTime,
    pub cases: Vec<PassedCase>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PassedCase {
    pub id: String,
    pub skipped: bool,
    pub took: Option<std::time::Duration>,
}

/// Whether a file of this name can decide how the target's tools read other files. A tool may look
/// for one without any test file asking, so it counts for each of them.
pub type Configures<'a> = dyn Fn(&str) -> bool + 'a;

/// The test files that keep their result, by path, or why none does.
pub type Kept = Result<BTreeMap<String, PassedFile>, String>;

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    base: String,
    /// Everything that any test file opened, each once, with what stood for it.
    things: Vec<(Thing, String)>,
    everywhere: BTreeSet<usize>,
    files: BTreeMap<String, (BTreeSet<usize>, PassedFile)>,
}

/// What a run proved about the test files of a target.
pub struct Proved<'a> {
    pub recorded: Recorded,
    /// The test files that ran to a green end.
    pub passed: BTreeMap<String, PassedFile>,
    /// The test files that kept their result and did not run.
    pub kept: &'a BTreeSet<String>,
    pub configures: &'a Configures<'a>,
}

impl Results {
    /// The test files of `target` whose earlier result holds over `whole`, the checkout as it is.
    pub fn kept_files(
        &self,
        target: &str,
        key: &VerdictKey,
        whole: &Whole,
        configures: &Configures<'_>,
    ) -> Kept {
        let path = opened_path(&self.folder, target);
        let Some(record) = read::<Record>(&path) else {
            return Err("no earlier run recorded what each test file opens".into());
        };
        let checkout = Checkout::of(whole, configures);
        if record.base != base(key, &checkout) {
            return Err(
                "the settings, the environment, the tools, the installed packages, a config \
                 file or a link changed"
                    .into(),
            );
        }
        let mut changed = BTreeSet::new();
        for (at, (thing, was)) in record.things.iter().enumerate() {
            if checkout.state(thing).as_ref() != Some(was) {
                changed.insert(at);
            }
        }
        if let Some(at) = record.everywhere.intersection(&changed).next() {
            let path = &record.things.get(*at).ok_or("its record is broken")?.0;
            return Err(format!("{path} changed, and every test file depends on it"));
        }
        let young = |file: &PassedFile| {
            let age = SystemTime::now().duration_since(file.saved);
            age.is_ok_and(|age| age <= super::MAX_AGE)
        };
        let files = record.files.into_iter();
        let same = files.filter(|(_, (own, file))| own.is_disjoint(&changed) && young(file));
        Ok(same.map(|(path, (_, file))| (path, file)).collect())
    }

    /// Puts what a run proved in the place of the target's record. `whole` is the checkout, which
    /// did not change while the run went. A test file that neither passed nor was kept loses its
    /// entry. Gives why no test file can keep its result, if none can.
    pub fn keep_files(
        &self,
        target: &str,
        key: &VerdictKey,
        whole: &Whole,
        proved: Proved<'_>,
    ) -> Result<(), Unkeyable> {
        let path = opened_path(&self.folder, target);
        if let Some(why) = proved.recorded.refusal() {
            let _ = std::fs::remove_file(&path);
            return Err(Unkeyable(why));
        }
        let checkout = Checkout::of(whole, proved.configures);
        let mut record = Record {
            base: base(key, &checkout),
            ..Record::default()
        };
        let mut things = Things::of(&checkout);
        if !proved.kept.is_empty() {
            let old = read::<Record>(&path).filter(|old| old.base == record.base);
            let old = old.ok_or_else(|| Unkeyable("another run replaced the record".into()))?;
            record.carry(&old, proved.kept, &mut things)?;
        }
        record.add(proved, &mut things).map_err(Unkeyable)?;
        record.things = things.rows;
        let data = serde_json::to_vec(&record).map_err(unavailable)?;
        if data.len() > super::MAX_ENTRY {
            return Err(Unkeyable(
                "the record of the opened files is too large".into(),
            ));
        }
        write_ordinary(&path, &data).map_err(unavailable)
    }
}

impl Record {
    /// Takes the test files in `kept` over from `old`, the record that kept them.
    fn carry(
        &mut self,
        old: &Record,
        kept: &BTreeSet<String>,
        things: &mut Things<'_, '_>,
    ) -> Result<(), Unkeyable> {
        let mut moved = |own: &BTreeSet<usize>| {
            let own = own.iter().map(|at| things.again(old.things.get(*at)?));
            own.collect::<Option<BTreeSet<_>>>()
        };
        let everywhere = moved(&old.everywhere);
        self.everywhere = everywhere.ok_or_else(|| Unkeyable("the checkout changed".into()))?;
        let files = old.files.iter().filter(|(file, _)| kept.contains(*file));
        for (file, (own, result)) in files {
            if let Some(own) = moved(own) {
                self.files.insert(file.clone(), (own, result.clone()));
            }
        }
        Ok(())
    }

    /// Adds the test files that passed. Fails with the path that counts for each test file and that
    /// nothing can stand for.
    fn add(&mut self, proved: Proved<'_>, things: &mut Things<'_, '_>) -> Result<(), String> {
        let (recorded, mut passed) = (proved.recorded, proved.passed);
        self.everywhere.extend(things.add(&recorded.shared, None)?);
        for (file, opened) in &recorded.tests {
            if let Some(result) = passed.remove(file)
                && opened.always.is_empty()
                && let Ok(own) = things.add(opened, Some(file))
            {
                self.files.insert(file.clone(), (own, result));
            }
        }
        Ok(())
    }
}

impl Recorded {
    /// Reads what the recorder left as `text`.
    pub fn parse(text: &str) -> Result<Self, String> {
        let read: Self = serde_json::from_str(text).map_err(|why| why.to_string())?;
        (read.v == 1)
            .then_some(read)
            .ok_or_else(|| "it has another version".into())
    }

    /// The test files that it names.
    pub fn files(&self) -> impl Iterator<Item = &str> {
        self.tests.keys().map(String::as_str)
    }

    /// Why no test file can keep its result after this run.
    pub fn refusal(&self) -> Option<String> {
        let always = self.shared.always.first();
        let always = always
            .map(|why| format!("the test tool's own process reads what no record holds: {why}"));
        self.why.clone().or(always)
    }

    /// How many test files run every time, because no record can hold all that they read.
    pub fn always(&self) -> usize {
        let tests = self.tests.values();
        tests.filter(|test| !test.always.is_empty()).count()
    }
}

/// Where the record of `target` lives. It must go when the target's passes do.
pub(super) fn opened_path(folder: &Path, target: &str) -> PathBuf {
    let mut hash = Sha256::new();
    feed(&mut hash, FORMAT.as_bytes(), target.as_bytes());
    folder.join(format!("stat-{}.json", hex::encode(hash.finalize())))
}

/// Everything that counts for each test file of the target, whatever it opens: its key but for the
/// checkout's files, and of those the ones that configure tools or lead to other places.
fn base(key: &VerdictKey, checkout: &Checkout<'_>) -> String {
    let mut hash = Sha256::new_with_prefix(FORMAT);
    for (name, value) in key.parts.iter().filter(|(name, _)| *name != "files") {
        feed(&mut hash, name.as_bytes(), value.as_bytes());
    }
    hash.update(checkout.configs());
    hex::encode(hash.finalize())
}

/// What a new record holds so far, each thing once.
struct Things<'c, 'w> {
    checkout: &'c Checkout<'w>,
    rows: Vec<(Thing, String)>,
    places: BTreeMap<Thing, usize>,
}

impl<'c, 'w> Things<'c, 'w> {
    fn of(checkout: &'c Checkout<'w>) -> Self {
        Self {
            checkout,
            rows: Vec::new(),
            places: BTreeMap::new(),
        }
    }

    /// The places of all that `opened` names, with the test file `own`. Fails with the path that
    /// nothing can stand for, such as a file that Git ignores.
    fn add(&mut self, opened: &Opened, own: Option<&str>) -> Result<BTreeSet<usize>, String> {
        let file = opened.files.iter().map(String::as_str).chain(own);
        let thing = |with: With| move |text: &str| Thing(with, text.to_owned());
        let mut all: BTreeSet<Thing> = file.clone().map(thing(With::File)).collect();
        all.extend(
            opened
                .folders
                .iter()
                .map(|text| Thing(With::Folder, text.clone())),
        );
        all.extend(
            opened
                .trees
                .iter()
                .map(|text| Thing(With::Tree, text.clone())),
        );
        // A path without an extension can be answered by a file that has one.
        let names = opened.names.iter().map(String::as_str).chain(file);
        all.extend(
            names
                .flat_map(checkout::asked)
                .map(|name| Thing(With::Name, name)),
        );
        all.into_iter().map(|thing| self.place(thing)).collect()
    }

    fn place(&mut self, thing: Thing) -> Result<usize, String> {
        if let Some(at) = self.places.get(&thing) {
            return Ok(*at);
        }
        let state = self.checkout.state(&thing);
        let state = state.ok_or_else(|| format!("nothing can stand for {thing}"))?;
        self.places.insert(thing.clone(), self.rows.len());
        self.rows.push((thing, state));
        Ok(self.rows.len() - 1)
    }

    /// The place of a thing of the record before, if it still is what it was.
    fn again(&mut self, (thing, was): &(Thing, String)) -> Option<usize> {
        let at = self.place(thing.clone()).ok()?;
        (self.rows[at].1 == *was).then_some(at)
    }
}

#[cfg(test)]
mod tests;
