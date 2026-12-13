//! The tests CTest knows, by fastgate's case IDs: the test's program, a space and the test's name.

use fastgate_run::CaseId;
use fastgate_run::contract::Filter;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::Path;

/// The group of a test whose command is not a program the project builds, such as a script.
const NO_PROGRAM: &str = "ctest";

#[derive(Deserialize)]
struct Document {
    kind: String,
    tests: Vec<Test>,
}

#[derive(Deserialize)]
struct Test {
    name: String,
    /// Absent when CTest cannot find the program.
    #[serde(default)]
    command: Vec<String>,
}

/// CTest's tests in its own order, which is the order of its report too.
pub(crate) struct Tests {
    /// Each test's own name and its case ID.
    tests: Vec<(String, CaseId)>,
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
            (test.name, CaseId(id))
        });
        Ok(Self {
            tests: tests.collect(),
        })
    }

    pub(crate) fn ids(&self) -> Vec<CaseId> {
        self.tests.iter().map(|(_, id)| id.clone()).collect()
    }

    /// The words that make CTest run only the tests `filter` takes, with the tests that set up
    /// what those need, or `None` when it takes none. CTest counts the tests it listed.
    pub(crate) fn selection(&self, filter: &Filter) -> Option<[String; 2]> {
        let taken = self.tests.iter().enumerate();
        let taken = taken.filter(|(_, (_, id))| filter.matches(id));
        let numbers: Vec<String> = taken.map(|(at, _)| (at + 1).to_string()).collect();
        let only = format!("0,0,0,{}", numbers.join(","));
        (!numbers.is_empty()).then(|| ["-I".to_owned(), only])
    }

    /// The case of the test that `name` alone names.
    pub(crate) fn only(&self, name: &str) -> Option<&CaseId> {
        let mut named = self.tests.iter().filter(|(own, _)| own == name);
        let (_, id) = named.next()?;
        named.next().is_none().then_some(id)
    }

    /// The case IDs of the tests of one name, in CTest's order.
    pub(crate) fn of_name(&self) -> BTreeMap<&str, Vec<&CaseId>> {
        let mut names: BTreeMap<&str, Vec<&CaseId>> = BTreeMap::new();
        for (name, id) in &self.tests {
            names.entry(name).or_default().push(id);
        }
        names
    }
}

#[cfg(test)]
mod tests;
