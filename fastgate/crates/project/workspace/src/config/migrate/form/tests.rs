//! The new form of whole configs.

use super::{NewForm, new_form};
use crate::config::form::keys::boundary::Boundary;
use crate::config::form::keys::language::{C, CSharp, Go, JavaScript, Python, Rust, TypeScript};
use crate::config::form::keys::project::Project;
use crate::config::form::keys::recipe::Recipe;
use crate::config::form::keys::resource::Resource;
use crate::config::form::keys::skip::Skip;
use crate::config::form::testing::read;
use std::path::Path;

/// Prints the new form of the config in `$FASTGATE_SHOW`, for a person who looks at it.
#[test]
#[ignore = "prints the config that FASTGATE_SHOW names"]
fn show() {
    let root = std::env::var("FASTGATE_SHOW").expect("FASTGATE_SHOW names a folder");
    let form = migrated(Path::new(&root));
    print(&form);
    read_back(&form);
}

fn migrated(root: &Path) -> NewForm {
    new_form(root, "0.9.0").unwrap_or_else(|faults| {
        panic!("{}", faults.iter().map(|f| format!("{f:?}\n")).collect::<String>())
    })
}

/// Reads each new file as the type of its folder, so every key and value in it is one that exists.
fn read_back(form: &NewForm) {
    for (path, text) in &form.files {
        let path = path.to_string_lossy().replace('\\', "/");
        let name = path.strip_prefix(".fastgate/").unwrap_or(&path);
        match name.split_once('/') {
            None if name == "fastgate.yaml" => drop(read::<Project>(text)),
            None if name == "skip.yaml" => drop(read::<Vec<Skip>>(text)),
            Some(("boundaries", _)) => drop(read::<Boundary>(text)),
            Some(("recipes", _)) => drop(read::<Recipe>(text)),
            Some(("resources", _)) => drop(read::<Resource>(text)),
            Some(("languages", "rust.yaml")) => drop(read::<Rust>(text)),
            Some(("languages", "python.yaml")) => drop(read::<Python>(text)),
            Some(("languages", "typescript.yaml")) => drop(read::<TypeScript>(text)),
            Some(("languages", "javascript.yaml")) => drop(read::<JavaScript>(text)),
            Some(("languages", "go.yaml")) => drop(read::<Go>(text)),
            Some(("languages", "c.yaml")) => drop(read::<C>(text)),
            Some(("languages", "csharp.yaml")) => drop(read::<CSharp>(text)),
            _ => assert!(!path.ends_with(".yaml"), "{path} is no file of the new form"),
        }
    }
}

fn print(form: &NewForm) {
    for (path, text) in &form.files {
        println!("=== {}\n{text}", path.display());
    }
    println!("=== NOTES");
    for note in &form.notes {
        let place = note.file.as_ref().map(|file| file.display().to_string());
        let line = note.line.unwrap_or_default();
        println!("{:?} {}:{line}: {}\n    {}", note.kind, place.unwrap_or_default(), note.old, note.text);
    }
    println!("=== END");
}

/// The new form of a project with these files, its main file first.
fn of(files: &[(&str, &str)]) -> NewForm {
    let folder = tempfile::tempdir().expect("a folder");
    for (path, text) in files {
        let path = folder.path().join(path);
        std::fs::create_dir_all(path.parent().expect("a parent")).expect("its folder");
        std::fs::write(path, text).expect("the file");
    }
    let form = migrated(folder.path());
    read_back(&form);
    form
}

fn text<'a>(form: &'a NewForm, path: &str) -> &'a str {
    form.files.get(Path::new(path)).map_or("", String::as_str)
}

/// Only a line with `!` in `.fastignore` counts a doc, so without it an edit of one that a test
/// reads would run nothing.
#[test]
fn a_boundarys_include_of_docs_counts_them_in_fastignore() {
    let suite = "paths = [\"**\"]\ninclude = [\"docs/**\", \"gen/out.json\"]\n\
                 [target.suite]\nrunner = \"pytest\"\n";
    let form = of(&[
        ("fastgate.toml", ""),
        (".fastgate/boundaries/all.toml", suite),
        ("docs/guide.md", ""),
        ("tests/test_a.py", ""),
    ]);
    let ignore = text(&form, ".fastignore");
    assert!(ignore.lines().any(|line| line == "!docs/**"), "{ignore}");
    assert!(ignore.lines().any(|line| line == "!gen/out.json"), "{ignore}");
    let boundary = text(&form, ".fastgate/boundaries/all.yaml");
    assert!(boundary.contains("paths: [\"**\"]"), "{boundary}");
}

/// A command has one thread unless it says otherwise, and a group of tests has all.
#[test]
fn a_command_keeps_its_threads() {
    let tools = "paths = [\"tools/**\"]\n\
                 [target.wide]\nrunner = \"command\"\ncommand = [\"make\", \"wide\"]\nparallel = true\n\
                 [target.one]\nrunner = \"command\"\ncommand = [\"make\", \"one\"]\nparallel = false\n";
    let form = of(&[("fastgate.toml", ""), (".fastgate/boundaries/tools.toml", tools)]);
    let page = text(&form, ".fastgate/boundaries/tools.yaml");
    let (one, wide) = page.split_once("  wide:").expect("both commands");
    assert!(wide.contains("parallel: true") && !one.contains("parallel"), "{page}");
}

/// A file that no boundary has started one target. Now it makes the gate red.
#[test]
fn a_rule_for_files_without_an_owner_becomes_strict() {
    let main = "[[rule]]\npaths = [\"**\"]\nowner = \"helpers\"\n";
    let map = "paths = [\"map/**\"]\n[target.helpers]\nrunner = \"command\"\ncommand = [\"make\"]\n";
    let form = of(&[
        ("fastgate.toml", main),
        (".fastgate/boundaries/map.toml", map),
        ("stray.sh", ""),
    ]);
    let project = text(&form, ".fastgate/fastgate.yaml");
    assert!(project.contains("strict: [outside-boundaries]"), "{project}");
    assert!(form.notes.iter().any(|note| note.text.contains("`stray.sh`")), "{:?}", form.notes);
}
