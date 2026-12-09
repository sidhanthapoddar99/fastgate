//! The start and close records in stable libtest's pretty output.

use std::time::Duration;

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Summary {
    pub passed: usize,
    pub failed: usize,
    pub ignored: usize,
    pub measured: usize,
    pub filtered_out: usize,
    pub elapsed: Duration,
    pub elapsed_upper: Duration,
}

pub(super) fn suite_size(line: &str) -> Result<Option<usize>, &'static str> {
    let Some(count) = line.strip_prefix("running ").and_then(|text| {
        text.strip_suffix(" tests")
            .or_else(|| text.strip_suffix(" test"))
    }) else {
        return Ok(None);
    };
    count
        .parse()
        .map(Some)
        .map_err(|_| "invalid libtest suite size")
}

pub(super) fn summary(line: &str) -> Result<Option<Summary>, &'static str> {
    let Some(line) = line.strip_prefix("test result: ") else {
        return Ok(None);
    };
    parse_summary(line)
        .map(Some)
        .ok_or("invalid libtest suite summary")
}

fn parse_summary(line: &str) -> Option<Summary> {
    let (verdict, counts) = line.split_once(". ")?;
    let mut fields = counts.split("; ");
    let passed = count(fields.next()?, " passed")?;
    let failed = count(fields.next()?, " failed")?;
    let ignored = count(fields.next()?, " ignored")?;
    let measured = count(fields.next()?, " measured")?;
    let filtered_out = count(fields.next()?, " filtered out")?;
    let time = fields
        .next()?
        .strip_prefix("finished in ")?
        .strip_suffix('s')?;
    if fields.next().is_some() || verdict != if failed == 0 { "ok" } else { "FAILED" } {
        return None;
    }
    let (elapsed, elapsed_upper) = parse_elapsed(time)?;
    Some(Summary {
        passed,
        failed,
        ignored,
        measured,
        filtered_out,
        elapsed,
        elapsed_upper,
    })
}

fn count(field: &str, suffix: &str) -> Option<usize> {
    field.strip_suffix(suffix)?.parse().ok()
}

fn parse_elapsed(value: &str) -> Option<(Duration, Duration)> {
    let (secs, fraction) = value.split_once('.').unwrap_or((value, ""));
    if !secs.bytes().all(|digit| digit.is_ascii_digit())
        || !fraction.bytes().all(|digit| digit.is_ascii_digit())
        || (fraction.is_empty() && value.contains('.'))
        || fraction.len() > 9
    {
        return None;
    }
    let secs = secs.parse().ok()?;
    let precision = 10_u32.pow(9 - u32::try_from(fraction.len()).ok()?);
    let nanos = if fraction.is_empty() {
        0
    } else {
        fraction.parse::<u32>().ok()? * precision
    };
    let elapsed = Duration::new(secs, nanos);
    // Add one display unit for rounding or truncation. Neither is an individual test time.
    let upper = elapsed.checked_add(Duration::from_nanos(u64::from(precision)))?;
    Some((elapsed, upper))
}
