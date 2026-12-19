//! What Rust's own test harness says about the one case it ran.

use super::pretty;
use fastgate_run::case::Reported;

/// The outcome of the case `name`, from the one line libtest writes to its log file.
pub(super) fn witness(
    name: &str,
    record: &[u8],
    exit: Option<i32>,
) -> Result<Reported, &'static str> {
    if record.is_empty() {
        return Err("libtest did not write the --logfile verdict witness");
    }
    let text = std::str::from_utf8(record).map_err(|_| "libtest's outcome was not UTF-8")?;
    if !text.ends_with('\n') {
        return Err("libtest did not complete an outcome record");
    }
    // A should-panic case that did not panic as it should has its reason, of one line or several,
    // between the status and its name.
    let reasoned = text
        .strip_prefix("failed: ")
        .and_then(|rest| rest.trim_end_matches('\n').strip_suffix(name))
        .is_some_and(|reason| reason.ends_with(' '));
    if reasoned && exit == Some(101) {
        return Ok(Reported::Failed);
    }
    let mut rows = text.lines();
    let (status, case) = rows
        .next()
        .and_then(|line| line.split_once(' '))
        .ok_or("libtest did not report the requested case")?;
    if case != name || rows.next().is_some() {
        return Err("libtest did not report exactly the requested case");
    }
    match (status, exit) {
        ("ok", Some(0)) => Ok(Reported::Passed),
        ("failed", Some(101)) => Ok(Reported::Failed),
        _ => Err("libtest's exit and outcome did not agree"),
    }
}

/// The case's own time, from the summary libtest prints. A harness the case starts may print its
/// own summary on the same inherited stdout. The case's own summary is among them and covers every
/// harness it waited for, so the longest is a bound of the case's time, never shorter than it; the
/// caller clamps it to the wall time. A summary that does not read as one case's outcome gives no
/// time, and the case is held to its wall time.
pub(super) fn case_summary(stdout: &str, reported: Reported) -> Option<pretty::Summary> {
    let one_case = |summary: &pretty::Summary| {
        summary.ignored == 0
            && summary.measured == 0
            && matches!(
                (reported, summary.passed, summary.failed),
                (Reported::Passed, 1, 0) | (Reported::Failed, 0, 1)
            )
    };
    let mut longest: Option<pretty::Summary> = None;
    for line in stdout
        .lines()
        .filter(|line| line.starts_with("test result: "))
    {
        let summary = pretty::summary(line).ok()??;
        if !one_case(&summary) {
            return None;
        }
        if longest
            .as_ref()
            .is_none_or(|kept| summary.elapsed_upper > kept.elapsed_upper)
        {
            longest = Some(summary);
        }
    }
    longest
}
