//! The tests CTest knows, by fastgate's case IDs: the test's program, a space and the test's name.

use fastgate_run::CaseId;
use fastgate_run::contract::Filter;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// The group of a test whose command is not a program the project builds, such as a script.
const NO_PROGRAM: &str = "ctest";

#[derive(Deserialize)]
struct Document {
    kind: String,
    tests: Vec<Test>,
}

#[derive(Deserialize, Serialize)]
struct Test {
    name: String,
    /// Absent when CTest cannot find the program.
    #[serde(default)]
    command: Vec<String>,
    #[serde(default)]
    properties: Vec<Property>,
}

#[derive(Deserialize, Serialize)]
struct Property {
    name: String,
    value: Value,
}

impl Test {
    fn property(&self, name: &str) -> Option<&Value> {
        let mut all = self.properties.iter();
        all.find(|property| property.name == name)
            .map(|property| &property.value)
    }

    /// The words of a property that holds a list, or one word.
    fn words(&self, name: &str) -> Vec<String> {
        match self.property(name) {
            Some(Value::Array(all)) => all
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect(),
            Some(Value::String(one)) => one.split(';').map(str::to_owned).collect(),
            _ => Vec::new(),
        }
    }

    /// Whether CTest runs the test with no other (`RUN_SERIAL`), or grants it resources or more
    /// than one core, which a second call of CTest would grant again.
    fn holds_the_machine(&self) -> bool {
        let one_core = match self.property("PROCESSORS") {
            None => true,
            Some(cores) => cores.as_u64() == Some(1),
        };
        self.property("RUN_SERIAL") == Some(&Value::Bool(true))
            || self.property("RESOURCE_GROUPS").is_some()
            || !one_core
    }

    /// Whether the test runs after `first`. CTest lists the set-up of its fixtures as such too.
    fn after(&self, first: &Test) -> bool {
        let before = self.property("DEPENDS").and_then(Value::as_array);
        let mut names = before.into_iter().flatten();
        names.any(|name| name == first.name.as_str())
    }
}

/// CTest's tests in its own order, which is the order of its report too.
pub(crate) struct Tests {
    tests: Vec<(Test, CaseId)>,
}

impl Tests {
    /// Reads what `ctest --show-only=json-v1` printed for the build in `dir`.
    pub(crate) fn read(printed: &str, dir: &Path) -> Result<Self, String> {
        let unread = |why: &dyn std::fmt::Display| format!("CTest's list could not be read: {why}");
        let document: Document = serde_json::from_str(printed).map_err(|why| unread(&why))?;
        if document.kind != "ctestInfo" {
            return Err(unread(&format!("it is a `{}`", document.kind)));
        }
        let mut seen = BTreeMap::new();
        let tests = document.tests.into_iter().map(|test| {
            let program = test.command.first().map(Path::new);
            let built = program.filter(|program| program.starts_with(dir));
            let program = built.and_then(Path::file_stem).map_or_else(
                || NO_PROGRAM.to_owned(),
                |stem| stem.to_string_lossy().replace(' ', "_"),
            );
            let mut id = format!("{program} {}", test.name);
            // Two folders of a project may each have a test of one name.
            let count = seen.entry(id.clone()).or_insert(0_u32);
            *count += 1;
            if *count > 1 {
                id = format!("{id} [#{count}]");
            }
            (test, CaseId(id))
        });
        Ok(Self {
            tests: tests.collect(),
        })
    }

    pub(crate) fn ids(&self) -> Vec<CaseId> {
        self.tests.iter().map(|(_, id)| id.clone()).collect()
    }

    /// The tests `filter` takes.
    pub(crate) fn chosen(&self, filter: Option<&Filter>) -> BTreeSet<&CaseId> {
        let ids = self.tests.iter().map(|(_, id)| id);
        ids.filter(|id| filter.is_none_or(|filter| filter.matches(id)))
            .collect()
    }

    /// What CTest's `-I` reads to run only the tests `taken`, with the tests that set up what those
    /// need. CTest counts the tests it listed, and drops a last line that does not end.
    pub(crate) fn numbers(&self, taken: &BTreeSet<&CaseId>) -> String {
        let tests = self.tests.iter().enumerate();
        let taken = tests.filter(|(_, (_, id))| taken.contains(id));
        let numbers: Vec<String> = taken.map(|(at, _)| (at + 1).to_string()).collect();
        format!("0,0,0,{}\n", numbers.join(","))
    }

    /// The tests `apart` with every test that has to run in the same call of CTest:
    /// - one that the project runs after one of them, because it may read what that one left;
    /// - one that sets up a fixture for them alone, because a second call would set it up again
    ///   with no clean-up between;
    /// - one of the same name, because the report tells those apart by their order alone.
    pub(crate) fn with_bound<'t>(
        &'t self,
        mut apart: BTreeSet<&'t CaseId>,
    ) -> BTreeSet<&'t CaseId> {
        loop {
            let known = apart.len();
            let (here, others): (Vec<_>, Vec<_>) =
                self.tests.iter().partition(|(_, id)| apart.contains(id));
            let here: Vec<&Test> = here.into_iter().map(|(test, _)| test).collect();
            let bound = |test: &Test| {
                let sets_up = test.property("FIXTURES_SETUP").is_some();
                let mut others = others.iter();
                here.iter()
                    .any(|known| known.name == test.name || test.after(known))
                    || sets_up
                        && here.iter().any(|known| known.after(test))
                        && !others.any(|(other, _)| other.after(test))
            };
            let more = others.iter().filter(|(test, _)| bound(test));
            apart.extend(more.map(|(_, id)| id));
            if apart.len() == known {
                return apart;
            }
        }
    }

    /// Whether the tests `apart` may run in a call of CTest of their own while those `beside` run
    /// in another. Each call keeps its own tests' order, locks and fixtures, and knows nothing of
    /// the other's, and each adds the set-up and clean-up of the fixtures its tests need. So of
    /// the tests each call runs, none may run alone (`RUN_SERIAL`), none may ask for resources or
    /// more than one core, as each call would grant them all, and the two may share no test, no
    /// lock, no fixture and no order.
    pub(crate) fn may_overlap(
        &self,
        apart: &BTreeSet<&CaseId>,
        beside: &BTreeSet<&CaseId>,
    ) -> bool {
        let (apart, beside) = (self.with_fixtures(apart), self.with_fixtures(beside));
        let shared = |name: &str| {
            let names = |tests: &[&Test]| -> BTreeSet<String> {
                tests.iter().flat_map(|test| test.words(name)).collect()
            };
            !names(&apart).is_disjoint(&names(&beside))
        };
        let both = apart
            .iter()
            .any(|test| beside.iter().any(|other| std::ptr::eq(*test, *other)));
        let ordered = |first: &[&Test], then: &[&Test]| {
            then.iter()
                .any(|test| first.iter().any(|known| test.after(known)))
        };
        !(apart
            .iter()
            .chain(&beside)
            .any(|test| test.holds_the_machine())
            || both
            || shared("RESOURCE_LOCK")
            || shared("FIXTURES_REQUIRED")
            || ordered(&apart, &beside)
            || ordered(&beside, &apart))
    }

    /// The tests `ids`, and every test that sets up or cleans up a fixture one of them needs, as
    /// CTest adds them to a call.
    fn with_fixtures(&self, ids: &BTreeSet<&CaseId>) -> Vec<&Test> {
        let tests = self.tests.iter().filter(|(_, id)| ids.contains(id));
        let mut all: Vec<&Test> = tests.map(|(test, _)| test).collect();
        loop {
            let needed: BTreeSet<String> = all
                .iter()
                .flat_map(|test| test.words("FIXTURES_REQUIRED"))
                .collect();
            let gives = |test: &Test| {
                let given = ["FIXTURES_SETUP", "FIXTURES_CLEANUP"].map(|name| test.words(name));
                given
                    .iter()
                    .flatten()
                    .any(|fixture| needed.contains(fixture))
            };
            let known = |test: &Test| all.iter().any(|known| std::ptr::eq(*known, test));
            let more: Vec<&Test> = self
                .tests
                .iter()
                .map(|(test, _)| test)
                .filter(|test| gives(test) && !known(test))
                .collect();
            if more.is_empty() {
                return all;
            }
            all.extend(more);
        }
    }

    /// The folder CTest runs the test in. `None` for a test it does not list one for.
    pub(crate) fn folder(&self, id: &CaseId) -> Option<PathBuf> {
        let (test, _) = self.find(id)?;
        test.property("WORKING_DIRECTORY")?
            .as_str()
            .map(PathBuf::from)
    }

    /// Whether a test of `ids` runs after a test outside them, or needs a fixture that one
    /// outside them sets up, so it may read what that one left.
    pub(crate) fn needs_others(&self, ids: &BTreeSet<&CaseId>) -> bool {
        let (here, others): (Vec<_>, Vec<_>) =
            self.tests.iter().partition(|(_, id)| ids.contains(id));
        here.iter().any(|(test, _)| {
            let fixtures = test.words("FIXTURES_REQUIRED");
            others.iter().any(|(other, _)| {
                let sets_up = other.words("FIXTURES_SETUP");
                test.after(other) || sets_up.iter().any(|fixture| fixtures.contains(fixture))
            })
        })
    }

    /// Whether a failure of the test may come from one beside it. The project itself may keep every
    /// other test away, and the report of a second attempt could not tell two tests of one name
    /// apart.
    pub(crate) fn may_clash(&self, id: &CaseId) -> bool {
        self.find(id).is_some_and(|(test, _)| {
            let serial = test.property("RUN_SERIAL") == Some(&Value::Bool(true));
            !serial && self.named_once(id)
        })
    }

    /// A digest of the test's command and properties, the same in each of `places`: the folders
    /// that another checkout has elsewhere. `None` for a test that CTest does not list.
    pub(crate) fn definition(&self, id: &CaseId, places: [&Path; 3]) -> Option<String> {
        let mut text = serde_json::to_string(&self.find(id)?.0).ok()?;
        for place in places {
            // CMake writes every path with `/`.
            text = text.replace(&place.to_string_lossy().replace('\\', "/"), "");
        }
        Some(fastgate_base::hex::encode(&Sha256::digest(text)[..12]))
    }

    /// Whether no other test has the name of the test `id`.
    pub(crate) fn named_once(&self, id: &CaseId) -> bool {
        self.find(id)
            .is_some_and(|(test, _)| self.only(&test.name).is_some())
    }

    fn find(&self, id: &CaseId) -> Option<&(Test, CaseId)> {
        self.tests.iter().find(|(_, known)| known == id)
    }

    /// The case of the test that `name` alone names.
    pub(crate) fn only(&self, name: &str) -> Option<&CaseId> {
        let mut named = self.tests.iter().filter(|(test, _)| test.name == name);
        let (_, id) = named.next()?;
        named.next().is_none().then_some(id)
    }

    /// The case IDs of the tests of one name, in CTest's order.
    pub(crate) fn of_name(&self) -> BTreeMap<&str, Vec<&CaseId>> {
        let mut names: BTreeMap<&str, Vec<&CaseId>> = BTreeMap::new();
        for (test, id) in &self.tests {
            names.entry(&test.name).or_default().push(id);
        }
        names
    }

    /// Whether CTest lists a test with raw name `name`.
    pub(crate) fn has_name(&self, name: &str) -> bool {
        self.tests.iter().any(|(test, _)| test.name == name)
    }

    /// The raw CTest name of `id`.
    #[cfg(target_os = "linux")]
    pub(crate) fn test_name(&self, id: &CaseId) -> Option<&str> {
        self.find(id).map(|(test, _)| test.name.as_str())
    }
}

#[cfg(test)]
mod tests;

/// What the pass a test program keeps under its own key needs of the list.
#[cfg(target_os = "linux")]
impl Tests {
    /// The program the test `id` starts, when the build in `dir` made it: the first word of its
    /// command.
    pub(crate) fn program(&self, id: &CaseId, dir: &Path) -> Option<&Path> {
        let program = Path::new(self.find(id)?.0.command.first()?);
        program.starts_with(dir).then_some(program)
    }

    /// The program of every test that the build in `dir` made.
    pub(crate) fn programs(&self, dir: &Path) -> BTreeSet<&Path> {
        let ids = self.tests.iter().map(|(_, id)| id);
        ids.filter_map(|id| self.program(id, dir)).collect()
    }

    /// The words of the test's command after the program.
    pub(crate) fn arguments(&self, id: &CaseId) -> &[String] {
        self.find(id).map_or(&[][..], |(test, _)| {
            test.command.get(1..).unwrap_or_default()
        })
    }

    /// The files CTest requires before it starts the test.
    pub(crate) fn required(&self, id: &CaseId) -> Vec<String> {
        self.find(id)
            .map(|(test, _)| test.words("REQUIRED_FILES"))
            .unwrap_or_default()
    }

    /// The `NAME=value` words that CTest sets for the test, `None` when CTest changes its
    /// variables in another way too, which no word here says.
    pub(crate) fn environment(&self, id: &CaseId) -> Option<Vec<String>> {
        let (test, _) = self.find(id)?;
        let changed = test.property("ENVIRONMENT_MODIFICATION").is_some();
        (!changed).then(|| test.words("ENVIRONMENT"))
    }

    /// Only tests already independent of fixtures and ordering can have
    /// program passes. Keep a separate draw for each remaining constraint.
    #[cfg(target_os = "linux")]
    pub(crate) fn restricted(&self) -> BTreeSet<&CaseId> {
        self.tests
            .iter()
            .filter_map(|(test, id)| {
                (test.holds_the_machine() || test.property("RESOURCE_LOCK").is_some()).then_some(id)
            })
            .collect()
    }

    /// Whether the test's result rests on no other test: it needs and gives no fixture, runs after
    /// no test, and no test runs after it.
    pub(crate) fn stands_alone(&self, id: &CaseId) -> bool {
        let Some((test, _)) = self.find(id) else {
            return false;
        };
        let fixtures = [
            "FIXTURES_SETUP",
            "FIXTURES_CLEANUP",
            "FIXTURES_REQUIRED",
            "DEPENDS",
        ];
        let tied = fixtures.iter().any(|name| test.property(name).is_some());
        let followed = self.tests.iter().any(|(other, _)| other.after(test));
        !tied && !followed
    }
}
