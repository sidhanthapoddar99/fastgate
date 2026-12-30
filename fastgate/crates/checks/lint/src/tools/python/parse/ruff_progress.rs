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
            (_, Record::Note) => Ok(self),
            (Self::Completed(_), _) => Err("unexpected Ruff output after its check summary"),
            (Self::Checking, Record::Summary(count)) => Ok(Self::Completed(count)),
            (Self::Checking, Record::File(_)) => Ok(Self::Checking),
        }
    }
}

pub(super) fn read(stderr: &str) -> Result<Vec<String>, String> {
    let mut sources = Vec::new();
    let mut phase = Phase::Checking;
    for line in stderr.lines().filter(|line| !line.is_empty()) {
        let invalid = |why| crate::parse::bad_line(why, line);
        let row = record(line).map_err(invalid)?;
        phase = phase.advance(row).map_err(invalid)?;
        if let Record::File(path) = row {
            sources.push(path.to_owned());
        }
    }
    if !stderr.is_empty() && phase != Phase::Completed(sources.len()) {
        return Err("Ruff's check count disagrees with its file records".into());
    }
    Ok(sources)
}

/// Two records are evidence: the file Ruff checks, and how many it checked. A record with other words
/// for either leaves the two without a match, so `read` refuses it. Every other line is Ruff's own
/// matter, a warning too: its words change with a release, and a project's rules and settings decide
/// which ones it writes.
fn record(line: &str) -> Result<Record<'_>, &'static str> {
    let Some((target, message)) = debug(line) else {
        return Ok(Record::Note);
    };
    let file = message.strip_prefix("Checking: ");
    match target {
        "ruff::diagnostics" if let Some(path) = file => path_value(path)
            .then_some(Record::File(path))
            .ok_or("invalid Ruff check record"),
        "ruff::commands::check" if message.starts_with("Checked ") => summary(message)
            .map(Record::Summary)
            .ok_or("invalid Ruff check summary"),
        _ => Ok(Record::Note),
    }
}

fn debug(line: &str) -> Option<(&str, &str)> {
    let (header, message) = line.split_once("][DEBUG] ")?;
    let (date, rest) = header.strip_prefix('[')?.split_once("][")?;
    let (time, target) = rest.split_once("][")?;
    (shaped(date, "0000-00-00") && shaped(time, "00:00:00")).then_some((target, message))
}

/// Whether `text` holds a digit at each `0` of `shape` and the same separators elsewhere.
fn shaped(text: &str, shape: &str) -> bool {
    text.len() == shape.len()
        && text.bytes().zip(shape.bytes()).all(|(byte, at)| match at {
            b'0' => byte.is_ascii_digit(),
            separator => byte == separator,
        })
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

fn path_value(value: &str) -> bool {
    !value.is_empty() && value.len() <= 4096 && !value.chars().any(char::is_control)
}

#[cfg(test)]
mod tests {
    use super::{Phase, Record};

    #[test]
    fn a_ruff_check_summary_ends_the_progress_stream() {
        for record in [Record::File("a.py"), Record::Summary(1)] {
            let next = match record {
                Record::Summary(count) => Phase::Completed(count),
                _ => Phase::Checking,
            };
            assert_eq!(Phase::Checking.advance(record), Ok(next));
            assert!(Phase::Completed(1).advance(record).is_err());
        }
        for phase in [Phase::Checking, Phase::Completed(1)] {
            assert_eq!(phase.advance(Record::Note), Ok(phase));
        }
    }
}
