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
            .filter(|path| path_value(path))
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
    (valid_date(date) && valid_time(time)).then_some((target, message))
}

fn valid_date(date: &str) -> bool {
    let fields: Vec<_> = date.split('-').collect();
    let [year, month, day] = fields.as_slice() else {
        return false;
    };
    let (Some(year), Some(month), Some(day)) = (digits(year, 4), digits(month, 2), digits(day, 2))
    else {
        return false;
    };
    let leap = year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
    let limit = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return false,
    };
    year > 0 && (1..=limit).contains(&day)
}

fn valid_time(time: &str) -> bool {
    let fields: Vec<_> = time.split(':').collect();
    let [hour, minute, second] = fields.as_slice() else {
        return false;
    };
    digits(hour, 2).is_some_and(|n| n < 24)
        && digits(minute, 2).is_some_and(|n| n < 60)
        && digits(second, 2).is_some_and(|n| n < 60)
}

fn digits(text: &str, width: usize) -> Option<u32> {
    (text.len() == width && text.bytes().all(|byte| byte.is_ascii_digit()))
        .then(|| text.parse().ok())
        .flatten()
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
    match target {
        "ruff::resolve" => resolve_note(message),
        "ruff_workspace::pyproject" => config_note(message),
        "ruff_workspace::resolver" => walker_note(message),
        "ignore::gitignore" => message
            .strip_prefix("opened gitignore file: ")
            .is_some_and(path_value),
        "ignore::walk" => ignore_note(message).is_some(),
        _ => false,
    }
}

fn resolve_note(message: &str) -> bool {
    matches!(
        message,
        "Using Ruff default settings" | "Isolated mode, not reading any pyproject.toml"
    ) || [
        "Using configuration file (via parent) at: ",
        "Using configuration file (via cwd) at: ",
        "Using user-specified configuration file at: ",
    ]
    .iter()
    .any(|prefix| message.strip_prefix(prefix).is_some_and(path_value))
        || message
            .strip_prefix(
                "Derived `target-version` from found `requires-python`: PythonVersion { major: ",
            )
            .and_then(|rest| rest.strip_suffix(" }"))
            .and_then(|rest| rest.split_once(", minor: "))
            .is_some_and(|(major, minor)| {
                major.parse::<u8>().is_ok() && minor.parse::<u8>().is_ok()
            })
}

fn config_note(message: &str) -> bool {
    message
        .strip_prefix("Detected minimum supported `requires-python` version: ")
        .and_then(|v| v.split_once('.'))
        .is_some_and(|(major, minor)| major.parse::<u32>().is_ok() && minor.parse::<u32>().is_ok())
        || message
            .strip_prefix("No `target-version` found in `")
            .and_then(|path| path.strip_suffix('`'))
            .is_some_and(path_value)
}

fn walker_note(message: &str) -> bool {
    [
        "Included path via `include`: ",
        "Included path via `extend-include`: ",
        "Ignored path via `exclude`: ",
        "Ignored path via `extend-exclude`: ",
        "Ignored path due to error in parsing: ",
    ]
    .iter()
    .any(|prefix| {
        message
            .strip_prefix(prefix)
            .and_then(quoted)
            .is_some_and(|(path, rest)| path_value(&path) && rest.is_empty())
    })
}

fn ignore_note(message: &str) -> Option<()> {
    if let Some(size) = message
        .strip_prefix("ignoring ")
        .and_then(|rest| rest.strip_suffix(" bytes"))
        && let Some((path, bytes)) = size.rsplit_once(": ")
        && path_value(path)
        && bytes.bytes().all(|b| b.is_ascii_digit())
        && bytes.parse::<u64>().is_ok()
    {
        return Some(());
    }
    let (path, reason, whitelist) = if let Some(rest) = message.strip_prefix("ignoring ") {
        let (path, reason) = rest.rsplit_once(": Ignore(IgnoreMatch(")?;
        (path, reason, "false")
    } else {
        let rest = message.strip_prefix("whitelisting ")?;
        let (path, reason) = rest.rsplit_once(": Whitelist(IgnoreMatch(")?;
        (path, reason, "true")
    };
    let reason = reason.strip_suffix("))")?;
    if !path_value(path) {
        return None;
    }
    if reason == "Hidden" && whitelist == "false" {
        return Some(());
    }
    gitignore_note(reason, whitelist)
}

fn gitignore_note(reason: &str, expected_whitelist: &str) -> Option<()> {
    let from = reason.strip_prefix("Gitignore(Glob { from: ")?;
    let rest = if let Some(rest) = from.strip_prefix("None") {
        rest
    } else {
        let (path, rest) = quoted(from.strip_prefix("Some(")?)?;
        if !path_value(&path) {
            return None;
        }
        rest.strip_prefix(')')?
    };
    let (_, rest) = quoted(rest.strip_prefix(", original: ")?)?;
    let (_, rest) = quoted(rest.strip_prefix(", actual: ")?)?;
    let (whitelist, directory) = rest
        .strip_prefix(", is_whitelist: ")?
        .strip_suffix(" })")?
        .split_once(", is_only_dir: ")?;
    (whitelist == expected_whitelist && matches!(directory, "true" | "false")).then_some(())
}

fn quoted(value: &str) -> Option<(String, &str)> {
    if !value.starts_with('"') {
        return None;
    }
    let mut json = serde_json::Deserializer::from_str(value).into_iter::<String>();
    let path = json.next()?.ok()?;
    Some((path, &value[json.byte_offset()..]))
}

fn path_value(value: &str) -> bool {
    !value.is_empty() && value.len() <= 4096 && !value.chars().any(char::is_control)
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
