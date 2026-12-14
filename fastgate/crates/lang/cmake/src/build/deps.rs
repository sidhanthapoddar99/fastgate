//! Which files a build read, as the compilers told the build tool, and which its rules name.

use crate::changes::{Moment, moment, since, walk};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

/// Runs a command and gives each line it prints.
pub(super) type Run<'a> = &'a dyn Fn(&[String], &mut dyn FnMut(&str)) -> Result<(), String>;

/// The files that the compilers of a build in `dir` read, by their whole paths, for every object
/// made since `started`. What the build itself made in `dir` is left out, because the build tool
/// makes it again by its own rules.
pub(super) fn read(
    entries: &BTreeMap<String, String>,
    dir: &Path,
    started: Moment,
    run: Run<'_>,
) -> Result<BTreeSet<String>, String> {
    let mut read = BTreeSet::new();
    let mut add = |path: &str| {
        let path = dir.join(path);
        if !path.starts_with(dir) {
            read.extend(path.into_os_string().into_string().ok());
        }
    };
    if dir.join(".ninja_deps").is_file()
        && let Some(ninja) = entries.get("CMAKE_MAKE_PROGRAM")
    {
        // Ninja keeps the compilers' lists in a file of its own, and prints each path indented.
        let dir = dir.display().to_string();
        let argv = [ninja, "-C", &dir, "-t", "deps"].map(str::to_owned);
        run(&argv, &mut |line| {
            if line.starts_with("    ") {
                add(line.trim());
            }
        })?;
        return Ok(read);
    }
    let mut lists = Vec::new();
    let _ = walk(dir, &mut |path, meta| {
        let new = meta
            .modified()
            .is_ok_and(|time| since(moment(time), started));
        if new && path.extension().is_some_and(|end| end == "d") {
            lists.push(path);
        }
    });
    for list in lists {
        let text = fs::read(&list).map_err(|why| format!("{}: {why}", list.display()))?;
        paths(&String::from_utf8_lossy(&text))
            .iter()
            .for_each(|path| add(path));
    }
    Ok(read)
}

/// The files that CMake itself read to configure the build in `dir` and that lie in no folder of
/// `known`, such as an `include()` of a file beside the checkout.
pub(super) fn configured(dir: &Path, known: &[&Path]) -> BTreeSet<String> {
    let mut read = BTreeSet::new();
    for rule in rules(dir) {
        let make = rule.split_once("set(CMAKE_MAKEFILE_DEPENDS");
        if let Some((list, _)) = make.and_then(|(_, rest)| rest.split_once("\n  )")) {
            let lines = list.lines().map(|line| line.trim().trim_matches('"'));
            read.extend(lines.map(str::to_owned));
        }
        let ninja = rule.lines().find(|line| line.contains(": RERUN_CMAKE "));
        if let Some((_, list)) = ninja.and_then(|line| line.split_once(" | ")) {
            let mark = |path: &str| path.replace('\0', " ").replace("$:", ":");
            read.extend(list.replace("$ ", "\0").split(' ').map(mark));
        }
    }
    let outside = |path: &String| {
        let path = Path::new(path);
        path.is_absolute() && !known.iter().any(|folder| path.starts_with(folder))
    };
    read.retain(outside);
    read
}

/// The files a compiler's list names: what follows the object's own name, with the spaces and
/// signs that Make needs marked.
fn paths(list: &str) -> Vec<String> {
    let mut paths = Vec::new();
    let mut path = String::new();
    let mut letters = list.chars().peekable();
    while let Some(letter) = letters.next() {
        match (letter, letters.peek()) {
            ('\\', Some('\n' | '\r')) => {}
            ('\\', Some(' ' | '#')) | ('$', Some('$')) => path.extend(letters.next()),
            (letter, _) if letter.is_whitespace() => paths.push(std::mem::take(&mut path)),
            (letter, _) => path.push(letter),
        }
    }
    paths.push(path);
    paths.retain(|path| !path.is_empty() && !path.ends_with(':'));
    paths
}

/// The text of the build tool's rules in `dir`.
pub(super) fn rules(dir: &Path) -> Vec<String> {
    let mut rules = Vec::new();
    let _ = walk(dir, &mut |path, _| {
        let is_rule = path.extension().is_some_and(|end| end == "ninja")
            || path
                .file_name()
                .is_some_and(|name| name == "build.make" || name == "Makefile.cmake");
        if is_rule {
            rules.extend(fs::read(path).map(|text| String::from_utf8_lossy(&text).into_owned()));
        }
    });
    rules
}

/// Whether one of `rules` names the file at `path`. Without any rule to read, it may.
pub(super) fn named(rules: &[String], path: &str) -> bool {
    let name = Path::new(path).file_name().unwrap_or_default();
    let name = name.to_string_lossy();
    // Each build tool writes such a name in a way of its own.
    let marked = name.contains([' ', '$', '#', ':']);
    rules.is_empty() || marked || rules.iter().any(|rule| rule.contains(&*name))
}

#[cfg(test)]
mod tests;
