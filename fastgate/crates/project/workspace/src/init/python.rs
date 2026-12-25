//! Python: each folder with pytest's own settings, or with pytest among its dependencies, and a
//! test file, and each other project that a tool of the repository checks. A `conftest.py` and a list
//! of requirements show pytest too.

use super::links::Project;
use super::tree::{Tree, folder, join, name, within};
use super::{Scan, Suite};
use crate::config::form::facts::Brings;
use crate::config::form::keys::words::Language;
use crate::config::keys::target::Runner;
use crate::imports::python::is_test_file;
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
    let lists = lists(&scan.tree);
    let mut taken: Vec<&str> = Vec::new();
    for at in dirs {
        let needed = needs_pytest(scan, at) || shows_pytest(scan, &lists, at);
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
        if scan.tree.under(at).any(is_test_file) {
            taken.push(at);
            scan.suite(Language::Python, &source, Runner::Pytest, Suite::default());
        }
    }
    for &file in lists.iter().filter(|file| project_of(file) == folder(file)) {
        let at = folder(file);
        let own = |file: &str| is_test_file(file) && !taken.iter().any(|above| within(file, above));
        if scan.tree.under(at).any(own) {
            taken.push(at);
            scan.suite(Language::Python, file, Runner::Pytest, Suite::default());
        }
    }
    let manifests = scan.tree.named("pyproject.toml");
    for &file in &manifests {
        let at = folder(file);
        let text = scan.tree.read(file).unwrap_or_default();
        // The packages of a workspace speak for themselves.
        let others = manifests
            .iter()
            .any(|other| *other != file && within(other, at));
        if !(others && text.contains("[tool.uv.workspace]")) {
            let tool = shows_pytest(scan, &lists, at).then_some(Runner::Pytest);
            scan.without_tests((Language::Python, tool), file, &[".py"]);
        }
    }
}

/// Whether pytest shows in the folder's project without being one of its dependencies.
fn shows_pytest(scan: &Scan<'_>, lists: &[&str], at: &str) -> bool {
    let listed = |file: &&str| within(project_of(file), at) || within(at, project_of(file));
    scan.facts.brings(at, Runner::Pytest) == Brings::Yes
        || lists.iter().any(listed)
        || scan.tree.under(at).any(|file| name(file) == "conftest.py")
}

/// Whether a file or a folder with this name holds requirements.
fn is_list(name: &str) -> bool {
    name.contains("requirements")
}

/// The folder of the project that a list of requirements is for.
fn project_of(list: &str) -> &str {
    let at = folder(list);
    if is_list(name(at)) { folder(at) } else { at }
}

/// The lists of requirements that name pytest, such as `requirements-dev.txt` or
/// `requirements/dev.txt`, the highest folder first.
fn lists<'a>(tree: &Tree<'a>) -> Vec<&'a str> {
    let named = |file: &&str| {
        let known = is_list(name(file)) || is_list(name(folder(file)));
        known && file.ends_with(".txt")
    };
    let asks = |file: &&str| {
        let text = tree.read(file).unwrap_or_default();
        text.lines().any(|line| package(line) == "pytest")
    };
    let mut lists: Vec<_> = tree.under("").filter(named).filter(asks).collect();
    lists.sort_by_key(|file| file.matches('/').count());
    lists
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
