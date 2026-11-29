//! One target's nextest steps as one shell script, so they run as one child of the target's
//! launcher and a guard that wraps each child starts once, not once per step.
//!
//! Before each step the script writes the step's name to the stage file, and it stops at the first
//! step that fails, so the stage file names the step that failed. The version and the list go to
//! files, where a wrapper that merges standard error into standard output cannot cut into them;
//! the run's standard output stays a stream, for progress.

use std::path::{Path, PathBuf};

/// The files of one target's steps, in its folder for this run.
pub struct Files {
    pub script: PathBuf,
    pub stage: PathBuf,
    pub version: PathBuf,
    pub list: PathBuf,
    pub tool_config: PathBuf,
    pub junit: PathBuf,
}

impl Files {
    pub fn in_dir(dir: &Path) -> Self {
        Self {
            script: dir.join("nextest.sh"),
            stage: dir.join("stage"),
            version: dir.join("version.txt"),
            list: dir.join("list.json"),
            tool_config: dir.join("nextest-tool.toml"),
            junit: dir.join("junit.xml"),
        }
    }
}

/// The step the stage file names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    /// The script never wrote a stage: it did not start.
    None,
    Version,
    List,
    Run,
}

impl Stage {
    pub fn read(files: &Files) -> Self {
        match std::fs::read_to_string(&files.stage)
            .as_deref()
            .map(str::trim)
        {
            Ok("version") => Self::Version,
            Ok("list") => Self::List,
            Ok("run") => Self::Run,
            _ => Self::None,
        }
    }
}

/// The script: the tool's version, the list, then the run in place of the shell.
pub fn script(files: &Files, list: &[String], run: &[String]) -> String {
    let version = ["cargo", "nextest", "--version"].map(String::from);
    let stage = quote(&files.stage.to_string_lossy());
    let to = |p: &Path| quote(&p.to_string_lossy());
    format!(
        "# fast-gate: one target's nextest steps, run as one child.\nset -u\n\
         echo version > {stage}\n{} > {} || exit\n\
         echo list > {stage}\n{} > {} || exit\n\
         echo run > {stage}\nexec {}\n",
        line(&version),
        to(&files.version),
        line(list),
        to(&files.list),
        line(run),
    )
}

fn line(argv: &[String]) -> String {
    argv.iter().map(|a| quote(a)).collect::<Vec<_>>().join(" ")
}

/// `word` in single quotes, each `'` inside written as `'\''`.
fn quote(word: &str) -> String {
    format!("'{}'", word.replace('\'', "'\\''"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn run(dir: &Path, list: &[&str], step: &[&str]) -> (Stage, std::process::Output) {
        let files = Files::in_dir(dir);
        let own = |a: &[&str]| a.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        let text = script(&files, &own(list), &own(step))
            .replace("'cargo' 'nextest' '--version'", "'true'");
        std::fs::write(&files.script, text).expect("write");
        let out = Command::new("sh")
            .arg(&files.script)
            .output()
            .expect("sh runs");
        (Stage::read(&files), out)
    }

    #[test]
    fn each_step_runs_in_order_and_the_stage_names_the_last() {
        let dir = tempfile::tempdir().expect("temp");
        let (stage, out) = run(
            dir.path(),
            &["sh", "-c", "echo noise >&2; echo \"{'a'}\""],
            &["echo", "ran"],
        );
        assert_eq!(stage, Stage::Run);
        assert_eq!(String::from_utf8_lossy(&out.stdout), "ran\n");
        let list = std::fs::read_to_string(Files::in_dir(dir.path()).list).expect("list");
        assert_eq!(list, "{'a'}\n", "standard error stays out of the list");
    }

    #[test]
    fn a_failed_step_stops_the_script_at_its_stage() {
        let dir = tempfile::tempdir().expect("temp");
        let (stage, out) = run(dir.path(), &["sh", "-c", "exit 7"], &["echo", "ran"]);
        assert_eq!(stage, Stage::List);
        assert_eq!(out.status.code(), Some(7));
        assert!(out.stdout.is_empty(), "the run step never started");
    }
}
