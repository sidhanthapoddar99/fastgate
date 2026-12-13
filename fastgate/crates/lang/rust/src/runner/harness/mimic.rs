//! The log file of a `libtest-mimic` harness, which `datatest-stable` and others build on. It takes
//! libtest's arguments, but it writes its whole report to the log file and prints none of it.

use super::pretty::{self, Summary};
use fastgate_run::case::Reported;

/// The report in `record`, or `None` when another harness wrote it.
pub(super) fn report(record: &[u8]) -> Option<Result<&str, &'static str>> {
    record
        .starts_with(b"\nrunning ")
        .then(|| std::str::from_utf8(record).map_err(|_| "the harness's report was not UTF-8"))
}

/// What became of the case `name`. The harness writes each part as it goes, so a process that
/// ended early leaves a report without its last line, which proves nothing.
pub(super) fn outcome(
    name: &str,
    report: &str,
    exit: Option<i32>,
) -> Result<(Reported, Summary), &'static str> {
    let rest = report
        .strip_prefix("\nrunning 1 test\ntest ")
        .ok_or("the harness did not run exactly the requested case")?;
    let rest = rest
        .strip_prefix(name)
        .and_then(|rest| rest.trim_start_matches(' ').strip_prefix("... "))
        .ok_or("the harness did not report the requested case")?;
    let (status, rest) = rest
        .split_once('\n')
        .ok_or("the harness did not complete its report")?;
    let (between, last) = rest
        .strip_suffix("\n\n")
        .and_then(|rest| rest.rsplit_once('\n'))
        .ok_or("the harness did not complete its report")?;
    let summary = pretty::summary(last)?.ok_or("the harness did not complete its report")?;
    if summary.ignored != 0 || summary.measured != 0 {
        return Err("the harness did not run the requested case as a test");
    }
    match (status, summary.passed, summary.failed, exit) {
        ("ok", 1, 0, Some(0)) if between.is_empty() => Ok((Reported::Passed, summary)),
        ("FAILED", 0, 1, Some(101)) => Ok((Reported::Failed, summary)),
        _ => Err("the harness's exit and report did not agree"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    const PASSED: &str = "\nrunning 1 test\ntest a::cases/one.md ... ok\n\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 8 filtered out; finished in 0.03s\n\n";
    const FAILED: &str = "\nrunning 1 test\ntest [kind] a ... FAILED\n\nfailures:\n\n---- a ----\ntest result: ok. 1 passed\n\n\nfailures:\n    a\n\ntest result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 8 filtered out; finished in 0.03s\n\n";

    #[test]
    fn a_whole_report_gives_the_outcome_and_the_time() {
        let (reported, summary) = outcome("a::cases/one.md", PASSED, Some(0)).unwrap();
        assert_eq!(reported, Reported::Passed);
        assert_eq!(summary.elapsed, Duration::from_millis(30));
        let failed = outcome("[kind] a", FAILED, Some(101)).unwrap();
        assert_eq!(failed.0, Reported::Failed);
    }

    #[test]
    fn a_report_that_is_cut_short_never_passes() {
        for end in 0..PASSED.len() {
            let cut = outcome("a::cases/one.md", &PASSED[..end], Some(0));
            assert!(cut.is_err(), "{:?}", &PASSED[..end]);
        }
    }

    #[test]
    fn another_case_count_or_exit_never_passes() {
        let name = "a::cases/one.md";
        assert!(outcome("a::cases/one", PASSED, Some(0)).is_err());
        assert!(outcome("cases/one.md", PASSED, Some(0)).is_err());
        assert!(outcome(name, PASSED, Some(101)).is_err());
        assert!(outcome(name, PASSED, None).is_err());
        assert!(outcome("[kind] a", FAILED, Some(0)).is_err());
        for (was, is) in [
            ("running 1 test", "running 0 tests"),
            ("running 1 test", "running 2 tests"),
            ("... ok", "... ignored"),
            ("1 passed", "2 passed"),
            ("0 ignored", "1 ignored"),
            ("\n\ntest result", "\ntest b ... ok\n\ntest result"),
        ] {
            let other = PASSED.replacen(was, is, 1);
            assert!(outcome(name, &other, Some(0)).is_err(), "{other}");
        }
    }

    #[test]
    fn only_a_report_is_read_as_one() {
        assert_eq!(report(PASSED.as_bytes()), Some(Ok(PASSED)));
        assert_eq!(report(b"ok running 1 test\n"), None);
        assert_eq!(report(b""), None);
        assert!(report(b"\nrunning \xff").unwrap().is_err());
    }
}
