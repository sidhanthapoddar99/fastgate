//! The old thread numbers. What is left of one is a word, and only where it says something: a test
//! tool runs its tests side by side anyway, and a command uses one thread anyway, unless it names the
//! variable that holds their number.

use super::super::scan::strip_bom;
use super::super::verify::verify_comments;
use super::super::{Planned, project, shown_path, texts};
use super::{To, rewritten};
use crate::config::build::join::{reads_table, runs_tests, tables_meet, wide_parallel_tables};
use crate::config::load::boundary_file;
use crate::config::load::migrate::numbers::{NEW, OLD};
use crate::config::tree::toml_doc;
use fastgate_base::env::THREADS_ENV;
use fastgate_diag::Diagnostic;
use serde_json::Value as Json;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// One file that may hold numbers.
struct File {
    /// The boundary whose own file this is.
    boundary: Option<String>,
    held: Json,
}

/// Whose setting a word is.
#[derive(PartialEq, Eq)]
enum Of {
    /// Of every target that reads this wide table.
    Every(Vec<String>),
    Boundary(String),
    Target(String),
}

/// One number or word that a file holds.
struct Word {
    file: usize,
    table: Vec<String>,
    of: Of,
    side_by_side: bool,
    /// It is a number.
    old: bool,
    /// The word stands beside the number and says the same, so only the number goes.
    beside: bool,
}

/// Replaces every number in the project's files, those that `changes` already holds too. Returns the
/// test targets that lose a limit above one thread.
pub(in crate::config::migrate) fn plan(
    root: &Path,
    files: &[PathBuf],
    changes: &mut Vec<Planned>,
    in_folder: bool,
) -> Result<Vec<String>, Vec<Diagnostic>> {
    let (mut paths, mut held) = (Vec::new(), Vec::new());
    for path in texts::documents(root, files, changes, in_folder)? {
        let Some(text) = texts::current(&path, changes)? else {
            continue;
        };
        let shown = shown_path(root, &path);
        let boundary = boundary_file::name_of(&shown).map(str::to_owned);
        held.push(read(&text, &shown, boundary)?);
        paths.push((path, text));
    }
    let new = converted(&held, paths.iter().map(|(_, text)| text.as_str()));
    let new = new.map_err(|(file, why)| {
        project::refused(root, format!("{}: {why}", paths[file].0.display()))
    })?;
    for (file, text) in new {
        let (path, old) = &paths[file];
        if !path.starts_with(root) {
            let why = "move the settings into the project first";
            return Err(project::refused(root, format!("{}: {why}", path.display())));
        }
        texts::replace(root, path, Some(old.clone()), text, changes);
    }
    Ok(unbounded(&held))
}

/// The test targets whose nearest setting is a number above one. A service of fixed size that such a
/// target starts may have had room for that many workers only.
fn unbounded(files: &[File]) -> Vec<String> {
    let words = words(files).unwrap_or_default();
    let limited = |target: &Target| {
        let places: [&dyn Fn(&Of) -> bool; 3] = [
            &|of| *of == Of::Target(target.name.clone()),
            &|of| matches!(of, Of::Boundary(_)) && target.takes(of),
            &|of| matches!(of, Of::Every(_)) && target.takes(of),
        ];
        let said = places.iter().map(|place| {
            let here = words.iter().filter(|word| place(&word.of));
            here.collect::<Vec<_>>()
        });
        let nearest = said.into_iter().find(|here| !here.is_empty());
        nearest.is_some_and(|here| {
            here.iter().all(|word| word.side_by_side) && here.iter().any(|word| word.old)
        })
    };
    let tests = |target: &Target| match target.runner.as_str() {
        "command" => !target.command,
        tool => runs_tests(tool),
    };
    let targets = targets(files).into_iter();
    let lose = targets.filter(|target| tests(target) && limited(target));
    lose.map(|target| target.name).collect()
}

/// The machine's own settings without numbers, or `None` when they hold none.
pub(in crate::config::migrate) fn of_the_machine(
    text: &str,
    shown: &Path,
) -> Result<Option<String>, Vec<Diagnostic>> {
    let held = [read(text, shown, None)?];
    let new = converted(&held, [text].into_iter());
    let new = new.map_err(|(_, why)| project::refused(shown, why))?;
    Ok(new.into_iter().next().map(|(_, text)| text))
}

fn read(text: &str, shown: &Path, boundary: Option<String>) -> Result<File, Vec<Diagnostic>> {
    let held = toml_doc::parse(strip_bom(text).1, shown)?.to_json();
    Ok(File { boundary, held })
}

/// The new text of each file that held a number. An error names the file by its place.
fn converted<'a>(
    files: &[File],
    texts: impl Iterator<Item = &'a str>,
) -> Result<Vec<(usize, String)>, (usize, String)> {
    let words = words(files)?;
    let targets = targets(files);
    let mut new = Vec::new();
    for (file, text) in texts.enumerate() {
        let mut own = words.iter().filter(|word| word.file == file && word.old);
        let Some(first) = own.next() else {
            continue;
        };
        let to = std::iter::once(first).chain(own);
        let to = to.map(|word| (word, left(word, &words, &targets)));
        let text = without_numbers(text, &files[file].held, to.collect());
        new.push((file, text.map_err(|why| (file, why))?));
    }
    Ok(new)
}

fn words(files: &[File]) -> Result<Vec<Word>, (usize, String)> {
    let mut words = Vec::new();
    for (at, file) in files.iter().enumerate() {
        for (table, of) in tables(file) {
            let held = table
                .iter()
                .try_fold(&file.held, |held, step| held.get(step));
            let (number, word) = held.map_or((None, None), |held| (held.get(OLD), held.get(NEW)));
            // Any other value stays, for the load to name.
            let number = number.and_then(Json::as_u64).filter(|number| *number > 0);
            let word = word.and_then(Json::as_bool);
            let number = number.map(|number| number > 1);
            if number.is_some() && word.is_some() && number != word {
                let place = if table.is_empty() {
                    "the file".to_owned()
                } else {
                    format!("`[{}]`", table.join("."))
                };
                let why = format!("{place} sets `{OLD}` and `{NEW}`, and the two differ; keep one");
                return Err((at, why));
            }
            let Some(side_by_side) = word.or(number) else {
                continue;
            };
            words.push(Word {
                file: at,
                table,
                of,
                side_by_side,
                old: number.is_some(),
                beside: word.is_some(),
            });
        }
    }
    Ok(words)
}

/// Every table of a file that may hold the setting, and whose setting that is.
fn tables(file: &File) -> Vec<(Vec<String>, Of)> {
    let names = |top: &str| {
        let table = file.held.get(top).and_then(Json::as_object);
        let names = table.into_iter().flat_map(serde_json::Map::keys);
        names.cloned().collect::<Vec<_>>()
    };
    let named = |top: &str, name: &str| vec![top.to_owned(), name.to_owned()];
    let targets = names("target").into_iter();
    let targets = targets.map(|name| (named("target", &name), Of::Target(name)));
    if let Some(own) = &file.boundary {
        let own = (Vec::new(), Of::Boundary(own.clone()));
        return targets.chain([own]).collect();
    }
    let boundaries = names("boundary").into_iter();
    let boundaries = boundaries.map(|name| (named("boundary", &name), Of::Boundary(name)));
    let wide = wide_parallel_tables().map(|table| {
        let table: Vec<_> = table.iter().map(|&step| step.to_owned()).collect();
        (table.clone(), Of::Every(table))
    });
    targets.chain(boundaries).chain(wide).collect()
}

/// A target as all files together describe it.
struct Target {
    name: String,
    boundary: Option<String>,
    runner: String,
    /// It is a command that runs once, and not a test tool or a command for each file.
    command: bool,
    /// It names the variable that holds its number of threads.
    names_threads: bool,
}

impl Target {
    /// Whether it uses one thread as long as no word says otherwise.
    fn one_thread(&self) -> bool {
        self.command && !self.names_threads
    }

    /// Whether it takes the word of a wider place when it has none of its own.
    fn takes(&self, of: &Of) -> bool {
        match of {
            Of::Every(table) => reads_table(&self.runner, table),
            Of::Boundary(name) => self.boundary.as_ref() == Some(name),
            Of::Target(_) => false,
        }
    }
}

/// One table of a target, and the boundary whose own file holds it.
type Part<'a> = (&'a Json, Option<&'a str>);

fn targets(files: &[File]) -> Vec<Target> {
    let mut found: Vec<(String, Vec<Part<'_>>)> = Vec::new();
    for file in files {
        let table = file.held.get("target").and_then(Json::as_object);
        for (name, held) in table.into_iter().flatten() {
            let part = (held, file.boundary.as_deref());
            match found.iter_mut().find(|(known, _)| known == name) {
                Some((_, parts)) => parts.push(part),
                None => found.push((name.clone(), vec![part])),
            }
        }
    }
    let boundary_of = |parts: &[Part<'_>]| {
        let named = |(held, file): &Part<'_>| {
            let named = held.get("boundary").and_then(Json::as_str);
            named.or(*file).map(str::to_owned)
        };
        parts.iter().find_map(named)
    };
    let settings_of = |name: &str| {
        let name = name.to_owned();
        let own = files.iter().filter_map(move |file| {
            if file.boundary.as_ref() == Some(&name) {
                return Some(&file.held);
            }
            file.held.get("boundary")?.get(&name)
        });
        own.collect::<Vec<_>>()
    };
    let described = found.into_iter().map(|(name, parts)| {
        let boundary = boundary_of(&parts);
        let mut settings: Vec<&Json> = parts.iter().map(|(held, _)| *held).collect();
        settings.extend(boundary.as_deref().map(settings_of).into_iter().flatten());
        let first = |key: &str| settings.iter().find_map(|held| held.get(key));
        // A target takes each variable that it does not set itself from its boundary.
        let env = settings
            .iter()
            .filter_map(|held| held.get("env")?.as_object());
        let mut known = BTreeSet::new();
        let env = env.flatten().filter(|(name, _)| known.insert(*name));
        let names_threads = ["command", "wrap"]
            .into_iter()
            .filter_map(first)
            .chain(env.map(|(_, value)| value))
            .any(|value| value.to_string().contains(THREADS_ENV));
        let runner = first("runner").and_then(Json::as_str).unwrap_or_default();
        Target {
            command: runner == "command" && first("per-file").is_none(),
            runner: runner.to_owned(),
            names_threads,
            boundary,
            name,
        }
    });
    described.collect()
}

/// What is left of a number: the word, or nothing where fastgate does the same without it.
fn left(word: &Word, words: &[Word], targets: &[Target]) -> Option<bool> {
    if word.beside {
        return None;
    }
    let others = |says: bool, of: &dyn Fn(&Of) -> bool| {
        let other = |held: &&Word| held.side_by_side == says && !std::ptr::eq(*held, word);
        words.iter().filter(other).any(|held| of(&held.of))
    };
    let says = word.side_by_side;
    let said = match &word.of {
        Of::Every(table) => {
            let meets = |of: &Of| matches!(of, Of::Every(other) if tables_meet(table, other));
            !says || others(false, &meets)
        }
        Of::Boundary(name) => {
            let own = |target: &&Target| {
                let of = |held: &Word| held.of == Of::Target(target.name.clone());
                target.boundary.as_ref() == Some(name) && !words.iter().any(of)
            };
            let takes: Vec<_> = targets.iter().filter(own).collect();
            let single = takes.iter().filter(|target| target.one_thread()).count();
            let wider = |of: &Of| *of == word.of || takes.iter().any(|target| target.takes(of));
            match says {
                true => single > 0 || others(false, &wider),
                false => takes.len() > single || takes.is_empty() || others(true, &wider),
            }
        }
        Of::Target(name) => {
            let target = targets.iter().find(|target| target.name == *name);
            let single = target.is_some_and(Target::one_thread);
            let wider = |of: &Of| *of == word.of || target.is_some_and(|target| target.takes(of));
            says == single || others(!says, &wider)
        }
    };
    said.then_some(says)
}

/// `text` with each number replaced by what is left of it, proved to hold the same settings and
/// comments otherwise.
fn without_numbers(
    text: &str,
    held: &Json,
    to: Vec<(&Word, Option<bool>)>,
) -> Result<String, String> {
    let (bom, body) = strip_bom(text);
    let (mut new, mut wanted) = (body.to_owned(), held.clone());
    for (word, left) in to {
        let steps = word.table.iter().map(String::as_str);
        let path: Vec<&str> = steps.chain([OLD]).collect();
        let value = left.map(|word| word.to_string());
        let to = value
            .as_deref()
            .map_or(To::Gone, |value| To::Set { name: NEW, value });
        new = rewritten(&new, &path, &to)?;
        settled(&mut wanted, &path, left);
    }
    let got = toml_doc::parse(&new, Path::new(""));
    let got = got.map_err(|_| "the changed text is no TOML")?.to_json();
    if filled(&got) != filled(&wanted) {
        return Err("the changed text would hold other settings".to_owned());
    }
    verify_comments(body, &new)?;
    Ok(if bom { format!("\u{feff}{new}") } else { new })
}

/// Makes the same change to the values.
fn settled(held: &mut Json, path: &[&str], word: Option<bool>) {
    let Some((step, rest)) = path.split_first() else {
        return;
    };
    let Some(table) = held.as_object_mut() else {
        return;
    };
    if !rest.is_empty() {
        if let Some(child) = table.get_mut(*step) {
            settled(child, rest, word);
        }
        return;
    }
    table.remove(*step);
    if let Some(word) = word {
        table.insert(NEW.to_owned(), Json::Bool(word));
    }
}

/// The values without empty tables, because a table whose only key went goes with it.
fn filled(held: &Json) -> Json {
    super::super::verify::without_empty_tables(held.clone())
}
