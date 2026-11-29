//! Ruff's pinned verbose protocol reports each file it checks and the total it completed.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Checking,
    Completed(usize),
}

#[derive(Clone, Copy)]
enum Record<'a> {
    Note,
    File(&'a str),
    Summary(usize),
}

impl Phase {
    fn advance(self, record: Record<'_>) -> Result<Self, &'static str> {
        match (self, record) {
            (Self::Completed(_), _) => Err("unexpected Ruff output after its check summary"),
            (Self::Checking, Record::Summary(count)) => Ok(Self::Completed(count)),
            (Self::Checking, _) => Ok(Self::Checking),
        }
    }
}

pub(super) fn read(stderr: &str) -> Result<Vec<String>, String> {
    let mut sources = Vec::new();
    let mut phase = Phase::Checking;
    for line in stderr.lines().filter(|line| !line.is_empty()) {
        let row = record(line)?;
        phase = phase.advance(row)?;
        if let Record::File(path) = row {
            sources.push(path.to_owned());
        }
    }
    if !stderr.is_empty() && phase != Phase::Completed(sources.len()) {
        return Err("Ruff's check count disagrees with its file records".into());
    }
    Ok(sources)
}

fn record(line: &str) -> Result<Record<'_>, &'static str> {
    let (target, message) = debug(line).ok_or("unexpected Ruff stderr output")?;
    match target {
        "ruff::diagnostics" => message
            .strip_prefix("Checking: ")
            .filter(|path| !path.is_empty())
            .map(Record::File)
            .ok_or("invalid Ruff check record"),
        "ruff::commands::check" => {
            if let Some(time) = message.strip_prefix("Identified files to lint in: ") {
                return duration(time)
                    .then_some(Record::Note)
                    .ok_or("invalid Ruff discovery time");
            }
            summary(message)
                .map(Record::Summary)
                .ok_or("invalid Ruff check summary")
        }
        _ if progress(target, message) => Ok(Record::Note),
        _ => Err("unrecognized Ruff progress record"),
    }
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

#[cfg(test)]
mod tests {
    use super::{Phase, Record};

    #[test]
    fn a_ruff_check_summary_ends_the_progress_stream() {
        for record in [Record::Note, Record::File("a.py"), Record::Summary(1)] {
            let next = match record {
                Record::Summary(count) => Phase::Completed(count),
                _ => Phase::Checking,
            };
            assert_eq!(Phase::Checking.advance(record), Ok(next));
            assert!(Phase::Completed(1).advance(record).is_err());
        }
    }
}
