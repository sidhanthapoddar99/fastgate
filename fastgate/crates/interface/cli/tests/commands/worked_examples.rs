//! Every worked example on the skill's worked-examples page loads through the real config
//! loader, so an example that drifts from the program fails here. Each `## ` section is one
//! project: every TOML block in it is a file, named by the comment on its first line.

use crate::common::{Sample, git, write};
use fastgate_workspace::config::{Find, LoadOptions, PROJECT_FILE, load};
use std::fs;
use std::path::{Path, PathBuf};

/// The sections the page must hold, in order, so a dropped example fails too.
const SECTIONS: [&str; 5] = [
    "A monorepo of three languages",
    "Preparation steps whose outputs tests read",
    "Database suites",
    "Docker services",
    "Command units on the gate's rungs",
];

/// The one reference page whose name ends in `_worked-examples.md`, found by that ending because
/// the pages' number prefixes change when a page is added.
fn page() -> PathBuf {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../../plugins/fastgate/skills/fastgate/references");
    let mut found: Vec<PathBuf> = fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("{dir:?}: {e}"))
        .map(|entry| entry.expect("a reference page").path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.ends_with("_worked-examples.md"))
        })
        .collect();
    assert_eq!(
        found.len(),
        1,
        "one worked-examples page in {dir:?}: {found:?}"
    );
    found.remove(0)
}

#[test]
fn every_worked_example_loads() {
    let page = page();
    let page = fs::read_to_string(&page).unwrap_or_else(|e| panic!("{page:?}: {e}"));
    let sections = sections(&page);
    let titles: Vec<&str> = sections.iter().map(|(title, _)| *title).collect();
    assert_eq!(titles, SECTIONS, "the page's sections");

    for (title, text) in sections {
        let files = files(title, text);
        let sample = Sample::new();
        let root = sample.dir.path();
        for (path, toml) in &files {
            write(root, path, toml);
        }
        git(root, &["add", "-A"]);
        git(root, &["commit", "-q", "-m", title]);

        let loaded = load(&LoadOptions::files_only(Find::File(
            root.join(PROJECT_FILE),
        )))
        .unwrap_or_else(|e| panic!("{title}: the loader refused the example: {e:?}"));
        for (_, toml) in &files {
            for target in declared_targets(toml) {
                assert!(
                    loaded.project.target.contains_key(target),
                    "{title}: the target `{target}` did not load"
                );
            }
        }
    }
}

/// The page's `## ` sections, each as its title and its text.
fn sections(page: &str) -> Vec<(&str, &str)> {
    page.split("\n## ")
        .skip(1)
        .map(|section| section.split_once('\n').unwrap_or((section, "")))
        .map(|(title, text)| (title.trim(), text))
        .collect()
}

/// Each TOML block of a section, as the file its first line names and the block's text. A block
/// that names no file is an error in the page, because the test could not place it.
fn files<'a>(title: &str, text: &'a str) -> Vec<(&'a str, &'a str)> {
    let blocks: Vec<&str> = text
        .split("```toml\n")
        .skip(1)
        .map(|rest| rest.split_once("```").expect("a closed code block").0)
        .collect();
    assert!(!blocks.is_empty(), "{title}: no TOML block");
    blocks
        .into_iter()
        .map(|block| {
            let path = block
                .lines()
                .next()
                .and_then(|line| line.strip_prefix("# "))
                .and_then(|line| line.split_whitespace().next())
                .filter(|path| path.ends_with(".toml"))
                .unwrap_or_else(|| panic!("{title}: a TOML block whose first line names no file"));
            (path, block)
        })
        .collect()
}

/// The names of the `[target.<name>]` tables a file declares.
fn declared_targets(toml: &str) -> impl Iterator<Item = &str> {
    toml.lines()
        .filter_map(|line| line.trim().strip_prefix("[target."))
        .filter_map(|rest| rest.strip_suffix(']'))
        .filter(|name| !name.contains('.'))
}
