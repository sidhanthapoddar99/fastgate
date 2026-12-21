//! The stop record of a run that ended early, with the command for its remaining work.

use super::output::Shown;
use crate::frame::usage_error::quote;
use fastgate_run::contract::Filter;
use fastgate_run::{CaseStatus, session::Stopped};
use serde_json::{Value, json};
use std::fmt::Write;

pub(super) fn document(s: &Shown<'_>) -> Value {
    let Some(stop) = &s.report.stopped else {
        return Value::Null;
    };
    let mut value = json!(stop);
    value["rerun"] = json!(rerun(s, stop));
    value
}

fn rerun(s: &Shown<'_>, stop: &Stopped) -> Option<String> {
    let missed_neighbour = stop
        .neighbourhood
        .iter()
        .any(|case| case.status == CaseStatus::NotRun);
    let repeat_target = missed_neighbour
        || !stop.untouched_parts.is_empty()
        || stop.not_run.as_ref().is_none_or(|ids| !ids.is_empty());
    let targets = repeat_target
        .then_some(&stop.target)
        .into_iter()
        .chain(&stop.untouched_targets);
    let mut targets = targets.peekable();
    targets.peek()?;
    let filter = s.report.filter.as_ref().filter(|_| !missed_neighbour);
    Some(again(s.rerun, filter, targets))
}

/// The command that runs `targets` to their end after a stop. `filter` is the filter as records
/// keep it: a text with a secret in it cannot be given again, so the command then runs every case.
pub(crate) fn again<'a>(
    run: &str,
    filter: Option<&Filter>,
    targets: impl IntoIterator<Item = &'a String>,
) -> String {
    let given = |filter: &&Filter| {
        let mut texts = filter.texts().iter();
        !texts.any(|text| text.contains(fastgate_base::secret::MASK))
    };
    let mut command = format!("{run} --no-fail-fast");
    if let Some(filter) = filter.filter(given) {
        let _ = write!(command, " {}", filter.shown(quote));
    }
    with_targets(command, targets)
}

pub(crate) fn with_targets<'a>(
    mut command: String,
    targets: impl IntoIterator<Item = &'a String>,
) -> String {
    for target in targets {
        let _ = write!(command, " {}", quote(target));
    }
    command
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use fastgate_run::case::CaseId;

    /// The words that a shell makes of `command`.
    fn words(command: &str) -> Vec<String> {
        let print = format!("printf '%s\\0' {command}");
        let mut shell = std::process::Command::new("sh");
        let said = shell.args(["-c", &print]).output().unwrap();
        let said = String::from_utf8(said.stdout).unwrap();
        said.split_terminator('\0').map(str::to_owned).collect()
    }

    #[test]
    fn the_command_after_a_stop_reads_back_as_the_same_filter_and_targets() {
        let holds = |texts: &[&str]| Filter::holds(texts.iter().map(|t| t.to_string()).collect());
        for filter in [
            None,
            holds(&["lease"]),
            holds(&["admit", "queue", "launch"]),
            holds(&["two words", "it's", "--like-a-flag", "$HOME"]),
            Some(Filter::Case(CaseId("suite a b::c d".into()))),
        ] {
            let targets = ["cli-tests".to_owned(), "engine-tests".to_owned()];
            let command = again("fastgate run", filter.as_ref(), &targets);
            let parsed = crate::frame::tree::tree().try_get_matches_from(words(&command));
            let parsed = parsed.unwrap_or_else(|why| panic!("{command}: {why}"));
            let (_, run) = parsed.subcommand().unwrap();
            let read = |name: &str| -> Vec<String> {
                let given = run.get_many::<String>(name);
                given.into_iter().flatten().cloned().collect()
            };
            assert_eq!(read("targets"), targets, "{command}");
            assert!(run.get_flag("no-fail-fast"));
            let again = match read("case").pop() {
                Some(id) => Some(Filter::Case(CaseId(id))),
                None => Filter::holds(read("filter")),
            };
            assert_eq!(again, filter, "{command}");
        }
        let hidden = Filter::holds(vec![fastgate_base::secret::MASK.into()]);
        let command = again("fastgate run", hidden.as_ref(), &["t".to_owned()]);
        assert_eq!(command, "fastgate run --no-fail-fast t");
    }
}
