//! The libraries the system's loader finds for each program, asked of the loader itself with
//! `--list`, which loads them as a start would and runs none of the program's code. So the answer
//! holds the loader's own search, `LD_LIBRARY_PATH`, `LD_PRELOAD` and its cache.

use super::super::call::Place;
use super::facts::Start;
use std::collections::BTreeMap;
use std::path::PathBuf;

/// One call of the shell for many programs: a line `== <program>` before what the loader says of
/// each, and `!! <status>` when it fails.
const LIST: &str = "i=$1; shift; for p; do printf '== %s\\n' \"$p\"; \"$i\" --list \"$p\" || printf '!! %s\\n' \"$?\"; done";

/// The libraries of each program in `started`, or why they cannot be told. The programs that start
/// alike are asked in one call.
pub(super) fn loads(
    place: &Place<'_>,
    started: &[(fastgate_run::CaseId, Start)],
) -> BTreeMap<PathBuf, Result<Vec<PathBuf>, String>> {
    let mut alike: BTreeMap<(&str, &[String]), Vec<&PathBuf>> = BTreeMap::new();
    for (_, start) in started {
        let group = alike.entry((&start.interpreter, &start.env)).or_default();
        if !group.contains(&&start.program) {
            group.push(&start.program);
        }
    }
    let mut found = BTreeMap::new();
    for ((interpreter, env), programs) in alike {
        let mut argv = vec![
            "/bin/sh".to_owned(),
            "-c".to_owned(),
            LIST.to_owned(),
            "sh".to_owned(),
        ];
        argv.push(interpreter.to_owned());
        argv.extend(programs.iter().map(|program| program.display().to_string()));
        let env: Vec<(String, String)> = env
            .iter()
            .filter_map(|word| word.split_once('='))
            .map(|(name, value)| (name.to_owned(), value.to_owned()))
            .collect();
        let mut said = String::new();
        let ended = place
            .ctx
            .launcher
            .run(&argv, &env, place.ctx.target_cap(), &mut |line| {
                said.push_str(line);
                said.push('\n');
                false
            });
        let mut read = match ended {
            Ok(ended) if ended.exit == Some(0) => read(&said),
            _ => BTreeMap::new(),
        };
        for program in programs {
            let libraries = read.remove(&program.display().to_string());
            let libraries =
                libraries.unwrap_or_else(|| Err("the loader could not be asked".to_owned()));
            found.insert(
                program.clone(),
                libraries.map(|paths| paths.into_iter().map(PathBuf::from).collect()),
            );
        }
    }
    found
}

/// What the loader said of each program: the path of each library it loads, the loader itself
/// among them, or why it could not tell them.
pub(super) fn read(said: &str) -> BTreeMap<String, Result<Vec<String>, String>> {
    let mut found: BTreeMap<String, Result<Vec<String>, String>> = BTreeMap::new();
    let mut current: Option<String> = None;
    for line in said.lines() {
        if let Some(program) = line.strip_prefix("== ") {
            current = Some(program.to_owned());
            found.insert(program.to_owned(), Ok(Vec::new()));
            continue;
        }
        let Some(program) = &current else {
            continue;
        };
        let Some(Ok(libraries)) = found.get_mut(program) else {
            continue;
        };
        match library(line) {
            Ok(Some(path)) => libraries.push(path),
            Ok(None) => {}
            Err(why) => {
                found.insert(program.clone(), Err(why));
            }
        }
    }
    found
}

/// The path in one line of the loader's list: `name => path (address)`, or `path (address)` for
/// the loader. `None` for a library with no file, such as the kernel's vDSO.
fn library(line: &str) -> Result<Option<String>, String> {
    let line = line.trim();
    if let Some(status) = line.strip_prefix("!! ") {
        return Err(format!(
            "the loader could not list its libraries (exit {status})"
        ));
    }
    let named = match line.split_once(" => ") {
        Some((name, rest)) if rest.trim() == "not found" => {
            return Err(format!("the loader finds no `{name}`"));
        }
        Some((_, rest)) => rest,
        None => line,
    };
    let path = named
        .rsplit_once(" (")
        .map_or(named, |(path, _)| path)
        .trim();
    Ok(path.starts_with('/').then(|| path.to_owned()))
}
