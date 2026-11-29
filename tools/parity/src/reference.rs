//! Capture a native reference command under a bounded deadline and require its exact exit.

use fast_gate_lint::{ProcessFailure, parse::Output, run_command};
use std::process::Command;
use std::time::Duration;

const DEADLINE: Duration = Duration::from_secs(120);

pub fn run(command: &mut Command, label: &str, expected: i32) -> Result<Output, String> {
    let output = run_command(command, DEADLINE).map_err(|error| {
        let reason = match error {
            ProcessFailure::Start(_) => "could not start",
            ProcessFailure::Timeout(_) => "passed its deadline",
            ProcessFailure::Incomplete(_) => "did not return bounded, complete output",
        };
        format!("{label} {reason}")
    })?;
    if output.code != Some(expected) {
        return Err(format!(
            "{label} exited {:?}; expected {expected}",
            output.code
        ));
    }
    Ok(output)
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
