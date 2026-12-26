//! Which files a build read, as the compilers told the build tool, and which its rules name.

use crate::changes::{Moment, moment, since, walk};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

/// Runs a command and gives each line it prints.
pub(super) type Run<'a> = &'a dyn Fn(&[String], &mut dyn FnMut(&str)) -> Result<(), String>;

/// The files that the compilers of a build in `dir` read, for every object made since `started`:
/// by their whole paths, and apart from them, by their paths from `dir`, those that the build
/// itself made there. `whole` says that the folder's last build ended and recorded what it read;
/// otherwise Ninja's list is read for every object.
pub(super) fn read(
    entries: &BTreeMap<String, String>,
    dir: &Path,
    started: Moment,
    whole: bool,
    run: Run<'_>,
) -> Result<(BTreeSet<String>, BTreeSet<String>), String> {
    let (mut read, mut made) = (BTreeSet::new(), BTreeSet::new());
    let mut add = |path: &str| {
        let path = dir.join(path);
        match path.strip_prefix(dir) {
            Ok(own) => made.extend(own.to_str().map(str::to_owned)),
            Err(_) => read.extend(path.into_os_string().into_string().ok()),
        }
    };
    if dir.join(".ninja_deps").is_file()
        && let Some(ninja) = entries.get("CMAKE_MAKE_PROGRAM")
    {
        // Ninja keeps the compilers' lists in a file of its own.
        let outputs = whole.then(|| ninja::made_since(dir, started)).flatten();
        ninja::listed(ninja, dir, outputs.as_deref(), run, &mut add)?;
        return Ok((read, made));
    }
    let mut lists = Vec::new();
    let _ = walk(dir, &mut |path, meta| {
        let written = || {
            let time = meta.modified();
            time.is_ok_and(|time| since(moment(time), started))
        };
        let new = !whole || written();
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
    Ok((read, made))
}

/// The files that CMake itself read to configure the build in `dir` and that lie in no folder of
/// `known`, such as a `CMakeLists.txt` and what it takes in by `include()`.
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
pub(crate) fn paths(list: &str) -> Vec<String> {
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
    texts(dir, &["build.make", "Makefile.cmake"])
}

/// Those rules, and the compilers' and the linkers' words, which Make takes from files of their own.
pub(super) fn words(dir: &Path) -> Vec<String> {
    let names = ["build.make", "Makefile.cmake", "flags.make", "link.txt"];
    texts(dir, &names)
}

/// The text of Ninja's files in `dir` and of each file with one of `names`.
fn texts(dir: &Path, names: &[&str]) -> Vec<String> {
    let mut texts = Vec::new();
    let _ = walk(dir, &mut |path, _| {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        if name.ends_with(".ninja") || names.contains(&&*name) {
            texts.extend(fs::read(&path).map(|text| String::from_utf8_lossy(&text).into_owned()));
        }
    });
    texts
}

/// A path in `rules` that leaves the checkout through the link in `dir`, such as one of
/// `${CMAKE_SOURCE_DIR}/../other`. CMake and the compile cache shorten it by its letters alone, so it then
/// names a place in fastgate's home. `own` are the names that lie there.
pub(super) fn escaped(rules: &[String], dir: &Path, own: &[&str]) -> Option<String> {
    let dir = format!("{}/", dir.display());
    let ends = [' ', '"', '\'', '\\', ';', '\n', ':', ')', '|', '&', '$'];
    let paths = rules.iter().flat_map(|rule| rule.split(&dir).skip(1));
    let paths = paths.map(|rest| rest.split(ends).next().unwrap_or_default());
    paths.map(shortened).find(|path| {
        let name = path.split('/').next().unwrap_or_default();
        !name.is_empty() && !own.contains(&name)
    })
}

/// `path` without each `..` and the name before it. A `..` with no name before it stays.
fn shortened(path: &str) -> String {
    let mut names: Vec<&str> = Vec::new();
    for name in path.split('/').filter(|name| !matches!(*name, "" | ".")) {
        match names.last() {
            Some(last) if name == ".." && *last != ".." => {
                names.pop();
            }
            _ => names.push(name),
        }
    }
    names.join("/")
}

/// Whether one of `rules` names the file at `path`. Without any rule to read, it may.
pub(super) fn named(rules: &[String], path: &str) -> bool {
    let name = Path::new(path).file_name().unwrap_or_default();
    let name = name.to_string_lossy();
    // Each build tool writes such a name in a way of its own.
    let marked = name.contains([' ', '$', '#', ':']);
    rules.is_empty() || marked || rules.iter().any(|rule| rule.contains(&*name))
}

#[cfg_attr(not(any(test, target_os = "linux")), expect(dead_code))]
pub(super) mod commands;
mod ninja;

#[cfg(test)]
mod tests;
