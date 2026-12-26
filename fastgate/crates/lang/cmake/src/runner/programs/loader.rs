//! The libraries the system's loader finds for each program, asked of the loader itself with
//! `--list`, which loads them as a start would and runs none of the program's code. It runs in the
//! test's working folder with the test's variables, so the answer holds the loader's own search,
//! `LD_LIBRARY_PATH`, `LD_PRELOAD`, its cache and every path relative to that folder.

use super::super::call::Place;
use super::facts::Start;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// One call of the shell for the programs that start alike: `sh -c LIST sh <folder> <loader> <m>
/// <m variables> <programs>`. Only the loader gets the variables, through `env`, so a preloaded
/// library never runs in the shell; with none, the shell starts the loader itself. `eval` reads
/// only the shell's own `${n}`, `$i` and `$p`. A line `== <program>` comes before what the loader
/// says of each, and `!! <status>` when it fails.
pub(super) const LIST: &str = r#"d=$1; i=$2; m=$3; shift 3
cd "$d" || exit 1
e=; j=1
while [ "$j" -le "$m" ]; do e="$e \"\${$j}\""; j=$((j + 1)); done
[ "$m" -gt 0 ] && e="env$e"
j=$((m + 1))
while [ "$j" -le "$#" ]; do
  eval "p=\${$j}"
  printf '== %s\n' "$p"
  eval "$e \"\$i\" --list \"\$p\"" || printf '!! %s\n' "$?"
  j=$((j + 1))
done"#;

/// The libraries of each start in `started`, or why they cannot be told.
pub(super) fn loads(
    place: &Place<'_>,
    started: &[Start],
) -> BTreeMap<Start, Result<Vec<PathBuf>, String>> {
    let mut alike: BTreeMap<(&str, &[String], &Path), Vec<&Start>> = BTreeMap::new();
    for start in started {
        let key = (
            start.interpreter.as_str(),
            &start.env[..],
            start.folder.as_path(),
        );
        let group = alike.entry(key).or_default();
        // Tests that start one program alike ask the loader once.
        if !group.contains(&start) {
            group.push(start);
        }
    }
    let mut found = BTreeMap::new();
    for ((interpreter, env, folder), starts) in alike {
        let argv = shell_argv(folder, interpreter, env, &starts);
        // `--list` runs none of a program's code, so it is a question; one a plain child cannot
        // answer is asked under the guard, whose log keeps what the loader said on stderr.
        let said = match place.ctx.launcher.ask_plainly(&argv, place.ctx.run.timeout) {
            Some(said) => Some(said),
            None => under_guard(place, &argv),
        };
        let read = said.as_deref().map(read).unwrap_or_default();
        for start in starts {
            let libraries = read
                .get(&start.program.display().to_string())
                .cloned()
                .unwrap_or_else(|| Err("the loader could not be asked".to_owned()))
                .map(|paths| paths.into_iter().map(PathBuf::from).collect());
            found.insert(start.clone(), libraries);
        }
    }
    found
}

fn shell_argv(folder: &Path, interpreter: &str, env: &[String], starts: &[&Start]) -> Vec<String> {
    let mut argv = vec![
        "/bin/sh".to_owned(),
        "-c".to_owned(),
        LIST.to_owned(),
        "sh".to_owned(),
        folder.display().to_string(),
        interpreter.to_owned(),
        env.len().to_string(),
    ];
    argv.extend(env.iter().cloned());
    argv.extend(
        starts
            .iter()
            .map(|start| start.program.display().to_string()),
    );
    argv
}

/// What the shell printed on stdout under the target's guard, `None` when it failed.
fn under_guard(place: &Place<'_>, argv: &[String]) -> Option<String> {
    let mut said = String::new();
    let ended = place
        .ctx
        .launcher
        .run(argv, &[], place.ctx.target_cap(), &mut |line| {
            said.push_str(line);
            said.push('\n');
            false
        });
    ended
        .ok()
        .filter(|ended| ended.exit == Some(0))
        .map(|_| said)
}

/// What the loader said of each program: the path of each library it loads, the loader itself
/// among them, or why it could not tell them all.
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
        if line.trim().is_empty() {
            continue;
        }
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
/// the loader. `None` for the kernel's own library, which has no file. Any other line, and a path
/// that is not whole, is an error, so a library is never left out unseen.
fn library(line: &str) -> Result<Option<String>, String> {
    let line = line.trim();
    if let Some(status) = line.strip_prefix("!! ") {
        return Err(format!(
            "the loader could not list its libraries (exit {status})"
        ));
    }
    if let Some((name, rest)) = line.split_once(" => ")
        && rest.trim() == "not found"
    {
        return Err(format!("the loader finds no `{name}`"));
    }
    let unread = || format!("the loader said `{line}`, which fastgate cannot read");
    let (body, _) = line
        .rsplit_once(" (0x")
        .filter(|_| line.ends_with(')'))
        .ok_or_else(unread)?;
    let (name, path) = match body.split_once(" => ") {
        Some((name, path)) => (name, path.trim()),
        None => (body, body),
    };
    if path.starts_with('/') {
        return Ok(Some(path.to_owned()));
    }
    let kernel = ["linux-vdso", "linux-gate"]
        .iter()
        .any(|own| name.starts_with(own));
    match kernel && (path.is_empty() || path == name) {
        true => Ok(None),
        false => Err(format!(
            "the loader finds `{name}` at `{path}`, a path that is not whole"
        )),
    }
}
