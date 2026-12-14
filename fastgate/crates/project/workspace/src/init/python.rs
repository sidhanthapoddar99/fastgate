//! Python: each folder with pytest's own settings, or with pytest among its dependencies, and a
//! test file.

use super::Scan;
use super::links::Project;
use super::tree::{folder, join, name, upward, within};
use crate::config::keys::target::Runner;
use std::collections::BTreeSet;
use toml::{Table, Value};

/// The files that can hold pytest's settings, with the start of the line that says so.
const SETTINGS: [(&str, &str); 4] = [
    ("pyproject.toml", "[tool.pytest"),
    ("pytest.ini", ""),
    ("tox.ini", "[pytest]"),
    ("setup.cfg", "[tool:pytest]"),
];

pub(super) fn find(scan: &mut Scan<'_>) {
    let mut dirs = BTreeSet::new();
    for (file, _) in SETTINGS {
        dirs.extend(scan.tree.named(file).into_iter().map(folder));
    }
    let mut taken: Vec<&str> = Vec::new();
    for at in dirs {
        let needed = needs_pytest(scan, at);
        let settings = SETTINGS.iter().find(|(file, start)| {
            let text = scan.tree.read(&join(at, file)).unwrap_or_default();
            let says = |line: &str| line.trim().starts_with(start);
            scan.tree.has(at, file) && (start.is_empty() || text.lines().any(says))
        });
        // A folder that only needs pytest is part of the suite that a folder above it sets up.
        let needed = needed && !taken.iter().any(|above| within(at, above));
        let Some((file, _)) = settings.or(needed.then_some(&SETTINGS[0])) else {
            continue;
        };
        let source = join(at, file);
        if scan.tree.under(at).any(is_test) {
            taken.push(at);
            let python = python(scan, at);
            let config = scan.suite(Runner::Pytest, at, &[&python, "-m", "pytest"]);
            scan.add("python", &source, config);
        } else {
            scan.leave(&source, "pytest, and no test file");
        }
    }
}

/// Whether the folder's project depends on pytest. The project is kept for the links.
fn needs_pytest(scan: &mut Scan<'_>, at: &str) -> bool {
    let file = join(at, "pyproject.toml");
    if !scan.tree.has("", &file) {
        return false;
    }
    let read = scan.tree.toml(&file);
    let manifest = scan.kept(&file, read).unwrap_or_default();
    let names = dependencies(&manifest);
    let needed = names.contains("pytest");
    let name = manifest
        .get("project")
        .and_then(|project| project.get("name")?.as_str());
    let (at, name) = (at.to_owned(), name.map(package));
    scan.projects.push(Project {
        family: "python",
        at,
        name,
        names,
        paths: Vec::new(),
    });
    needed
}

/// The names pytest collects by default.
fn is_test(file: &str) -> bool {
    let name = name(file);
    name.ends_with("_test.py") || (name.starts_with("test_") && name.ends_with(".py"))
}

/// The Python of uv's environment, which lies beside its lockfile. `uv run` may install packages,
/// so that program starts by itself.
fn python(scan: &Scan<'_>, at: &str) -> String {
    let program = if cfg!(windows) {
        "Scripts/python.exe"
    } else {
        "bin/python"
    };
    match upward(at).position(|dir| scan.tree.has(dir, "uv.lock")) {
        Some(up) => format!("{}.venv/{program}", "../".repeat(up)),
        None => "python".into(),
    }
}

/// The names of every dependency of every group.
fn dependencies(manifest: &Table) -> BTreeSet<String> {
    let project = |key: &str| manifest.get("project").and_then(|project| project.get(key));
    let mut found = BTreeSet::new();
    for list in [
        project("dependencies"),
        project("optional-dependencies"),
        manifest.get("dependency-groups"),
    ] {
        list.into_iter().for_each(|list| gather(list, &mut found));
    }
    found
}

/// The package of every requirement in a list, or in each list of a table.
fn gather(value: &Value, out: &mut BTreeSet<String>) {
    match value {
        Value::String(requirement) => drop(out.insert(package(requirement))),
        Value::Array(list) => list.iter().for_each(|one| gather(one, out)),
        Value::Table(table) => table.values().for_each(|one| gather(one, out)),
        _ => {}
    }
}

/// The name in a requirement such as `pytest[dev]>=8; python_version > "3"`, as indexes compare it.
fn package(requirement: &str) -> String {
    let part = |c: char| !c.is_ascii_alphanumeric() && !"._-".contains(c);
    let name = requirement.trim().split(part).next().unwrap_or_default();
    name.to_lowercase().replace(['_', '.'], "-")
}
