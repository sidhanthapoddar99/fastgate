//! What the recorder of a tool that runs many test files in one process writes: for each test
//! file, what it opened. Paths are relative to the checkout's top, with `/`.

use super::FILES;
use fastgate_cache::files::Thing;
use fastgate_cache::ordinary::{Ended, Gathered, PassedCase, Saw, asked};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Recorded {
    v: u32,
    /// Why the record is not whole, so nothing may rest on it.
    pub why: Option<String>,
    /// What belongs to no single test file, so it counts for each.
    shared: Reads,
    tests: BTreeMap<String, Reads>,
}

/// What one test file opened.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
struct Reads {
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

impl Recorded {
    /// Reads what the recorder left as `text`.
    pub(crate) fn parse(text: &str) -> Result<Self, String> {
        let read: Self = serde_json::from_str(text).map_err(|why| why.to_string())?;
        (read.v == 1)
            .then_some(read)
            .ok_or_else(|| "it has another version".into())
    }

    /// The test files that it names.
    pub(crate) fn files(&self) -> impl Iterator<Item = &str> {
        self.tests.keys().map(String::as_str)
    }

    /// Why no test file can keep its result after this run.
    pub(crate) fn refusal(&self) -> Option<String> {
        let always = self.shared.always.first();
        let always = always
            .map(|why| format!("the test tool's own process reads what no record holds: {why}"));
        self.why.clone().or(always)
    }

    /// How many test files run every time, because no record can hold all that they read.
    pub(crate) fn always(&self) -> usize {
        let tests = self.tests.values();
        tests.filter(|test| !test.always.is_empty()).count()
    }

    /// What the run learned, with `passed` the test files that ran to a green end. Every other test
    /// file that it names failed.
    pub(crate) fn gathered(&self, passed: &BTreeMap<String, Vec<PassedCase>>) -> Gathered {
        let mut gathered = Gathered::default();
        let shared = self.shared.places(&mut gathered, None);
        gathered.shared(FILES, shared);
        for (file, reads) in &self.tests {
            let ended = match (passed.get(file), reads.always.first()) {
                (None, _) => Ended::Failed,
                (Some(_), Some(why)) => Ended::Every(why.clone()),
                (Some(cases), None) => Ended::Passed {
                    saw: reads.places(&mut gathered, Some(file)),
                    // The checkout did not change while the run went.
                    start: None,
                    cases: cases.clone(),
                },
            };
            gathered.ended(FILES, file, ended);
        }
        gathered
    }
}

impl Reads {
    /// The places of all that it read, with the test file `own`.
    fn places(&self, gathered: &mut Gathered, own: Option<&str>) -> Vec<u32> {
        let file = self.files.iter().map(String::as_str).chain(own);
        let mut all: BTreeSet<Thing> = file.clone().map(|text| Thing::Path(text.into())).collect();
        all.extend(self.folders.iter().map(|text| Thing::Names(text.clone())));
        all.extend(self.trees.iter().map(|text| Thing::Tree(text.clone())));
        // A path without an extension can be answered by a file that has one.
        let names = self.names.iter().map(String::as_str).chain(file);
        all.extend(names.flat_map(asked));
        let saw = |thing| Saw {
            thing,
            missing: None,
        };
        all.into_iter()
            .map(|thing| gathered.thing(saw(thing)))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_record_of_another_shape_is_refused() {
        let parse = |text: &str| Recorded::parse(text).map(|_| ());
        assert_eq!(
            parse(r#"{"v":1,"why":null,"shared":{},"tests":{}}"#),
            Ok(())
        );
        for text in [
            "",
            r#"{"v":2,"why":null,"shared":{},"tests":{}}"#,
            r#"{"v":1,"why":null,"shared":{},"tests":{},"more":1}"#,
            r#"{"v":1,"why":null,"tests":{}}"#,
        ] {
            assert!(parse(text).is_err(), "{text}");
        }
    }
}
