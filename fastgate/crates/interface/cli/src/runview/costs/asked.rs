//! How a command was asked for and what held it up, as its record keeps them.

use super::rows;
use fastgate_run::process::redact::Redactor;
use serde_json::Value;
use std::ffi::OsString;

/// This process's own arguments to `command`, without the secrets `redactor` knows. `None` when
/// they cannot be told apart or are no text, because half a command line is another command.
pub(crate) fn own_args(command: &str, redactor: Redactor) -> Option<Vec<String>> {
    let given = crate::frame::strip_trace_args(crate::commands::gate::replay_args());
    after(crate::frame::folder::typed(given), command, redactor)
}

fn after(
    given: impl IntoIterator<Item = OsString>,
    command: &str,
    redactor: Redactor,
) -> Option<Vec<String>> {
    let mut args = given
        .into_iter()
        .map(|arg| arg.into_string().ok())
        .collect::<Option<Vec<String>>>()?;
    // A flag before the command's name means the same after it.
    let name = args.iter().position(|arg| !arg.starts_with('-'))?;
    if args.remove(name) != command {
        return None;
    }
    let redactor = redactor.with_arguments(&args);
    Some(args.iter().map(|arg| redactor.apply(arg)).collect())
}

/// What held the command in the queue when it last looked, for the ticket that waited longest: in
/// words, and as the queue names it.
pub(super) fn wait(doc: &Value) -> (Option<String>, Option<String>) {
    let longest = doc["admission_waits"].as_object().and_then(|tickets| {
        tickets
            .values()
            .map(|ticket| &ticket["last"])
            .max_by_key(|last| last["elapsed_ms"].as_u64())
    });
    let text = |value: &Value| value.as_str().map(str::to_owned);
    longest.map_or((None, None), |last| {
        (text(&last["detail"]), text(&last["reason"]["kind"]))
    })
}

/// That files or the compiler changed while the tests ran, in one sentence without the advice.
pub(super) fn edited(doc: &Value, tests: &Value) -> Option<String> {
    let code = fastgate_diag::codes::run::SHARED_BUILD_CHANGED.id;
    let cause = rows(tests, "diagnostics")
        .chain(rows(doc, "diagnostics"))
        .find(|found| found["code"] == code)?["cause"]
        .as_str()?;
    let fact = cause.rsplit_once(" — ").map_or(cause, |(fact, _)| fact);
    let (first, rest) = fact.split_at_checked(1)?;
    Some(format!("{}{rest}.", first.to_ascii_uppercase()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn kept(given: &[&str], command: &str) -> Option<Vec<String>> {
        let secret = Redactor::from_vars([("API_TOKEN", "hunter2hunter2")]);
        after(given.iter().map(OsString::from), command, secret)
    }

    #[test]
    fn the_arguments_are_kept_as_given_and_without_secrets() {
        assert_eq!(
            kept(&["gate", "--delta", "main"], "gate").expect("kept"),
            ["--delta", "main"]
        );
        assert_eq!(
            kept(&["--json", "run", "run", "--threads=4"], "run").expect("kept"),
            ["--json", "run", "--threads=4"],
            "a target may be named as the command"
        );
        let hidden = kept(
            &[
                "run",
                "--set",
                "a.env.K=hunter2hunter2",
                "--set",
                "a.env.DB=postgres://me:pa55word@host/db",
            ],
            "run",
        )
        .expect("kept")
        .join(" ");
        assert!(!hidden.contains("hunter2") && !hidden.contains("pa55word"));
        assert!(hidden.contains("a.env.K="), "{hidden}");
    }

    #[test]
    fn another_command_line_is_not_guessed_at() {
        assert_eq!(kept(&["__run", "{}", "run", "api"], "run"), None);
        assert_eq!(kept(&["--json"], "run"), None);
    }

    #[test]
    fn a_change_during_the_run_is_one_sentence_without_its_advice() {
        let doc = json!({"diagnostics": [
            {"code": "FG0001", "cause": "other"},
            {"code": "FG6034", "cause": "files changed while the run was going for `api` (a — b.rs); the result is for the code before the change — run again if you edited them"},
        ]});
        assert_eq!(
            edited(&json!({}), &doc).as_deref(),
            Some(
                "Files changed while the run was going for `api` (a — b.rs); the result is for the code before the change."
            )
        );
        assert_eq!(edited(&json!({}), &json!({"diagnostics": []})), None);
    }
}
