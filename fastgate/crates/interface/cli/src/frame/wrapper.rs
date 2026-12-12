//! The frame's rules for a wrapper, a command that runs a program for its caller, such as
//! `wrap-db`: the program's stdout, stderr and exit status are the caller's, so the wrapper refuses
//! `--json`, writes its own text to stderr, and is the only command that may pass a child's status on.

use super::emit::Printed;
use super::spec::{Failure, Outcome};
use fastgate_diag::{Diagnostic, codes::cli as code};

/// The usage error for `--json` on a wrapper.
pub(super) fn refuse_json(command: &str) -> Diagnostic {
    Diagnostic::error(&code::USAGE, format!("`fastgate {command}` takes no --json"))
        .note("it runs a program for its caller, so its stdout belongs to that program and cannot hold a document; its exit status is the program's own")
        .next(format!("fastgate {command} --help"))
}

/// A command that is not a wrapper and returns a child's status is a bug: its exit would leave the
/// 0, 1, 2, 3 contract and its document would break the envelope. It becomes an internal error.
pub(super) fn only_a_wrapper_passes_a_child_on(
    wrapper: bool,
    command: &str,
    result: Result<Outcome, Failure>,
) -> Result<Outcome, Failure> {
    match result {
        Ok(outcome) if !wrapper && outcome.is_child() => Err(Diagnostic::error(
            &code::INTERNAL,
            format!("`{command}` passed on a child's exit status, which only a wrapper may"),
        )
        .into()),
        other => other,
    }
}

/// The wrapper's own text, and its `next` lines, go to stderr, after its diagnostics are rendered.
pub(super) fn to_stderr(mut printed: Printed) -> Printed {
    let out = std::mem::take(&mut printed.stdout);
    printed.stderr = out + &printed.stderr;
    printed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::spec::Exit;

    #[test]
    fn a_command_that_is_not_a_wrapper_cannot_pass_a_child_status_on() {
        let child = || Ok(Outcome::new().exit(Exit::Child(101)));
        let refused =
            only_a_wrapper_passes_a_child_on(false, "check", child()).expect_err("refused");
        assert_eq!(refused.exit_code(), 3);
        let kept = only_a_wrapper_passes_a_child_on(true, "wrap-db", child()).expect("kept");
        assert_eq!(kept.exit_code(false), 101);
    }

    #[test]
    fn only_the_wrappers_are_marked_and_each_says_its_exit_is_the_childs() {
        let wrappers: Vec<&str> = crate::commands::ALL
            .iter()
            .flat_map(|s| s.docs.iter())
            .filter(|d| d.wrapper)
            .map(|d| d.path)
            .collect();
        assert_eq!(wrappers, ["db session", "wrap-db"]);
        for d in crate::commands::ALL
            .iter()
            .flat_map(|s| s.docs.iter())
            .filter(|d| d.wrapper)
        {
            assert!(
                d.exit_codes
                    .iter()
                    .any(|(_, m)| m.contains("the program's own")),
                "{}",
                d.path
            );
        }
    }

    #[test]
    fn a_wrapper_writes_nothing_on_stdout() {
        let printed = to_stderr(Printed {
            stdout: "summary\n".into(),
            stderr: "warning\n".into(),
            exit: 0,
            run_document: None,
            signal: None,
        });
        assert_eq!(
            (printed.stdout.as_str(), printed.stderr.as_str()),
            ("", "summary\nwarning\n")
        );
    }
}
