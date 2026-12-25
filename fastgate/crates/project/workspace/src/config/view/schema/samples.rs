//! The schemas take what the loader takes, in every option that the skill's templates show.

use super::File;
use crate::config::de::{Sink, read};
use crate::config::form::files::Shelf;
use crate::config::form::keys::words::Language;
use crate::config::form::keys::{boundary, home, language, project, recipe, resource, skip};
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
    let place = |fault: jsonschema::ValidationError<'_>| {
        format!("{}: {fault}", fault.instance_path())
    };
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
    let entries = std::fs::read_dir(folder).expect("the templates");
    let paths = entries.map(|entry| entry.expect("an entry").path());
    let inside = paths.flat_map(|path| match path.is_dir() {
        true => files(&path),
        false => vec![path],
    });
    inside
        .filter(|path| path.extension().is_some_and(|end| end == "yaml"))
        .collect()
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
        None => match stem {
            "fastgate" => Some(File::Project),
            "skip" => Some(File::Skip),
            "home" => Some(File::Home),
            _ => None,
        },
    }
}
