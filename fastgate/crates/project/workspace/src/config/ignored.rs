//! `.fastgate/ignored.yaml`: the warnings and suggestions that the project ignores, each with its
//! reason. It belongs in Git, so everybody who works on the project has the same list.
//!
//! It is no setting, and no check reads it: an entry never costs a pass and never starts a build.

use super::form::yaml::{Map, document};
use super::load::{IGNORED, read_regular};
use super::tree::{Node, Table, yaml_doc};
use fastgate_base::fs::atomic;
use fastgate_diag::{Cost, Diagnostic, Ignored, Result, codes::config::UNREADABLE};
use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::path::Path;

const HEADER: [&str; 3] = [
    "The warnings and suggestions that this project ignores. Keep this file in Git.",
    "Add one:       fastgate improve set <ID> ignored --reason \"…\"",
    "Take one back: fastgate improve set <ID> not-started",
];

const KEYS: [&str; 6] = ["code", "about", "reason", "by", "on", "cost"];

/// What the project ignores: one entry by its ID, or every entry of a kind by its FG code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// The FG code, when the entry is named by an ID.
    pub code: Option<String>,
    /// What it is about, such as a package, when it has that.
    pub about: Option<String>,
    pub ignored: Ignored,
}

/// The entries by their name: an ID or an FG code.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IgnoreList(BTreeMap<String, Entry>);

impl IgnoreList {
    /// The list of the project at `root`. A project without the file ignores nothing.
    pub fn read(root: &Path) -> Result<Self> {
        let file = root.join(IGNORED);
        let text = match read_regular(&file) {
            Ok(text) => text,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(no_file(&e)),
        };
        let node = yaml_doc::parse_file(&text, &file)?;
        let table = node.table();
        let table = table.ok_or_else(|| fault("it holds no entries by their ID", &node))?;
        let entries = table.entries.iter();
        let entries = entries.map(|(name, entry)| Ok((name.clone(), read(name, &entry.node)?)));
        entries.collect::<Result<_>>().map(Self)
    }

    /// Who ignores the entry with this ID, or its whole kind, and why.
    pub fn of(&self, id: &str, code: &str) -> Option<&Ignored> {
        let found = self.0.get(id).or_else(|| self.0.get(code));
        found.map(|entry| &entry.ignored)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Every entry by its name, sorted.
    pub fn entries(&self) -> impl Iterator<Item = (&str, &Entry)> {
        self.0.iter().map(|(name, entry)| (name.as_str(), entry))
    }

    /// Ignores `name`, an ID or an FG code, in place of what the list said of it before.
    pub fn put(&mut self, name: &str, entry: Entry) {
        self.0.insert(name.to_owned(), entry);
    }

    /// Takes `name` off the list. Whether it was there.
    pub fn take(&mut self, name: &str) -> bool {
        self.0.remove(name).is_some()
    }

    /// Writes the list for the project at `root`. An empty one leaves no file behind.
    pub fn write(&self, root: &Path) -> Result<()> {
        let file = root.join(IGNORED);
        if self.0.is_empty() {
            return match std::fs::remove_file(&file) {
                Err(e) if e.kind() != ErrorKind::NotFound => Err(no_file(&e)),
                _ => Ok(()),
            };
        }
        atomic::write(&file, self.text().as_bytes()).map(drop)
    }

    fn text(&self) -> String {
        let mut all = Map::lines();
        for (name, entry) in &self.0 {
            all.put(name, written(entry));
        }
        document(&HEADER.map(String::from), &all)
    }
}

fn written(entry: &Entry) -> Map {
    let ignored = &entry.ignored;
    let cost = ignored.cost.map(|cost| {
        let (amount, unit) = cost.parts();
        format!("{amount} {unit}")
    });
    let values = [
        entry.code.clone(),
        entry.about.clone(),
        Some(ignored.reason.clone()),
        ignored.by.clone(),
        Some(ignored.on.clone()),
        cost,
    ];
    let mut map = Map::lines();
    for (key, value) in KEYS.into_iter().zip(values) {
        if let Some(value) = value {
            map.put(key, value);
        }
    }
    map
}

fn read(name: &str, node: &Node) -> Result<Entry> {
    let table = node.table();
    let table = table.ok_or_else(|| fault(&format!("`{name}` holds no entry"), node))?;
    if let Some((key, entry)) = table
        .entries
        .iter()
        .find(|(key, _)| !KEYS.contains(&key.as_str()))
    {
        let why = format!("`{name}` has no `{key}`; it has {}", KEYS.join(", "));
        return Err(fault(&why, &entry.node));
    }
    let needed = |key: &str| {
        let missing = || fault(&format!("`{name}` needs a `{key}`"), node);
        text(table, key)?.ok_or_else(missing)
    };
    Ok(Entry {
        code: text(table, "code")?,
        about: text(table, "about")?,
        ignored: Ignored {
            reason: needed("reason")?,
            by: text(table, "by")?,
            on: needed("on")?,
            cost: cost(table)?,
        },
    })
}

fn text(table: &Table, key: &str) -> Result<Option<String>> {
    let Some(node) = table.get(key) else {
        return Ok(None);
    };
    let text = node.text().map(str::trim).filter(|text| !text.is_empty());
    let text = text.ok_or_else(|| fault(&format!("`{key}` needs a text"), node))?;
    Ok(Some(text.to_owned()))
}

fn cost(table: &Table) -> Result<Option<Cost>> {
    let (Some(said), Some(node)) = (text(table, "cost")?, table.get("cost")) else {
        return Ok(None);
    };
    let parts = said.split_once(' ');
    let cost = parts.and_then(|(amount, unit)| Cost::of_parts(amount.parse().ok()?, unit));
    let why = || fault("`cost` is a number with `bytes`, `ms` or `files`", node);
    cost.map(Some).ok_or_else(why)
}

fn no_file(why: &std::io::Error) -> Box<Diagnostic> {
    Diagnostic::error(&UNREADABLE, format!("{IGNORED}: {why}")).boxed()
}

fn fault(why: &str, node: &Node) -> Box<Diagnostic> {
    let fault = Diagnostic::error(&UNREADABLE, format!("{IGNORED}: {why}"));
    node.source.place(fault, "").boxed()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::load::PROJECT_FOLDER;

    fn entry(reason: &str, cost: Option<Cost>) -> Entry {
        Entry {
            code: Some("FG2044".into()),
            about: Some("tools/gen.py".into()),
            ignored: Ignored {
                reason: reason.into(),
                by: Some("Sam Doe".into()),
                on: "2027-01-01".into(),
                cost,
            },
        }
    }

    fn project(text: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(PROJECT_FOLDER)).unwrap();
        if !text.is_empty() {
            std::fs::write(dir.path().join(IGNORED), text).unwrap();
        }
        dir
    }

    #[test]
    fn a_list_comes_back_as_it_was_written_and_sorted_by_name() {
        let dir = project("");
        let mut list = IgnoreList::read(dir.path()).unwrap();
        assert!(list.is_empty());
        // An ID can read as a number, and a reason can hold what YAML has signs for.
        list.put(
            "FG2046",
            Entry {
                code: None,
                about: None,
                ..entry("no", None)
            },
        );
        list.put(
            "12345678",
            entry("old: # generated, \"by hand\"", Some(Cost::Files(3))),
        );
        list.put("1e234567", entry("known", Some(Cost::Bytes(2_000))));
        list.write(dir.path()).unwrap();
        assert_eq!(IgnoreList::read(dir.path()).unwrap(), list);
        let names: Vec<_> = list.entries().map(|(name, _)| name).collect();
        assert_eq!(names, ["12345678", "1e234567", "FG2046"]);
    }

    #[test]
    fn an_id_counts_before_its_kind_and_an_empty_list_leaves_no_file() {
        let dir = project("");
        let mut list = IgnoreList::default();
        list.put("FG2044", entry("the kind", None));
        list.put("12345678", entry("the one", None));
        let reason = |list: &IgnoreList, id| list.of(id, "FG2044").map(|one| one.reason.clone());
        assert_eq!(reason(&list, "12345678").as_deref(), Some("the one"));
        assert_eq!(reason(&list, "87654321").as_deref(), Some("the kind"));
        assert_eq!(list.of("87654321", "FG2045"), None);
        list.write(dir.path()).unwrap();
        assert!(list.take("FG2044") && list.take("12345678") && !list.take("12345678"));
        list.write(dir.path()).unwrap();
        assert!(!dir.path().join(IGNORED).exists());
    }

    #[test]
    fn a_list_that_says_something_else_is_refused() {
        for (text, why) in [
            ("a1b2c3d4:\n  on: 2027-01-01\n", "needs a `reason`"),
            (
                "a1b2c3d4:\n  reason: known\n  on: 2027-01-01\n  who: me\n",
                "no `who`",
            ),
            (
                "a1b2c3d4:\n  reason: known\n  on: 2027-01-01\n  cost: 3 kg\n",
                "`cost`",
            ),
            ("a1b2c3d4: known\n", "holds no entry"),
        ] {
            let dir = project(text);
            let fault = IgnoreList::read(dir.path()).unwrap_err();
            assert!(fault.cause.contains(why), "{}", fault.cause);
        }
    }
}
