//! Ruff's pinned verbose protocol reports each file it checks and the total it completed.

pub(super) fn read(stderr: &str) -> Result<Vec<String>, String> {
    let mut sources = Vec::new();
    let mut count = None;
    for line in stderr.lines().filter(|line| !line.is_empty()) {
        let (target, message) = debug(line).ok_or("unexpected Ruff stderr output")?;
        match (target, message) {
            ("ruff::diagnostics", message)
                if message.starts_with("Checking: ") && count.is_none() =>
            {
                let path = &message["Checking: ".len()..];
                if path.is_empty() {
                    return Err("invalid Ruff check path".into());
                }
                sources.push(path.to_owned());
            }
            ("ruff::commands::check", message) if count.is_none() => {
                if let Some(time) = message.strip_prefix("Identified files to lint in: ") {
                    if !duration(time) {
                        return Err("invalid Ruff discovery time".into());
                    }
                } else {
                    count = Some(summary(message).ok_or("invalid Ruff check summary")?);
                }
            }
            (target, message) if progress(target, message) => {}
            _ => return Err("unrecognized Ruff progress record".into()),
        }
    }
    if count != Some(sources.len()) && !stderr.is_empty() {
        return Err("Ruff's check count disagrees with its file records".into());
    }
    Ok(sources)
}

fn debug(line: &str) -> Option<(&str, &str)> {
    let (header, message) = line.split_once("][DEBUG] ")?;
    let (date, rest) = header.strip_prefix('[')?.split_once("][")?;
    let (time, target) = rest.split_once("][")?;
    if date.len() != 10
        || time.len() != 8
        || !date.bytes().all(|b| b.is_ascii_digit() || b == b'-')
        || !time.bytes().all(|b| b.is_ascii_digit() || b == b':')
    {
        return None;
    }
    Some((target, message))
}

fn summary(message: &str) -> Option<usize> {
    let (count, time) = message
        .strip_prefix("Checked ")?
        .split_once(" files in: ")?;
    duration(time).then(|| count.parse().ok()).flatten()
}

fn duration(value: &str) -> bool {
    ["ns", "µs", "ms", "s"].into_iter().any(|unit| {
        value
            .strip_suffix(unit)
            .and_then(|n| n.parse::<f64>().ok())
            .is_some_and(|n| n.is_finite() && n >= 0.0)
    })
}

fn progress(target: &str, message: &str) -> bool {
    if target == "ruff_workspace::pyproject" {
        return message
            .strip_prefix("Detected minimum supported `requires-python` version: ")
            .is_some_and(crate::tool::is_version)
            || message.starts_with("No `target-version` found in `");
    }
    let prefixes: &[&str] = match target {
        "ruff::resolve" => &["Using configuration file", "Using defaults"],
        "ignore::gitignore" => &["opened gitignore file: "],
        "ignore::walk" => &["ignoring "],
        "ruff_workspace::resolver" => {
            &["Included path via ", "Excluded path via ", "Ignoring path"]
        }
        _ => &[],
    };
    prefixes.iter().any(|prefix| message.starts_with(prefix))
}
