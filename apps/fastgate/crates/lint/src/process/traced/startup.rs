//! Pinned strace diagnostics that can corroborate a private trace's startup outcome.

use fastgate_observe::{NarrowStart, TRACER};
use fastgate_process::process::capture::Output;

pub(super) enum Failure {
    Fallback(String),
    Missing(String),
}

impl Failure {
    pub(super) fn from_output(output: &Output, start: NarrowStart, sink: &str) -> Option<Self> {
        if output.code != Some(1) || !output.stdout.is_empty() {
            return None;
        }
        let mut diagnostics = output
            .stderr
            .lines()
            .filter_map(|line| line.strip_prefix(TRACER)?.strip_prefix(": "));
        match start {
            NarrowStart::FailedExec => diagnostics.next().map(|why| Self::Fallback(reason(why))),
            NarrowStart::Empty => diagnostics.find_map(|line| before_tracing(line, sink)),
            NarrowStart::Unproven => None,
        }
    }
}

/// The pinned tracer emits these messages and exits before it starts the payload. A partial or
/// nonempty trace never accepts a startup diagnostic as evidence that the program did not run.
fn before_tracing(line: &str, sink: &str) -> Option<Failure> {
    if line.starts_with("Cannot find executable ") {
        return Some(Failure::Missing(reason(line)));
    }
    let sink_failed = line
        .strip_prefix("Can't fopen '")
        .and_then(|rest| rest.split_once("': "))
        .is_some_and(|(path, error)| path == sink && !error.is_empty());
    (sink_failed || line == "PTRACE_O_EXITKILL is not supported by the kernel")
        .then(|| Failure::Fallback(reason(line)))
}

fn reason(line: &str) -> String {
    format!("the tracer could not start the program: {line}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_expected_private_sink_can_corroborate_its_startup_refusal() {
        let sink = "/proc/1234/fd/9";
        let output = Output {
            code: Some(1),
            stdout: String::new(),
            stderr: format!("{TRACER}: Can't fopen '{sink}': Permission denied\n"),
        };
        assert!(matches!(
            Failure::from_output(&output, NarrowStart::Empty, sink),
            Some(Failure::Fallback(_))
        ));
        assert!(Failure::from_output(&output, NarrowStart::Empty, "/proc/1234/fd/8").is_none());
        assert!(Failure::from_output(&output, NarrowStart::Unproven, sink).is_none());
    }
}
