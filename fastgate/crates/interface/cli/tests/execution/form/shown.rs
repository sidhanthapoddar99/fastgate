//! The files in `complete/` of the skill's templates are where an agent looks a key up, so each key
//! of each kind of file stands in one of them.

use fastgate_workspace::config::schema::{File, of};
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::Path;

/// The names of the keys in the schema `root`, with those of everything that it refers to.
fn names(root: &Value, found: &mut BTreeSet<String>) {
    let mut seen = BTreeSet::new();
    let mut open = vec![root];
    while let Some(part) = open.pop() {
        if let Some(to) = part.get("$ref").and_then(Value::as_str)
            && seen.insert(to)
        {
            open.push(
                root.pointer(to.trim_start_matches('#'))
                    .expect("a definition"),
            );
        }
        if let Some(keys) = part.get("properties").and_then(Value::as_object) {
            found.extend(keys.keys().cloned());
        }
        match part {
            Value::Object(parts) => {
                let parts = parts.iter().filter(|(name, _)| *name != "$defs");
                open.extend(parts.map(|(_, part)| part));
            }
            Value::Array(parts) => open.extend(parts),
            _ => {}
        }
    }
}

/// Whether a line of `text` sets `key`, also one in a comment.
fn stands(text: &str, key: &str) -> bool {
    let sets = format!("{key}:");
    text.match_indices(&sets).any(|(at, _)| {
        let before = text[..at].chars().next_back();
        before.is_none_or(|before| !before.is_ascii_alphanumeric() && before != '-')
    })
}

/// Why a file does not show `key` as a line of its own.
fn left_out(path: &str, key: &str) -> bool {
    match (path.split('/').next(), key) {
        // The short form says it: `oxlint@1.30.0`.
        (Some("languages"), "version") => true,
        // The loader refuses it there, and says what to do instead.
        (Some("recipes"), "background") | (Some("resources"), "root") => true,
        _ => false,
    }
}

#[test]
fn the_complete_files_show_every_key() {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../../plugins/fastgate/skills/fastgate/templates/complete");
    let read = |path: &str| {
        let text = std::fs::read_to_string(folder.join(path));
        text.unwrap_or_else(|why| panic!("{path}: {why}"))
    };
    let mut missing = Vec::new();
    for file in File::ALL {
        let path = file
            .path()
            .trim_start_matches("~/")
            .replace(".fastgate/", "");
        let path = match file {
            File::Home => "home.yaml".to_owned(),
            _ => path.replace("<name>", "comprehensive"),
        };
        let mut text = read(&path);
        if path.starts_with("languages/") {
            // They take the words of a boundary, which stand there.
            text += &read("boundaries/comprehensive.yaml");
        }
        let mut found = BTreeSet::new();
        names(of(file), &mut found);
        let left = found
            .iter()
            .map(String::as_str)
            .filter(|key| !stands(&text, key));
        let left = left.filter(|key| !left_out(&path, key));
        missing.extend(left.map(|key| format!("{path}: {key}")));
    }
    assert!(missing.is_empty(), "{missing:#?}");
}
