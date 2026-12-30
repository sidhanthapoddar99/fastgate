//! Mypy's pinned verbose protocol names the source roots it discovered. Other recognized records
//! describe its configuration and import graph. They stay out of fastgate's diagnostics. A line that is
//! no record, such as a warning about an option in `mypy.ini`, says nothing of what mypy checked.

#[derive(Default)]
pub(super) struct Inventory {
    pub sources: Vec<String>,
    pub imports: Vec<String>,
    /// The Python whose installed packages it looked through.
    pub python: Vec<String>,
    /// How many modules mypy took from its own cache.
    pub cached: usize,
}

mod phase;
use fastgate_diag::findings::finding::{Place, lexical};
use phase::{Phase, Record};
use std::collections::{BTreeMap, btree_map::Entry};
use std::path::{Component, Path, PathBuf};

pub(super) fn read(
    stderr: &str,
    findings: usize,
    exit: i32,
    place: Place<'_>,
) -> Result<Inventory, String> {
    let mut inventory = Inventory::default();
    let mut modules_seen = BTreeMap::new();
    let mut phase = Phase::Reading;
    let mut graph = None;
    for words in stderr
        .lines()
        .filter_map(|line| line.strip_prefix("LOG:  "))
    {
        let invalid = |why| crate::parse::bad_line(why, words);
        let mut record = Record::read(words).map_err(invalid)?;
        // With a cache, the summary counts only the modules mypy loaded and the errors it found in
        // this run, and it prints the cached ones beside them. Every module of the graph was then
        // named as it was parsed or found fresh, so the graph's own count is the one to hold.
        if inventory.cached > 0
            && let Record::Summary(modules, errors) = record
            && let Some(nodes) = graph
            && modules <= nodes
        {
            record = Record::Summary(nodes, errors.max(findings));
        }
        phase = phase
            .advance(record, exit == 2 && findings > 0)
            .map_err(invalid)?;
        match record {
            Record::Summary(modules, errors) => {
                // mypy counts each line of a hint, and a message it then prints once, such as one in
                // a `finally` block. So it never counts fewer than it prints, nor any for none.
                let printed_all = errors >= findings && (errors == 0 || findings > 0);
                if !printed_all || (exit != 2 && modules != modules_seen.len()) {
                    return Err(
                        "mypy’s build summary disagrees with its inventory or findings".into(),
                    );
                }
            }
            Record::Source(source_record) => {
                let (path, module) = source(source_record).map_err(invalid)?;
                observe_module(&mut modules_seen, module, &path, place.cwd)?;
                inventory.sources.push(path);
            }
            Record::Progress => read_progress(words, &mut inventory, &mut modules_seen, place.cwd)?,
            Record::Graph(nodes) => graph = Some(nodes),
            Record::Stopped => {}
        }
    }
    let unproven = !stderr.is_empty() && exit == 0;
    if (unproven || !inventory.sources.is_empty()) && phase != Phase::Finished {
        return Err("mypy’s source inventory has no final build summary".into());
    }
    Ok(inventory)
}

fn read_progress(
    words: &str,
    inventory: &mut Inventory,
    modules_seen: &mut BTreeMap<String, PathBuf>,
    cwd: &Path,
) -> Result<(), &'static str> {
    let kept = fresh(words);
    inventory.cached += usize::from(kept.is_some());
    let parsed = words
        .strip_prefix("Parsing ")
        .map(|record| module_path(record).ok_or("invalid mypy parsing record"))
        .transpose()?;
    if let Some((path, module)) = kept.or(parsed) {
        observe_module(modules_seen, module.to_owned(), path, cwd)?;
        inventory.imports.push(path.to_owned());
    } else if !progress(words) {
        return Err("an unknown mypy progress record");
    } else if let Some(python) = words.strip_prefix("Configured Executable:") {
        let python = Some(python.trim()).filter(|python| *python != "None");
        inventory.python.extend(python.map(str::to_owned));
    }
    Ok(())
}

/// The module a cache record says is unchanged since mypy last checked it: `Metadata fresh for
/// <module>: file <path>`, or the same module under a new time, whose record ends with the cache's
/// own file and that time.
fn fresh(words: &str) -> Option<(&str, &str)> {
    let (name, path) = if let Some(record) = words.strip_prefix("Metadata fresh for ") {
        record.split_once(": file ")?
    } else {
        let record = words.strip_prefix("Updating mtime for ")?;
        let (name, rest) = record.split_once(": file ")?;
        let (rest, time) = rest.rsplit_once(", mtime ")?;
        time.parse::<u64>().ok()?;
        (name, rest.rsplit_once(", meta ")?.0)
    };
    (valid_path(path) && module(name)).then_some((path, name))
}

/// A record of what mypy does with its own cache, which decides no finding.
fn cache_progress(words: &str) -> bool {
    let reason = |prefix: &str, between: &str| {
        words
            .strip_prefix(prefix)
            .and_then(|rest| rest.split_once(between))
            .is_some_and(|(name, rest)| module(name) && !rest.is_empty())
    };
    reason("Metadata abandoned for ", ": ")
        || reason("Could not load cache for ", ": ")
        || reason("Could not load meta_ex for ", ": ")
        || reason("Writing ", " ")
        || words.strip_prefix("Cached module ").is_some_and(|rest| {
            rest.strip_suffix(" has same interface")
                .or_else(|| rest.strip_suffix(" has changed interface"))
                .is_some_and(module)
        })
}

fn observe_module(
    modules: &mut BTreeMap<String, PathBuf>,
    name: String,
    path: &str,
    cwd: &Path,
) -> Result<(), &'static str> {
    if !valid_path(path) {
        return Err("an invalid mypy module path");
    }
    let path = lexical(&cwd.join(path));
    match modules.entry(name) {
        Entry::Vacant(entry) => {
            entry.insert(path);
            Ok(())
        }
        Entry::Occupied(entry) if entry.get() == &path => Ok(()),
        Entry::Occupied(_) => Err("mypy named more than one path for the same module"),
    }
}

fn progress(words: &str) -> bool {
    if cache_progress(words) {
        return true;
    }
    if let Some(summary) = words.strip_prefix("Found ") {
        return summary
            .split_once(" SCCs; largest has ")
            .is_some_and(|(count, largest)| {
                count.parse::<usize>().is_ok()
                    && largest
                        .strip_suffix(" nodes")
                        .is_some_and(|n| n.parse::<usize>().is_ok())
            });
    }
    if let Some(record) = words.strip_prefix("Scheduling SCC ") {
        return scheduling(record);
    }
    if let Some((label, value)) = words.split_once(':') {
        let value = value.trim_start();
        return match label {
            "Mypy Version" => fastgate_workspace::check::tool::is_version(value),
            "Compiled" => matches!(value, "True" | "False"),
            "Exclude" => value.starts_with('[') && value.ends_with(']'),
            "Could not load plugins snapshot" => value.ends_with("plugins_snapshot.json"),
            "Config File" | "Configured Executable" | "Current Executable" | "Cache Dir" => {
                !value.is_empty()
            }
            _ => other_progress(words),
        };
    }
    other_progress(words)
}

fn other_progress(words: &str) -> bool {
    ["Metadata not found for ", "Metadata abandoned for "]
        .iter()
        .any(|prefix| words.strip_prefix(prefix).is_some_and(module))
        || ["Silencing ", "Skipping "]
            .iter()
            .any(|prefix| words.strip_prefix(prefix).and_then(module_path).is_some())
        || words
            .strip_prefix("Processing ")
            .and_then(|rest| rest.strip_suffix(" fresh SCCs"))
            .is_some_and(|count| count.parse::<usize>().is_ok())
}

fn valid_path(path: &str) -> bool {
    !path.is_empty()
        && !path.contains(['\r', '\n', '\0'])
        && !Path::new(path)
            .components()
            .any(|part| part == Component::ParentDir)
}

fn module_path(record: &str) -> Option<(&str, &str)> {
    let (path, name) = record.rsplit_once(" (")?;
    let name = name.strip_suffix(')')?;
    (valid_path(path) && module(name)).then_some((path, name))
}

fn scheduling(record: &str) -> bool {
    let Some((desc, mode)) = record.split_once(") as ") else {
        return false;
    };
    let Some((kind, modules)) = desc.split_once(" (") else {
        return false;
    };
    let size = if kind == "singleton" {
        Some(1)
    } else {
        kind.strip_prefix("of size ").and_then(|n| n.parse().ok())
    };
    let names = modules.split_whitespace();
    size == Some(names.clone().count())
        && names.into_iter().all(module)
        && (mode == "inherently stale"
            || mode.starts_with("inherently stale (")
            || mode.starts_with("inherently stale with stale deps (")
            || mode.starts_with("stale due to "))
}

fn module(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|ch| !ch.is_whitespace() && !matches!(ch, '(' | ')'))
}

fn graph_size(record: &str) -> Option<usize> {
    let (nodes, seconds) = record.split_once(" nodes (")?;
    duration(seconds.strip_suffix(" sec)")?)?;
    nodes.parse().ok()
}

fn duration(value: &str) -> Option<f64> {
    value
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite() && *v >= 0.0)
}

fn summary_counts(summary: &str) -> Option<(usize, usize)> {
    let (seconds, rest) = summary.split_once(" seconds with ")?;
    duration(seconds)?;
    let (modules, rest) = rest.split_once(" modules, and ")?;
    Some((
        modules.parse().ok()?,
        rest.strip_suffix(" errors")?.parse().ok()?,
    ))
}

fn source(record: &str) -> Result<(String, String), &'static str> {
    source_record(record).ok_or("an invalid mypy source record")
}

fn source_record(record: &str) -> Option<(String, String)> {
    let (path, rest) = python_string(record.strip_prefix("BuildSource(path=")?)?;
    let (name, rest) = python_string(rest.strip_prefix(", module=")?)?;
    if path.is_empty() || !module(&name) {
        return None;
    }
    // The launcher always provides filesystem operands, so embedded source text is invalid.
    let base = rest.strip_prefix(", has_text=False, base_dir=")?;
    let rest = match base.strip_prefix("None") {
        Some(rest) => rest,
        None => python_string(base)?.1,
    };
    matches!(rest, ", followed=False)" | ", followed=True)").then_some((path, name))
}

fn python_string(literal: &str) -> Option<(String, &str)> {
    let mut chars = literal.chars();
    let quote = chars.next().filter(|q| matches!(q, '\'' | '"'))?;
    let mut value = String::new();
    while let Some(ch) = chars.next() {
        if ch == quote {
            return Some((value, chars.as_str()));
        }
        if ch == '\\' {
            value.push(match chars.next()? {
                ch @ ('\\' | '\'' | '"') => ch,
                't' => '\t',
                'x' => codepoint(&mut chars, 2)?,
                'u' => codepoint(&mut chars, 4)?,
                'U' => codepoint(&mut chars, 8)?,
                _ => return None,
            });
        } else {
            value.push(ch);
        }
    }
    None
}

fn codepoint(chars: &mut std::str::Chars<'_>, width: usize) -> Option<char> {
    let value = (0..width).try_fold(0u32, |value, _| {
        Some(value * 16 + chars.next()?.to_digit(16)?)
    })?;
    char::from_u32(value)
}
