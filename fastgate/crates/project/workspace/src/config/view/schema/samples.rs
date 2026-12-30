//! The schemas take what the loader takes, in every option that the skill's templates show.

use super::File;
use crate::config::de::{Sink, read};
use crate::config::form::files::Shelf;
use crate::config::form::keys::words::Language;
use crate::config::form::keys::{boundary, home, language, project, recipe, resource, rules, skip};
use crate::config::tree::{Node, yaml_doc};
use serde::de::DeserializeOwned;
use std::path::{Path, PathBuf};

/// Whether the loader reads `node` as a file of this kind.
fn loads(file: File, node: &Node) -> bool {
    fn fits<T: DeserializeOwned>(node: &Node) -> bool {
        let sink = Sink::default();
        read::<T>(node, "", &sink).is_some() && sink.is_empty()
    }
    match file {
        File::Project => fits::<project::Project>(node),
        File::Language(Language::Rust) => fits::<language::Rust>(node),
        File::Language(Language::Python) => fits::<language::Python>(node),
        File::Language(Language::TypeScript) => fits::<language::TypeScript>(node),
        File::Language(Language::JavaScript) => fits::<language::JavaScript>(node),
        File::Language(Language::Go) => fits::<language::Go>(node),
        File::Language(Language::C) => fits::<language::C>(node),
        File::Language(Language::CSharp) => fits::<language::CSharp>(node),
        File::Recipe => fits::<recipe::Recipe>(node),
        File::Resource => fits::<resource::Resource>(node),
        File::Boundary => fits::<boundary::Boundary>(node),
        File::Rules => fits::<rules::RuleFile>(node),
        File::Skip => fits::<Vec<skip::Skip>>(node),
        File::Home => fits::<home::Home>(node),
        File::HomeRust => fits::<home::HomeRust>(node),
    }
}

/// What the schema has against `node`.
fn faults(file: File, node: &Node) -> Vec<String> {
    let validator = jsonschema::validator_for(super::of(file)).expect("a schema");
    let json = node.to_json();
    let faults = validator.iter_errors(&json);
    let place =
        |fault: jsonschema::ValidationError<'_>| format!("{}: {fault}", fault.instance_path());
    faults.map(place).collect()
}

/// The skill's templates use every option once, and people copy them into an editor.
#[test]
fn the_schemas_take_every_template_of_the_skill() {
    let templates = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../../plugins/fastgate/skills/fastgate/templates");
    let mut wrong = Vec::new();
    let mut kinds = std::collections::BTreeSet::new();
    for path in files(&templates) {
        let Some(file) = kind(&path) else {
            continue;
        };
        let text = std::fs::read_to_string(&path).expect("a template");
        let node = yaml_doc::parse_file(&text, &path).unwrap_or_else(|why| panic!("{why}"));
        kinds.insert(file.path());
        for fault in faults(file, &node) {
            wrong.push(format!("{}: {fault}", path.display()));
        }
        if !loads(file, &node) {
            wrong.push(format!("{}: the loader does not take it", path.display()));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    let missing = File::ALL.map(File::path);
    let missing = missing.into_iter().filter(|kind| !kinds.contains(kind));
    let missing: Vec<_> = missing.collect();
    assert_eq!(missing, [File::HomeRust.path()], "no template has these");
}

fn files(folder: &Path) -> Vec<PathBuf> {
    files_with_ext(folder, "yaml")
}

/// Which config file a template is, by its name and its folder.
fn kind(path: &Path) -> Option<File> {
    let stem = path.file_stem()?.to_str()?;
    let folder = path.parent()?.file_name()?.to_str()?;
    match Shelf::ALL.into_iter().find(|shelf| shelf.name() == folder) {
        Some(Shelf::Languages) => Some(File::Language(Language::of_word(stem)?)),
        Some(Shelf::Recipes) => Some(File::Recipe),
        Some(Shelf::Resources) => Some(File::Resource),
        Some(Shelf::Boundaries) => Some(File::Boundary),
        Some(Shelf::Rules) => Some(File::Rules),
        None => match stem {
            "fastgate" => Some(File::Project),
            "skip" => Some(File::Skip),
            "home" => Some(File::Home),
            _ => None,
        },
    }
}

/// Every fenced YAML block on a skill page whose first comment names a config file loads through
/// the schema and the loader of that file kind.
#[test]
fn the_schemas_and_loader_take_every_named_yaml_block_of_the_skill() {
    let skill =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../plugins/fastgate/skills/fastgate");
    let mut wrong = Vec::new();
    let mut checked = 0usize;
    for path in files_with_ext(&skill, "md") {
        let text = std::fs::read_to_string(&path).expect("a skill page");
        for (line, block) in yaml_blocks(&text) {
            let Some(file) = named_file(block.lines().next().unwrap_or("")) else {
                continue;
            };
            checked += 1;
            let place = format!("{}:{line}", path.display());
            match yaml_doc::parse_file(&block, Path::new(&place)) {
                Ok(node) => {
                    for fault in faults(file, &node) {
                        wrong.push(format!("{place}: {fault}"));
                    }
                    if !loads(file, &node) {
                        wrong.push(format!("{place}: the loader does not take it"));
                    }
                }
                Err(why) => wrong.push(format!("{place}: {why}")),
            }
        }
    }
    assert!(
        checked >= 60,
        "expected named YAML blocks across skill pages, got {checked}"
    );
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

fn files_with_ext(folder: &Path, ext: &str) -> Vec<PathBuf> {
    let entries = std::fs::read_dir(folder).expect("a folder");
    let mut found: Vec<PathBuf> = entries
        .map(|entry| entry.expect("an entry").path())
        .flat_map(|path| match path.is_dir() {
            true => files_with_ext(&path, ext),
            false => vec![path],
        })
        .filter(|path| path.extension().is_some_and(|end| end == ext))
        .collect();
    found.sort();
    found
}

/// Every fenced `yaml` block in `text` with its 1-based starting line, dedented by the fence's
/// leading spaces.
fn yaml_blocks(text: &str) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    let mut current: Option<(usize, usize, String)> = None;
    for (idx, line) in text.lines().enumerate() {
        let trimmed = line.trim_start();
        let indent = line.len() - trimmed.len();
        if let Some((start, base, ref mut body)) = current {
            if trimmed == "```" {
                out.push((start, std::mem::take(body)));
                current = None;
            } else {
                let cut = indent.min(base);
                body.push_str(&line[cut..]);
                body.push('\n');
            }
        } else if trimmed == "```yaml" {
            current = Some((idx + 1, indent, String::new()));
        }
    }
    assert!(current.is_none(), "an unclosed yaml code block");
    out
}

/// Maps a leading comment that names a `.fastgate/...` or `~/.fastgate/...` YAML file to its kind.
fn named_file(first: &str) -> Option<File> {
    let comment = first.trim_start().strip_prefix('#')?;
    let raw = comment
        .split_whitespace()
        .find(|word| word.starts_with(".fastgate/") || word.starts_with("~/.fastgate/"))?;
    let path = raw.trim_end_matches([':', ',', ';', ')']);
    if !path.ends_with(".yaml") {
        return None;
    }
    if let Some(rest) = path.strip_prefix("~/.fastgate/") {
        return match rest {
            "fastgate.yaml" => Some(File::Home),
            "languages/rust.yaml" => Some(File::HomeRust),
            _ => panic!("unknown home config path in skill comment: {first:?}"),
        };
    }
    kind(Path::new(path)).or_else(|| panic!("unknown config path in skill comment: {first:?}"))
}
