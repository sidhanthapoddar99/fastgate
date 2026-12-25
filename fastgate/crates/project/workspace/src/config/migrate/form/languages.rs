//! The files in `.fastgate/languages/`, filled from the old tables of each language and from what
//! most boundaries of a language have in common.

use crate::config::form::yaml::{Map, Yaml};
use crate::config::form::keys::words::Language;
use std::collections::BTreeMap;

/// The keys of the language files in the order of the samples.
const ORDER: [&str; 20] = [
    "tools",
    "all-targets",
    "no-deps",
    "target-dir",
    "build-type",
    "share-builds",
    "runtime",
    "bunfig",
    "isolate",
    "mypy-incremental",
    "split",
    "trimpath",
    "preset",
    "configure",
    "share-compiles",
    "profile",
    "lint",
    "format",
    "typecheck",
    "test",
];

#[derive(Debug, Default)]
pub(super) struct Languages {
    files: BTreeMap<&'static str, Map>,
}

impl Languages {
    pub fn of(&mut self, language: Language) -> &mut Map {
        self.files.entry(language.word()).or_default()
    }

    /// A tool under `tools:`.
    pub fn tool(&mut self, language: Language, key: &str, tool: Yaml) {
        let file = self.of(language);
        if file.get("tools").is_none() {
            file.put("tools", Map::lines());
        }
        if let Some(tools) = file.map_mut("tools") {
            tools.put(key, tool);
        }
    }

    /// Each file by its path in the project.
    pub fn pages(self) -> impl Iterator<Item = (String, Map)> {
        self.files.into_iter().map(|(name, mut map)| {
            map.sort(&ORDER);
            (format!(".fastgate/languages/{name}.yaml"), map)
        })
    }
}

/// What more than half of `values` have in common, when at least two have it.
pub(super) fn most(values: &[Yaml]) -> Option<Yaml> {
    let count = |value: &Yaml| values.iter().filter(|other| other.same(value)).count();
    let best = values.iter().max_by_key(|value| count(value))?;
    let same = count(best);
    (same >= 2 && 2 * same > values.len()).then(|| best.clone())
}
