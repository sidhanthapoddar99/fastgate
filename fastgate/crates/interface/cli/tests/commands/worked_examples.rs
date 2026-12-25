//! Every worked example on the skill's worked-examples page loads through the real config
//! loader, so an example that drifts from the program fails here. Each `## ` section is one
//! project: every YAML block in it is a file, named by the comment on its first line. `trees` holds
//! the code that an example speaks of.

mod trees;

use crate::common::{Sample, git, write};
use fastgate_workspace::config::{Find, LoadOptions, load};
use std::fs;
use std::path::{Path, PathBuf};
use trees::tree;

/// The file that every project's config has.
pub(super) const MAIN: &str = ".fastgate/fastgate.yaml";

/// The sections the page must hold, in order, so a dropped example fails too.
const SECTIONS: [&str; 5] = [
    "A monorepo of three languages",
    "Generated code that the tests read",
    "Databases",
    "Compose, and tests that start their own containers",
    "Your own commands in the gate",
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
        super::templates::bare(root);
        for (path, text) in files
            .iter()
            .map(|(p, t)| (p.as_str(), t.as_str()))
            .chain(tree(title).iter().copied())
        {
            write(root, path, text);
        }
        git(root, &["add", "-A"]);
        git(root, &["commit", "-q", "-m", title]);

        let loaded = load(&LoadOptions::files_only(Find::File(root.join(MAIN))))
            .unwrap_or_else(|e| panic!("{title}: the loader refused the example: {e:?}"));
        for (path, text) in &files {
            for check in named_checks(path, text) {
                assert!(
                    loaded.project.target.contains_key(&check),
                    "{title}: the check `{check}` did not load"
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

/// Every fenced `yaml` block in `text`, dedented by the opening fence's leading spaces.
pub(super) fn yaml_blocks(text: &str) -> Vec<String> {
    let mut blocks = Vec::new();
    let mut current: Option<(usize, String)> = None;
    for line in text.lines() {
        let trimmed = line.trim_start();
        let indent = line.len() - trimmed.len();
        if let Some((base, ref mut body)) = current {
            if trimmed == "```" {
                blocks.push(std::mem::take(body));
                current = None;
            } else {
                let cut = indent.min(base);
                body.push_str(&line[cut..]);
                body.push('\n');
            }
        } else if trimmed == "```yaml" {
            current = Some((indent, String::new()));
        }
    }
    assert!(current.is_none(), "an unclosed yaml code block");
    blocks
}

/// Each YAML block of a section, as the file its first line names and the block's text. A block
/// that names no file is an error in the page, because the test could not place it.
fn files(title: &str, text: &str) -> Vec<(String, String)> {
    let blocks = yaml_blocks(text);
    assert!(!blocks.is_empty(), "{title}: no YAML block");
    blocks
        .into_iter()
        .map(|block| {
            let path = block
                .lines()
                .next()
                .and_then(|line| line.strip_prefix("# "))
                .and_then(|line| line.split_whitespace().next())
                .filter(|path| path.ends_with(".yaml"))
                .unwrap_or_else(|| panic!("{title}: a YAML block whose first line names no file"))
                .to_owned();
            (path, block)
        })
        .collect()
}

/// The checks that a boundary file names itself: each key one level below `test:` and `custom:`.
pub(super) fn named_checks(path: &str, text: &str) -> Vec<String> {
    let boundary = path
        .strip_prefix(".fastgate/boundaries/")
        .and_then(|name| name.strip_suffix(".yaml"));
    let Some(boundary) = boundary else {
        return Vec::new();
    };
    let mut inside = false;
    let mut found = Vec::new();
    for line in text.lines() {
        let word = line.trim_start();
        match line.len() - word.len() {
            0 if !word.is_empty() && !word.starts_with('#') => {
                inside = matches!(word.split_whitespace().next(), Some("test:" | "custom:"));
            }
            2 if inside && !word.starts_with('#') => {
                let name = word.split(':').next().unwrap_or(word);
                found.push(format!("{boundary}.{name}"));
            }
            _ => {}
        }
    }
    found
}
