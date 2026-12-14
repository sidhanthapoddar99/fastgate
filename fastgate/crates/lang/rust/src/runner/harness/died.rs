//! A case whose process ended before its harness gave an outcome.

use fastgate_base::process::ending::{crash, signal_name};
use fastgate_run::process::Ended;

/// Why the case `name` failed, when it had begun and its process then ended by its own doing.
/// `None` when something else may have ended the process, such as a machine out of memory.
pub(super) fn itself(name: &str, stdout: &str, record: &[u8], ended: &Ended) -> Option<String> {
    let record = String::from_utf8_lossy(record);
    if !begun(name, stdout) && !begun(name, &record) {
        return None;
    }
    if let Some(crash) = crash(ended.exit, ended.signal) {
        return Some(format!("the test crashed: its process ended with {crash}"));
    }
    let unfinished =
        record.is_empty() || (begun(name, &record) && !record.contains("\ntest result: "));
    // Windows gives a process that another one ends this code too.
    let outside = cfg!(windows) && ended.exit == Some(1);
    let code = ended
        .exit
        .filter(|code| *code != 0 && unfinished && !outside)?;
    Some(format!(
        "the test's process exited {code} before the test ended"
    ))
}

/// What to say beside a missing outcome about the signal that ended the process.
pub(super) fn by(ended: &Ended) -> String {
    let named = |signal| format!(", and {} ended its process", signal_name(signal));
    ended.signal.map_or(String::new(), named)
}

/// A harness that runs one case names it before it starts it.
fn begun(name: &str, text: &str) -> bool {
    text.lines().any(|line| {
        let rest = line
            .strip_prefix("test ")
            .and_then(|line| line.strip_prefix(name));
        rest.is_some_and(|rest| {
            rest.trim_start().starts_with("... ") || rest.starts_with(" - should panic ... ")
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    const BEGUN: &str = "\nrunning 1 test\ntest a::dies ... ";

    fn ended(exit: Option<i32>, signal: Option<i32>) -> Ended {
        Ended {
            exit,
            signal,
            killed: false,
            wall: Duration::ZERO,
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_crash_is_the_tests_only_once_the_test_had_begun() {
        let abort = ended(None, Some(6));
        let why = itself("a::dies", BEGUN, b"", &abort).expect("a failure");
        assert!(why.contains("SIGABRT"), "{why}");
        assert!(itself("a::dies", "", BEGUN.as_bytes(), &abort).is_some());
        let panics = "test a::dies - should panic ... ";
        assert!(itself("a::dies", panics, b"", &abort).is_some());
        assert_eq!(itself("a::dies", "\nrunning 1 test\n", b"", &abort), None);
        assert_eq!(itself("a::die", BEGUN, b"", &abort), None);
        // A crash after the last line of the harness, such as in a library's own cleanup.
        assert!(itself("a::dies", BEGUN, b"ok a::dies\n", &abort).is_some());
    }

    #[test]
    fn an_end_from_outside_is_no_result() {
        let killed = ended(None, Some(9));
        assert_eq!(itself("a::dies", BEGUN, b"", &killed), None);
        assert_eq!(itself("a::dies", BEGUN, b"", &ended(Some(0), None)), None);
    }

    #[test]
    fn an_exit_counts_only_without_an_outcome() {
        let exited = ended(Some(3), None);
        assert!(itself("a::dies", BEGUN, b"", &exited).is_some());
        assert_eq!(itself("a::dies", BEGUN, b"ok a::dies\n", &exited), None);
    }
}
