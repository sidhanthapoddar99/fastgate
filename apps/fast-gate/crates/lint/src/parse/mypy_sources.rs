//! Mypy's pinned verbose protocol names the source roots it discovered. Other recognized lines
//! describe its configuration and import graph. They stay out of fast-gate's diagnostics.

#[derive(Default)]
pub(super) struct Inventory {
    pub sources: Vec<String>,
    pub imports: Vec<String>,
}

pub(super) fn read(stderr: &str, findings: usize, exit: i32) -> Result<Inventory, String> {
    let mut inventory = Inventory::default();
    let mut graph = None;
    let mut finished = false;
    for line in stderr.lines().filter(|line| !line.is_empty()) {
        if finished {
            return Err("unexpected mypy output after its build summary".into());
        }
        let words = line
            .strip_prefix("LOG:  ")
            .ok_or("unexpected mypy stderr output")?;
        if let Some(record) = words.strip_prefix("Found source:") {
            inventory.sources.push(source(record.trim_start())?);
        } else if let Some(summary) = words.strip_prefix("Build finished in ") {
            let (modules, errors) = summary_counts(summary).ok_or("invalid mypy build summary")?;
            if errors != findings
                || graph.is_some_and(|n| modules != n)
                || (exit != 2 && modules < inventory.sources.len())
            {
                return Err("mypy’s build summary disagrees with its inventory or findings".into());
            }
            finished = true;
        } else if let Some(record) = words.strip_prefix("Parsing ") {
            let (path, name) = record
                .rsplit_once(" (")
                .ok_or("invalid mypy parsing record")?;
            if path.is_empty() || !name.strip_suffix(')').is_some_and(module) {
                return Err("invalid mypy parsing record".into());
            }
            inventory.imports.push(path.to_owned());
        } else if let Some(record) = words.strip_prefix("Loaded graph with ") {
            if graph
                .replace(graph_size(record).ok_or("invalid mypy graph record")?)
                .is_some()
            {
                return Err("repeated mypy graph record".into());
            }
        } else if !progress(words) {
            return Err("an unknown mypy progress record".into());
        }
    }
    if !inventory.sources.is_empty() && !finished {
        return Err("mypy’s source inventory has no final build summary".into());
    }
    Ok(inventory)
}

fn progress(words: &str) -> bool {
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
            "Mypy Version" => crate::tool::is_version(value),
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
        || words == "Bailing due to parse errors"
        || ["Silencing ", "Skipping ", "Processing "]
            .iter()
            .any(|prefix| {
                words
                    .strip_prefix(prefix)
                    .is_some_and(|tail| tail.split_once(' ').is_some())
            })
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
        && (mode == "inherently stale" || mode.starts_with("stale due to "))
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

fn source(record: &str) -> Result<String, String> {
    let invalid = "an invalid mypy source record";
    let literal = record.strip_prefix("BuildSource(path=").ok_or(invalid)?;
    let quote = literal
        .chars()
        .next()
        .filter(|q| matches!(q, '\'' | '"'))
        .ok_or(invalid)?;
    let mut path = String::new();
    let mut chars = literal[quote.len_utf8()..].chars();
    while let Some(ch) = chars.next() {
        if ch == quote {
            let rest = chars.as_str();
            if path.is_empty() || !rest.starts_with(", module=") || !rest.ends_with(')') {
                return Err(invalid.into());
            }
            return Ok(path);
        }
        if ch == '\\' {
            path.push(
                chars
                    .next()
                    .filter(|c| matches!(c, '\\' | '\'' | '"'))
                    .ok_or(invalid)?,
            );
        } else {
            path.push(ch);
        }
    }
    Err(invalid.into())
}
