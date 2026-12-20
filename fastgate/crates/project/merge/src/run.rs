//! The project's own commands around a landing: `[merge] version` and `[merge] after`.

use fastgate_base::fs::flock::FileLock;
use fastgate_diag::{Diagnostic, codes::git as code};
use std::path::Path;
use std::process::{Command, Stdio};

/// The command's words with `placeholder` replaced by `value` in each, or `None` when the project
/// has no such command.
pub(crate) fn words(template: &[String], placeholder: &str, value: &str) -> Option<Vec<String>> {
    (!template.is_empty()).then(|| {
        template
            .iter()
            .map(|word| word.replace(placeholder, value))
            .collect()
    })
}

/// Runs one of the project's commands in `folder` with `variables` set. What it prints on standard
/// output comes back, for the version commit's message or the after command's report. A command
/// that fails, or cannot start, is FG3027, which names it and ends with the last lines it wrote to
/// standard error. Nothing reaches the terminal here, so a `--json` document stays the only output. The command holds `locks` until it ends,
/// also when fastgate dies first, so no other landing writes beside it.
pub(crate) fn project_command(
    label: &str,
    words: &[String],
    folder: &Path,
    variables: &[(&str, String)],
    locks: &[&FileLock],
) -> fastgate_diag::Result<String> {
    let (program, args) = words.split_first().expect("a command has a program");
    let mut command = Command::new(program);
    command
        .args(args)
        .current_dir(folder)
        .envs(variables.iter().map(|(name, value)| (name, value)))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let shown = words.join(" ");
    let out = crate::git::holding(locks, || fastgate_base::launch::spawn(&mut command))
        .and_then(|spawned| spawned)
        .and_then(std::process::Child::wait_with_output)
        .map_err(|why| {
            failed(format!(
                "the {label} command `{shown}` could not start in {} ({why})",
                folder.display()
            ))
        })?;
    if !out.status.success() {
        let status = out
            .status
            .code()
            .map_or_else(|| "a signal".to_owned(), |code| format!("exit {code}"));
        return Err(failed(format!(
            "the {label} command `{shown}` failed ({status}) in {}{}",
            folder.display(),
            tail(&out.stderr)
        )));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The version commit's message: one line, then what the version command printed.
pub(crate) fn version_message(branch: &str, printed: &str) -> String {
    let body = printed.trim();
    if body.is_empty() {
        format!("Set the versions {branch} lands with")
    } else {
        format!("Set the versions {branch} lands with\n\n{body}")
    }
}

/// How many of a failed command's last stderr lines its error shows.
const TAIL: usize = 20;

/// The last lines of `said`, after a colon, or nothing when it is empty.
fn tail(said: &[u8]) -> String {
    let said = String::from_utf8_lossy(said);
    let lines: Vec<&str> = said.trim_end().lines().collect();
    if lines.is_empty() {
        return String::new();
    }
    format!(
        ":\n{}",
        lines[lines.len().saturating_sub(TAIL)..].join("\n")
    )
}

fn failed(why: String) -> Box<Diagnostic> {
    Diagnostic::error(&code::MERGE_COMMAND_FAILED, why).boxed()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_placeholder_is_filled_in_every_word_and_no_command_is_none() {
        let template = [
            "v".to_owned(),
            "--base={base}".to_owned(),
            "{base}".to_owned(),
        ];
        assert_eq!(
            words(&template, "{base}", "abc").unwrap(),
            ["v", "--base=abc", "abc"]
        );
        assert!(words(&[], "{base}", "abc").is_none());
    }

    #[test]
    fn a_version_message_keeps_what_the_command_printed() {
        assert_eq!(
            version_message("b", "  \n"),
            "Set the versions b lands with"
        );
        assert_eq!(
            version_message("b", "app 1.0.0 → 1.0.1\n"),
            "Set the versions b lands with\n\napp 1.0.0 → 1.0.1"
        );
    }
}
