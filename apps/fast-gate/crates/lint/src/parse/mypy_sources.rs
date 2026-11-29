//! Mypy's pinned verbose protocol names the source roots it discovered. Other recognized lines
//! describe its configuration and import graph. They stay out of fast-gate's diagnostics.

const PROGRESS: &[&str] = &[
    "Mypy Version:",
    "Config File:",
    "Configured Executable:",
    "Current Executable:",
    "Cache Dir:",
    "Compiled:",
    "Exclude:",
    "Could not load plugins snapshot: ",
    "Metadata not found for ",
    "Metadata abandoned for ",
    "Parsing ",
    "Loaded graph with ",
    "Scheduling SCC ",
    "Bailing due to ",
    "Silencing ",
    "Skipping ",
    "Processing ",
];

pub(super) fn read(stderr: &str, findings: usize) -> Result<Vec<String>, String> {
    let mut sources = Vec::new();
    let mut finished = false;
    for line in stderr.lines().filter(|line| !line.is_empty()) {
        if finished {
            return Err("unexpected mypy output after its build summary".into());
        }
        let words = line
            .strip_prefix("LOG:  ")
            .ok_or("unexpected mypy stderr output")?;
        if let Some(record) = words.strip_prefix("Found source:") {
            sources.push(source(record.trim_start())?);
        } else if let Some(summary) = words.strip_prefix("Build finished in ") {
            if messages(summary) != Some(findings) {
                return Err("mypy’s build summary disagrees with its findings".into());
            }
            finished = true;
        } else if !progress(words) {
            return Err("an unknown mypy progress record".into());
        }
    }
    if !sources.is_empty() && !finished {
        return Err("mypy’s source inventory has no final build summary".into());
    }
    Ok(sources)
}

fn progress(words: &str) -> bool {
    let sccs = words
        .strip_prefix("Found ")
        .and_then(|summary| summary.split_once(" SCCs; largest has "));
    sccs.is_some_and(|(count, largest)| {
        count.parse::<usize>().is_ok()
            && largest
                .strip_suffix(" nodes")
                .is_some_and(|n| n.parse::<usize>().is_ok())
    }) || PROGRESS.iter().any(|p| words.starts_with(p))
}

fn messages(summary: &str) -> Option<usize> {
    let (seconds, rest) = summary.split_once(" seconds with ")?;
    if !seconds.parse::<f64>().ok()?.is_finite() {
        return None;
    }
    let (modules, rest) = rest.split_once(" modules, and ")?;
    modules.parse::<usize>().ok()?;
    rest.strip_suffix(" errors")?.parse().ok()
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
