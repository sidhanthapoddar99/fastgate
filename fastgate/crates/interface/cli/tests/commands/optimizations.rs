//! Every config example on the skill's optimization pages loads through the real config loader,
//! the optimization index matches the pages on disk, and every skill link into the references or
//! optimizations folders resolves to a real file.

mod trees;

use super::templates::{bare, files_below};
use super::worked_examples::{MAIN, named_checks, yaml_blocks};
use crate::common::{Sample, git, write};
use fastgate_workspace::config::{Find, LoadOptions, load};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use trees::{SUPPORT, TREE};

/// One YAML example extracted from a page.
struct Block {
    slow: bool,
    path: String,
    text: String,
}

#[test]
fn every_optimization_example_loads() {
    let dir = skill_dir().join("optimizations");
    let mut loaded_count = 0;
    for (name, text) in md_pages(&dir) {
        let blocks = page_blocks(&name, &text);
        if blocks.is_empty() {
            continue;
        }
        for (label, set) in project_sets(&blocks) {
            check_project(&format!("{name} ({label})"), &set);
            loaded_count += 1;
        }
    }
    assert!(
        loaded_count >= 14,
        "expected slow and fast sets across pages"
    );
}

#[test]
fn the_optimizations_index_lists_every_page_and_no_missing_one() {
    let dir = skill_dir().join("optimizations");
    let index_name = "00_index.md";
    let on_disk: BTreeSet<String> = md_pages(&dir)
        .into_iter()
        .map(|(name, _)| name)
        .filter(|name| name != index_name)
        .collect();
    let index = fs::read_to_string(dir.join(index_name)).expect("index page");
    let listed = backticked_md_names(&index);
    assert_eq!(listed, on_disk, "00_index.md disagrees with pages on disk");
}

#[test]
fn every_skill_link_to_optimizations_or_references_exists() {
    let skill = skill_dir();
    let mut checked = 0;
    let mut missing = Vec::new();
    for (file, text) in files_below(&skill) {
        if !file.ends_with(".md") {
            continue;
        }
        for link in skill_links(&text) {
            checked += 1;
            if !skill.join(&link).is_file() {
                missing.push(format!("{file} -> {link}"));
            }
        }
    }
    assert!(checked > 20, "expected links across skill pages");
    assert!(
        missing.is_empty(),
        "broken skill links:\n{}",
        missing.join("\n")
    );
}

fn skill_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../plugins/fastgate/skills/fastgate")
}

fn md_pages(dir: &Path) -> Vec<(String, String)> {
    let mut pages: Vec<_> = fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("{dir:?}: {e}"))
        .map(|e| e.expect("page").path())
        .filter(|p| p.extension().is_some_and(|e| e == "md"))
        .map(|p| {
            let name = p.file_name().unwrap().to_str().unwrap().to_owned();
            let text = fs::read_to_string(&p).unwrap_or_else(|e| panic!("{p:?}: {e}"));
            (name, text)
        })
        .collect();
    pages.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    pages
}

fn page_blocks(page: &str, text: &str) -> Vec<Block> {
    let mut out = Vec::new();
    for block in yaml_blocks(text) {
        let first = block.lines().next().unwrap_or("");
        if first.starts_with("# in ") || first.starts_with("# slow, in ") {
            continue;
        }
        let (slow, rest) = match first.strip_prefix("# slow ") {
            Some(rest) => (true, rest),
            None => (
                false,
                first.strip_prefix("# ").unwrap_or_else(|| {
                    panic!("{page}: yaml block missing `# .fastgate/...` header: {first:?}")
                }),
            ),
        };
        let path = rest
            .split_whitespace()
            .next()
            .filter(|p| p.starts_with(".fastgate/") && p.ends_with(".yaml"))
            .unwrap_or_else(|| {
                panic!("{page}: yaml header names no .fastgate/*.yaml file: {first:?}")
            });
        out.push(Block {
            slow,
            path: path.to_owned(),
            text: block,
        });
    }
    out
}

/// Splits a page's blocks into loadable projects: a slow set (if any `# slow` blocks exist),
/// a fast set, and a separate set for any extra boundary whose paths would overlap another on the
/// same page (such as `engine.yaml` beside `crates.yaml`).
fn project_sets(blocks: &[Block]) -> Vec<(&'static str, Vec<(String, String)>)> {
    let mut sets = Vec::new();
    let slow: Vec<&Block> = blocks.iter().filter(|b| b.slow).collect();
    if !slow.is_empty() {
        let slow_has_boundary = slow.iter().any(|b| b.path.contains("/boundaries/"));
        let mut map: BTreeMap<String, String> = BTreeMap::new();
        for b in blocks
            .iter()
            .filter(|b| !b.slow && (!slow_has_boundary || !b.path.contains("/boundaries/")))
        {
            map.insert(b.path.clone(), b.text.clone());
        }
        for b in &slow {
            map.insert(b.path.clone(), b.text.clone());
        }
        sets.push(("slow", map.into_iter().collect()));
    }
    let fast: Vec<&Block> = blocks.iter().filter(|b| !b.slow).collect();
    if !fast.is_empty() {
        let (standalone, main): (Vec<_>, Vec<_>) = fast
            .into_iter()
            .partition(|b| b.path == ".fastgate/boundaries/engine.yaml");
        if !main.is_empty() {
            let map: BTreeMap<_, _> = main
                .into_iter()
                .map(|b| (b.path.clone(), b.text.clone()))
                .collect();
            sets.push(("fast", map.into_iter().collect()));
        }
        if !standalone.is_empty() {
            let map: BTreeMap<_, _> = standalone
                .into_iter()
                .map(|b| (b.path.clone(), b.text.clone()))
                .collect();
            sets.push(("standalone", map.into_iter().collect()));
        }
    }
    sets
}

fn check_project(label: &str, files: &[(String, String)]) {
    let sample = Sample::new();
    let root = sample.dir.path();
    bare(root);
    for (path, text) in TREE {
        write(root, path, text);
    }
    let provided: BTreeSet<&str> = files.iter().map(|(p, _)| p.as_str()).collect();
    if !provided.contains(MAIN) {
        write(root, MAIN, "{}\n");
    }
    for (path, text) in SUPPORT {
        if !provided.contains(*path) {
            write(root, path, text);
        }
    }
    for (path, text) in files {
        write(root, path, text);
    }
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", label]);

    let loaded = load(&LoadOptions::files_only(Find::File(root.join(MAIN))))
        .unwrap_or_else(|e| panic!("{label}: the loader refused the example: {e:?}"));
    for (path, text) in files {
        for check in named_checks(path, text) {
            assert!(
                loaded.project.target.contains_key(&check),
                "{label}: the check `{check}` did not load"
            );
        }
    }
}

fn backticked_md_names(text: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for piece in text.split('`').skip(1).step_by(2) {
        if piece.ends_with(".md") && !piece.contains('/') {
            out.insert(piece.to_owned());
        }
    }
    out
}

fn skill_links(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    for folder in ["references", "optimizations"] {
        let needle = format!("{folder}/");
        let mut rest = text;
        while let Some(at) = rest.find(&needle) {
            let after = &rest[at + needle.len()..];
            let end = after
                .find(|c: char| !matches!(c, 'a'..='z' | 'A'..='Z' | '0'..='9' | '_' | '-' | '.'))
                .unwrap_or(after.len());
            let name = &after[..end];
            if name.ends_with(".md") {
                found.push(format!("{folder}/{name}"));
            }
            rest = &after[end..];
        }
    }
    found
}
