//! Go lists top-level tests, examples and fuzz targets. Ordinary go test does not run benchmarks.

use crate::runner::protocol::{self, Packages};
use fastgate_run::CaseId;
use fastgate_run::contract::Filter;
use std::collections::BTreeSet;

pub(crate) const PATTERN: &str = "^(Test|Example|Fuzz)";

#[derive(Default)]
pub(crate) struct Inventory {
    pub cases: Vec<CaseId>,
    pub packages: Packages,
    pub fault: Option<String>,
}

impl Inventory {
    pub(crate) fn line(&mut self, line: &str) -> bool {
        if let Err(why) = self.read(line) {
            self.fault.get_or_insert(why);
        }
        true
    }

    fn read(&mut self, line: &str) -> Result<(), String> {
        let event = protocol::read(line)?;
        self.packages.event(&event)?;
        if event.action == "output"
            && !event.package.is_empty()
            && event.test.is_empty()
            && let Some(name) = listed_name(event.output.trim_end_matches(['\r', '\n']))
        {
            self.cases.push(CaseId(format!("{} {name}", event.package)));
        }
        Ok(())
    }

    /// A substring filter uses the same names in every package. An exact case also restricts the
    /// package list, so a case with the same name in another package cannot run.
    pub(crate) fn args(&self, filter: Option<&Filter>) -> Option<(Vec<String>, String)> {
        let Some(filter) = filter else {
            return Some((Vec::new(), ".".into()));
        };
        let selected: Vec<_> = self.cases.iter().filter(|id| filter.matches(id)).collect();
        if selected.is_empty() {
            return None;
        }
        let packages: BTreeSet<_> = selected.iter().filter_map(|id| id.group()).collect();
        // Inventory names are Go identifiers, so they never contain regexp delimiters.
        let names: BTreeSet<_> = selected.iter().map(|id| id.name()).collect();
        let exact = names.into_iter().collect::<Vec<_>>().join("|");
        Some((
            packages.into_iter().map(str::to_owned).collect(),
            format!("^({exact})$"),
        ))
    }
}

fn listed_name(line: &str) -> Option<&str> {
    let tail = ["Test", "Example", "Fuzz"]
        .into_iter()
        .find_map(|prefix| line.strip_prefix(prefix))?;
    tail.chars()
        .all(|c| c.is_alphanumeric() || c == '_')
        .then_some(line)
}
