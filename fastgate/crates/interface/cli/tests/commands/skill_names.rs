//! The agent skill that ships with fastgate names every config key in the committed schemas and
//! every command, so a key or a command added without its documentation fails here.
//! The check is by name only: it proves the skill's references mention each one as code, not that
//! what they say is right.

use crate::common::Sample;
use serde_json::Value;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

/// The schemas whose keys a user writes: every project-side file, and the global config.
const SCHEMAS: [&str; 2] = ["fastgate.merged.schema.json", "fastgate.global.schema.json"];

#[test]
fn the_skill_names_every_config_key_and_every_command() {
    let text = references();
    let mut missing = Vec::new();
    for key in schema_keys() {
        if !names_key(&text, &key) {
            missing.push(format!("config key `{key}`"));
        }
    }
    for command in commands() {
        if !names_command(&text, &command) {
            missing.push(format!("command `fastgate {command}`"));
        }
    }
    assert!(
        missing.is_empty(),
        "the skill's references never name these, so an agent cannot learn them: write each, \
         with when to use it, in plugins/fastgate/skills/fastgate/references/, and raise the \
         plugin manifests' version:\n  {}",
        missing.join("\n  ")
    );
}

#[test]
fn a_name_counts_only_where_it_is_written_as_code() {
    let named = [
        ("`dir`", "dir"),
        ("`log.dir`", "dir"),
        ("[log]\n  dir = \"x\"", "dir"),
        ("`[log]`", "log"),
        ("`[cache] env-mode = \"strict\"`", "env-mode"),
    ];
    for (text, key) in named {
        assert!(names_key(text, key), "{text:?} names `{key}`");
    }
    for unnamed in ["the dir it uses", "`directory`", "`dir-name`", "`sub_dir`"] {
        assert!(
            !names_key(unnamed, "dir"),
            "{unnamed:?} does not name `dir`"
        );
    }
    assert!(names_command("run `fastgate db status`.", "db"));
    assert!(!names_command("run `fastgate dbx`.", "db"));
    assert!(!names_command(
        "run `fastgate projects`.",
        "projects remove"
    ));
}

/// Whether `text` holds `fastgate <command>` with the command's whole name, so `db` does not count
/// for a page that names only a longer word.
fn names_command(text: &str, command: &str) -> bool {
    let call = format!("fastgate {command}");
    text.match_indices(&call).any(|(at, _)| {
        let next = text[at + call.len()..].chars().next();
        !next.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    })
}

/// Whether `text` holds `key` as code: in a code span, as part of a dotted key or a table header,
/// or as a key that a value follows, such as `[cache] env-mode = "strict"`. Plain prose that happens to use the word does not count.
fn names_key(text: &str, key: &str) -> bool {
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
    text.match_indices(key).any(|(at, _)| {
        let before = text[..at].chars().next_back();
        let after = &text[at + key.len()..];
        let next = after.chars().next();
        if before.is_some_and(word) || next.is_some_and(word) {
            return false;
        }
        matches!(before, Some('`' | '.' | '['))
            || matches!(next, Some('`' | '.' | ']'))
            || after.trim_start_matches(' ').starts_with('=')
    })
}

/// Every key the committed schemas name, at any depth.
fn schema_keys() -> BTreeSet<String> {
    let mut keys = BTreeSet::new();
    for name in SCHEMAS {
        let path = schemas().join(name);
        let text = fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path:?}: {e}"));
        let schema: Value = serde_json::from_str(&text).expect("a committed schema is JSON");
        collect_keys(&schema, &mut keys);
    }
    keys
}

fn collect_keys(node: &Value, keys: &mut BTreeSet<String>) {
    match node {
        Value::Object(map) => {
            if let Some(Value::Object(properties)) = map.get("properties") {
                keys.extend(properties.keys().cloned());
            }
            map.values().for_each(|child| collect_keys(child, keys));
        }
        Value::Array(items) => items.iter().for_each(|child| collect_keys(child, keys)),
        _ => {}
    }
}

/// The program's own commands and their subcommands, such as `projects remove`, from its catalog.
fn commands() -> BTreeSet<String> {
    let (doc, _) = Sample::new().json(&["help"]);
    let commands = doc["catalog"]["commands"]
        .as_array()
        .expect("the catalog's commands");
    let commands: BTreeSet<String> = commands
        .iter()
        .filter_map(|c| c["path"].as_str())
        .map(str::to_owned)
        .collect();
    assert!(
        commands.contains("run") && commands.contains("projects remove"),
        "the catalog lists `run` and `projects remove`: {commands:?}"
    );
    commands
}

/// The text of every reference page of the skill.
fn references() -> String {
    let dir = skill().join("references");
    let mut pages: Vec<PathBuf> = fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("{dir:?}: {e}"))
        .map(|entry| entry.expect("a reference page").path())
        .filter(|path| path.extension().is_some_and(|e| e == "md"))
        .collect();
    pages.sort_unstable();
    assert!(!pages.is_empty(), "the skill has no reference pages");
    pages
        .iter()
        .map(|page| fs::read_to_string(page).unwrap_or_else(|e| panic!("{page:?}: {e}")))
        .collect::<Vec<_>>()
        .join("\n")
}

fn skill() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../plugins/fastgate/skills/fastgate")
}

fn schemas() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../schemas")
}

#[test]
fn skill_explains_the_shared_preparation_retry_and_its_limit() {
    let page = references();
    for phrase in [
        "fresh staging",
        "FG6025",
        "unchanged outputs",
        "runs at most twice",
        "unverified-input",
        "probable Cargo dep-info",
        "declared as target-dir by",
        "before lookup",
        "published/helper",
    ] {
        assert!(page.contains(phrase), "step advice is missing {phrase}");
    }
}
