//! JavaScript and TypeScript: each package that has a `test` script, which is the project's own
//! word on how it is tested, and each other package that a tool of the project checks.

use super::links::Project;
use super::script::{Call, call};
use super::tools::usual_tests;
use super::tree::{Tree, folder, upward, within};
use super::{Part, Scan, Tests};
use crate::config::form::facts::{Facts, is_test};
use crate::config::form::keys::words::Language;
use crate::config::keys::target::Runner;
use serde_json::Value;

/// The files with code, and among them the ones that make it TypeScript.
const CODE: [&str; 8] = [".js", ".jsx", ".mjs", ".cjs", ".ts", ".tsx", ".mts", ".cts"];

const LOCKS: [(&str, &str); 5] = [
    ("bun.lock", "bun"),
    ("bun.lockb", "bun"),
    ("pnpm-lock.yaml", "pnpm"),
    ("yarn.lock", "yarn"),
    ("package-lock.json", "npm"),
];

pub(super) fn find(scan: &mut Scan<'_>) {
    let mut packages = Vec::new();
    for file in scan.tree.named("package.json") {
        let read = scan.tree.json(file);
        if let Some(manifest) = scan.kept(file, read) {
            scan.projects.push(project(folder(file), &manifest));
            packages.push((file, manifest));
        }
    }
    let mut roots: Vec<&str> = Vec::new();
    for (file, manifest) in &packages {
        let at = folder(file);
        let Some(script) = tests(manifest).filter(|_| !roots.iter().any(|root| within(at, root)))
        else {
            continue;
        };
        if is_workspace(&scan.tree, at, manifest) {
            roots.push(at);
            let below = |(file, package): &&(&str, Value)| {
                folder(file) != at && within(file, at) && tests(package).is_some()
            };
            let below = packages.iter().filter(below).count();
            if below > 0 {
                let why = format!("{below} `test` scripts below it run only if its own calls them");
                scan.leave(file, why);
            }
        }
        package(scan, &packages, file, manifest, script);
    }
    for (file, manifest) in &packages {
        let at = folder(file);
        // The packages of a workspace speak for themselves.
        let others = packages
            .iter()
            .any(|(other, _)| other != file && within(other, at));
        if !(others && is_workspace(&scan.tree, at, manifest)) {
            let language = language(&scan.tree, at);
            let tool = usual_tests(&scan.facts, language, at);
            scan.without_tests((language, tool), file, &CODE);
        }
    }
}

fn is_workspace(tree: &Tree<'_>, at: &str, manifest: &Value) -> bool {
    manifest.get("workspaces").is_some() || tree.has(at, "pnpm-workspace.yaml")
}

/// TypeScript when a source file or a `tsconfig.json` says so.
fn language(tree: &Tree<'_>, at: &str) -> Language {
    let typed = |file: &str| {
        let ends = CODE[4..].iter().any(|end| file.ends_with(end));
        ends && ![".d.ts", ".d.mts", ".d.cts"]
            .iter()
            .any(|end| file.ends_with(end))
    };
    match tree.has(at, "tsconfig.json") || tree.under(at).any(typed) {
        true => Language::TypeScript,
        false => Language::JavaScript,
    }
}

/// The `test` script, unless it is the line that `npm init` writes.
fn tests(manifest: &Value) -> Option<&str> {
    let script = manifest["scripts"]["test"].as_str()?.trim();
    (!script.is_empty() && !script.contains("no test specified")).then_some(script)
}

fn package(
    scan: &mut Scan<'_>,
    packages: &[(&str, Value)],
    file: &str,
    manifest: &Value,
    script: &str,
) {
    let at = folder(file);
    let around = ["pretest", "posttest"]
        .iter()
        .any(|name| manifest["scripts"][name].is_string());
    let language = language(&scan.tree, at);
    let mut call = (!around).then(|| call(&scan.tree, at, script)).flatten();
    if let Some(call) = call.take_if(|call| has_tests(&scan.tree, at, call)) {
        if !call.checks.is_empty() {
            let checks = call.checks.join("`, `");
            let why = format!("its `test` script also runs `{checks}`, and no check here does");
            scan.leave(file, why);
        }
        return scan.suite(language, file, call.runner, call.suite);
    }
    match manager(&scan.tree, packages, at) {
        Some(manager) => {
            let run = [&manager, "run", "test"].map(str::to_owned).to_vec();
            if let Some(mut call) = call.filter(|call| call.plain()) {
                // Before the first file, the tool can discover tests only if
                // the boundary owns its whole folder. The paths come later.
                call.suite.fallback = Some(run);
                return scan.suite(language, file, call.runner, call.suite);
            }
            scan.add(language, file, Some(Runner::Command), Tests::Command(run));
        }
        None => scan.leave(file, "several lockfiles; name one tool as `packageManager`"),
    }
}

/// An unrestricted test tool can discover its first test itself. For a restricted
/// call with no known test, leave discovery to the project's script.
fn has_tests(tree: &Tree<'_>, at: &str, call: &Call<'_>) -> bool {
    let files = &call.suite.files;
    let chosen = |path: &str| files.is_empty() || files.iter().any(|file| within(path, file));
    let mut all = tree.under(at);
    all.any(|path| {
        (chosen(path) && is_test(call.runner, path)) || files.iter().any(|file| file == path)
    })
}

/// The package manager of the nearest folder that names one or has a lockfile. `None` when it has
/// the lockfiles of several.
fn manager(tree: &Tree<'_>, packages: &[(&str, Value)], at: &str) -> Option<String> {
    for dir in upward(at) {
        let manifest = packages.iter().find(|(file, _)| folder(file) == dir);
        if let Some(named) = manifest.and_then(|(_, manifest)| manifest["packageManager"].as_str())
        {
            return named.split('@').next().map(str::to_owned);
        }
        let mut locked: Vec<_> = LOCKS
            .iter()
            .filter(|(file, _)| tree.has(dir, file))
            .map(|(_, tool)| *tool)
            .collect();
        locked.dedup();
        if !locked.is_empty() {
            return (locked.len() == 1).then(|| locked[0].to_owned());
        }
    }
    Some("npm".into())
}

fn project(at: &str, manifest: &Value) -> Project {
    let tables = [
        "dependencies",
        "devDependencies",
        "peerDependencies",
        "optionalDependencies",
    ];
    let needs = || {
        tables
            .iter()
            .filter_map(|table| manifest[*table].as_object())
            .flatten()
    };
    let path = |(_, spec): (_, &Value)| Some(spec.as_str()?.strip_prefix("file:")?.to_owned());
    Project {
        family: "js",
        at: at.to_owned(),
        name: manifest["name"].as_str().map(str::to_owned),
        names: needs().map(|(name, _)| name.clone()).collect(),
        paths: needs().filter_map(path).collect(),
    }
}

/// A folder list lets Jest apply its own regular expression, even when a nested
/// project splits the boundary into globs that would require a list of files.
pub(super) fn jest_files(part: &mut Part, facts: &Facts<'_>) -> Option<String> {
    let at = folder(&part.source);
    let Tests::Suite(suite) = &mut part.tests else {
        return None;
    };
    if part.runner != Some(Runner::Jest) || !suite.files.is_empty() {
        return None;
    }
    let roots = facts.jest_roots(at)?;
    let overrides = suite.flags.iter().any(|flag| {
        let key = flag.split('=').next().unwrap_or(flag);
        matches!(
            key,
            "-c" | "--config" | "--projects" | "--rootDir" | "--roots"
        )
    });
    if !roots.is_empty() && !overrides {
        suite.files = roots;
        return None;
    }
    suite.files.push("**".to_owned());
    let hint = "Jest uses testRegex. To narrow test.unit.files, replace ** with every test folder \
                from the repository root";
    Some(hint.to_owned())
}
