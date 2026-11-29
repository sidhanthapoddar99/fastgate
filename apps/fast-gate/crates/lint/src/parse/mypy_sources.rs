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
    "Found ",
    "Scheduling SCC ",
    "Build finished in ",
    "Bailing due to ",
    "Silencing ",
    "Skipping ",
    "Processing ",
];

pub(super) fn read(stderr: &str) -> Result<Vec<String>, String> {
    let mut sources = Vec::new();
    for line in stderr.lines().filter(|line| !line.is_empty()) {
        let words = line
            .strip_prefix("LOG:  ")
            .ok_or("unexpected mypy stderr output")?;
        if let Some(record) = words.strip_prefix("Found source:") {
            sources.push(source(record.trim_start())?);
        } else if !PROGRESS.iter().any(|p| words.starts_with(p)) {
            return Err("an unknown mypy progress record".into());
        }
    }
    Ok(sources)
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
