//! Reads a merged project tree into [`ProjectFile`] one section, one rule and one target at a
//! time, so a fault in one entry still lets every other entry be checked in the same pass.

use crate::config::de::{Sink, read, unknown_key};
use crate::config::keys::project::{PROJECT_KEYS, ProjectFile};
use crate::config::tree::{Node, Table, Value, join_index, join_key};
use serde::de::DeserializeOwned;
use std::collections::BTreeMap;

/// Every section of the project file. Faults go into the sink; a faulty entry is left out.
pub fn read_project(root: &Node, sink: &Sink) -> ProjectFile {
    let Some(top) = root.table() else {
        // The top of a parsed document is always a table; this reports anything else.
        let _ = read::<ProjectFile>(root, "", sink);
        return ProjectFile::default();
    };
    for (name, entry) in &top.entries {
        if !PROJECT_KEYS.contains(&name.as_str()) {
            unknown_key(sink, &entry.key_source, join_key("", name), PROJECT_KEYS);
        }
    }
    ProjectFile {
        fastignore: Default::default(),
        config_dir: section(top, "config-dir", sink),
        general: section(top, "general", sink),
        test: section(top, "test", sink),
        lint: section(top, "lint", sink),
        format: section(top, "format", sink),
        typecheck: section(top, "typecheck", sink),
        gate: section(top, "gate", sink),
        merge: section(top, "merge", sink),
        vulnerabilities: section(top, "vulnerabilities", sink),
        selection: section(top, "selection", sink),
        cache: section(top, "cache", sink),
        retention: section(top, "retention", sink),
        log: section(top, "log", sink),
        beta: section(top, "beta", sink),
        external: each_in_table(top, "external", sink),
        rust: section(top, "rust", sink),
        typescript: section(top, "typescript", sink),
        python: section(top, "python", sink),
        go: section(top, "go", sink),
        ignore: section(top, "ignore", sink),
        include: section(top, "include", sink),
        boundaries: section(top, "boundaries", sink),
        boundary: each_in_table(top, "boundary", sink),
        warnings: section(top, "warnings", sink),
        rule: each_in_array(top, "rule", sink),
        group: each_in_table(top, "group", sink),
        target: each_in_table(top, "target", sink),
        resource: each_in_table(top, "resource", sink),
        database: each_in_table(top, "database", sink),
        step: each_in_table(top, "step", sink),
        recipe: each_in_table(top, "recipe", sink),
        skip: each_in_array(top, "skip", sink),
    }
}

fn section<T: DeserializeOwned + Default>(top: &Table, key: &str, sink: &Sink) -> T {
    top.get(key)
        .and_then(|n| read(n, key, sink))
        .unwrap_or_default()
}

fn each_in_array<T: DeserializeOwned>(top: &Table, key: &str, sink: &Sink) -> Vec<T> {
    match top.get(key) {
        None => Vec::new(),
        Some(Node {
            value: Value::Array(items),
            ..
        }) => items
            .iter()
            .enumerate()
            .filter_map(|(i, item)| {
                read(item, &join_index(key, item.local_index.unwrap_or(i)), sink)
            })
            .collect(),
        Some(other) => read(other, key, sink).unwrap_or_default(),
    }
}

fn each_in_table<T: DeserializeOwned>(top: &Table, key: &str, sink: &Sink) -> BTreeMap<String, T> {
    match top.get(key) {
        None => BTreeMap::new(),
        Some(Node {
            value: Value::Table(t),
            ..
        }) => t
            .entries
            .iter()
            .filter_map(|(name, e)| {
                Some((name.clone(), read(&e.node, &join_key(key, name), sink)?))
            })
            .collect(),
        Some(other) => read(other, key, sink).unwrap_or_default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::tree::toml_doc;
    use std::path::Path;

    const SAMPLE: &str = r#"
[boundary.lane]
paths = ["a/**"]
[general]
id = "s"
tier = "heavy"
[[rule]]
paths = ["a/**"]
owner = "t"
[[rule]]
paths = ["**/*.md"]
ignore = true
[group.g]
reaches = ["t"]
[target.t]
boundary = "lane"
runner = "command"
command = ["true"]
"#;

    #[test]
    fn the_piecewise_reader_agrees_with_the_whole_struct() {
        let root = toml_doc::parse(SAMPLE, Path::new("f.toml")).expect("parses");
        let sink = Sink::default();
        let piecewise = read_project(&root, &sink);
        let whole: ProjectFile = read(&root, "", &sink).expect("reads whole");
        assert!(sink.is_empty());
        assert_eq!(piecewise, whole);
        assert_eq!(piecewise.rule.len(), 2);
    }

    #[test]
    fn one_bad_target_does_not_hide_a_bad_rule() {
        let text = "[[rule]]\npaths = \"a\"\nowner = \"t\"\n[target.t]\nrunner = \"cargo\"\n[target.u]\nrunner = \"command\"\nownz = []\n[extra]\n";
        let root = toml_doc::parse(text, Path::new("f.toml")).expect("parses");
        let sink = Sink::default();
        let file = read_project(&root, &sink);
        assert!(file.target.contains_key("u"));
        let codes: Vec<_> = sink
            .into_diagnostics()
            .iter()
            .map(|d| (d.code.id, d.location.as_ref().and_then(|l| l.key.clone())))
            .collect();
        assert_eq!(
            codes,
            [
                ("FG2010", Some("extra".into())),
                ("FG2011", Some("rule[0].paths".into())),
                ("FG2013", Some("target.t.runner".into())),
                ("FG2010", Some("target.u.ownz".into())),
            ]
        );
    }

    #[cfg(feature = "schema")]
    #[test]
    fn the_key_list_matches_the_struct() {
        let schema = schemars::schema_for!(ProjectFile);
        let props = schema
            .get("properties")
            .and_then(|p| p.as_object())
            .expect("properties");
        let mut keys: Vec<_> = props.keys().map(String::as_str).collect();
        // The schema leaves it out, because no file has it.
        keys.push("recipe");
        let mut listed = PROJECT_KEYS.to_vec();
        keys.sort_unstable();
        listed.sort_unstable();
        assert_eq!(keys, listed);
    }
}
