//! JavaScript and TypeScript: each package that has a `test` script, which is the project's own
//! word on how it is tested.

use super::links::Project;
use super::tree::{Tree, folder, resolve, upward, within};
use super::{Scan, command_in, in_folder, text};
use crate::config::keys::target::{Runner, TargetDef};
use crate::config::suite_owns_flag;
use serde_json::Value;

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
        if manifest.get("workspaces").is_some() || scan.tree.has(at, "pnpm-workspace.yaml") {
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
    let call = (!around).then(|| call(&scan.tree, at, script)).flatten();
    if let Some((config, checks)) = call.filter(|(config, _)| (scan.built)(config.runner)) {
        if !checks.is_empty() {
            let checks = checks.join("`, `");
            let why = format!("its `test` script also runs `{checks}`, and no target does");
            scan.leave(file, why);
        }
        return scan.add("js", file, config);
    }
    match manager(&scan.tree, packages, at) {
        Some(manager) => scan.add("js", file, command_in(at, &[&manager, "run", "test"])),
        None => scan.leave(file, "several lockfiles; name one tool as `packageManager`"),
    }
}

/// The target of a script that only checks and then calls one test tool in plain words, with the
/// checks. `None` for any other script: a step before the tests may make what they read, and a
/// word that is not understood may choose other tests.
fn call<'s>(tree: &Tree<'_>, at: &str, script: &'s str) -> Option<(TargetDef, Vec<&'s str>)> {
    let plain = |c: char| c.is_ascii_alphanumeric() || " -_./=:,@".contains(c);
    let mut steps: Vec<&str> = script.split("&&").map(str::trim).collect();
    let last = steps.pop()?;
    if !script.replace("&&", "").chars().all(plain) || !steps.iter().all(|step| is_check(step)) {
        return None;
    }
    let words: Vec<&str> = last.split_whitespace().collect();
    let (runner, words) = match words[..] {
        ["vitest", "run", ..] => (Runner::Vitest, &words[2..]),
        ["vitest", ..] => (Runner::Vitest, &words[1..]),
        ["jest", ..] => (Runner::Jest, &words[1..]),
        ["bun", "test", ..] => (Runner::Bun, &words[2..]),
        _ => return None,
    };
    let mut config = in_folder(runner, at);
    let mut before = "";
    for &word in words {
        let exists = || resolve(at, word).is_some_and(|path| tree.under(&path).next().is_some());
        match word {
            _ if word.starts_with('-') => {
                (!suite_owns_flag(runner, word)).then(|| config.args.push(text(word)))?;
            }
            _ if ["-c", "--config"].contains(&before) => config.args.push(text(word)),
            // After another flag, a word may be its value or a folder of tests.
            _ if (!before.starts_with('-') || before.contains('=')) && exists() => {
                config.paths.push(text(word));
            }
            _ => return None,
        }
        before = word;
    }
    Some((config, steps))
}

/// A lint, format or type check that leaves nothing behind for the tests.
fn is_check(step: &str) -> bool {
    let mut words = step.split(' ');
    match words.next() {
        Some("eslint" | "oxlint" | "biome" | "prettier") => true,
        // Without the flag it builds.
        Some("tsc") => words.any(|word| word == "--noEmit"),
        _ => false,
    }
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
