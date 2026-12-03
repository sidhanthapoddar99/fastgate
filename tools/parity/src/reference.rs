//! Capture a native reference command under a bounded deadline and require its exact exit.

use crate::runtime::capture_session;
use fastgate_process::process::capture::{Failed, MAX_OUTPUT, Output};
use std::process::Command;
use std::time::Duration;

const DEADLINE: Duration = Duration::from_secs(120);

pub fn run(command: &mut Command, label: &str, expected: i32) -> Result<Output, String> {
    let output = capture(command, label)?;
    if output.code != Some(expected) {
        return Err(format!(
            "{label} exited {:?}; expected {expected}",
            output.code
        ));
    }
    Ok(output)
}

pub fn capture(command: &mut Command, label: &str) -> Result<Output, String> {
    capture_session()
        .and_then(|session| session.run(command, false, Vec::new(), DEADLINE, MAX_OUTPUT))
        .map_err(|error| {
            let reason = match error {
                Failed::Start(_) | Failed::Refused(_) => "could not start",
                Failed::Timeout(_) => "passed its deadline",
                Failed::Incomplete(_) => "did not return bounded, complete output",
            };
            format!("{label} {reason}")
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_expected_native_exit_counts_and_errors_hide_the_streams() {
        for script in [
            "echo private-token; exit 7",
            "echo private-token >&2; kill -9 $$",
        ] {
            let error = run(
                Command::new("sh").args(["-c", script]),
                "reference report",
                1,
            )
            .expect_err("unusable native exit");
            assert!(error.contains("expected 1"));
            assert!(!error.contains("private-token"));
        }
        let output = run(
            Command::new("sh").args(["-c", "echo known; exit 1"]),
            "report",
            1,
        )
        .expect("findings exit");
        assert_eq!(output.stdout, "known\n");
    }

    #[test]
    fn a_reference_with_unbounded_output_is_unusable() {
        let error = run(
            Command::new("sh").args(["-c", "head -c 80000000 /dev/zero; exit 0"]),
            "reference",
            0,
        )
        .expect_err("truncated output");
        assert!(error.contains("bounded, complete output"));
    }
}
