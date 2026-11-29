//! One target's nextest steps as shell scripts, each run as one child of the target's launcher, so
//! a guard that wraps each child starts once per script.
//!
//! The run script asks the tool's version in the background, beside the run, so the version adds
//! no time; it writes the version and its exit status to files and waits for it before it ends.
//! The list script runs only when the run's own stream cannot be the inventory. Both write what
//! they read to files, where a wrapper that merges standard error into standard output cannot cut
//! into it; the run's standard output stays a stream, for progress.

use std::path::{Path, PathBuf};

/// The files of one target's steps, in its folder for this run.
pub struct Files {
    pub run_script: PathBuf,
    pub list_script: PathBuf,
    pub version: PathBuf,
    pub version_status: PathBuf,
    pub list: PathBuf,
    pub tool_config: PathBuf,
    /// The project's nextest config as fast-gate checked it, or an empty one when the workspace
    /// has none, given to nextest by name, so nextest reads no other file.
    pub project_config: PathBuf,
    pub junit: PathBuf,
}

impl Files {
    pub fn in_dir(dir: &Path) -> Self {
        Self {
            run_script: dir.join("nextest-run.sh"),
            list_script: dir.join("nextest-list.sh"),
            version: dir.join("version.txt"),
            version_status: dir.join("version.status"),
            list: dir.join("list.json"),
            tool_config: dir.join("nextest-tool.toml"),
            project_config: dir.join("nextest-project.toml"),
            junit: dir.join("junit.xml"),
        }
    }

    /// Removes what an earlier run of the target left, so nothing old is read as this run's.
    pub fn clear_results(&self) {
        for old in [&self.list, &self.version, &self.version_status, &self.junit] {
            let _ = std::fs::remove_file(old);
        }
    }

    /// The first line of `cargo nextest --version`.
    pub fn version(&self) -> Option<String> {
        std::fs::read_to_string(&self.version)
            .ok()?
            .lines()
            .next()
            .map(str::to_owned)
    }

    /// Whether `cargo nextest --version` ran and failed: the tool is missing or broken. `None`
    /// when the script never got to write its status.
    pub fn version_failed(&self) -> Option<bool> {
        let text = std::fs::read_to_string(&self.version_status).ok()?;
        Some(text.trim() != "0")
    }
}

/// The run script: the version in the background, the run, then the run's exit status.
pub fn run_script(files: &Files, run: &[String]) -> String {
    let version = ["cargo", "nextest", "--version"].map(String::from);
    format!(
        "# fast-gate: one target's nextest run, with the tool's version beside it.\nset -u\n\
         {{ {} > {} 2>/dev/null; echo $? > {}; }} &\n{}\nstatus=$?\nwait\nexit $status\n",
        line(&version),
        to(&files.version),
        to(&files.version_status),
        line(run),
    )
}

/// The list script: the list into its file.
pub fn list_script(files: &Files, list: &[String]) -> String {
    format!(
        "# fast-gate: one target's nextest list.\nset -u\nexec {} > {}\n",
        line(list),
        to(&files.list)
    )
}

fn to(p: &Path) -> String {
    quote(&p.to_string_lossy())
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

    fn sh(script: &Path, text: &str) -> std::process::Output {
        std::fs::write(script, text).expect("write");
        Command::new("sh").arg(script).output().expect("sh runs")
    }

    fn own(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn the_run_streams_and_the_version_lands_beside_it() {
        let dir = tempfile::tempdir().expect("temp");
        let files = Files::in_dir(dir.path());
        let text = run_script(&files, &own(&["sh", "-c", "echo ran; exit 7"]))
            .replace("'cargo' 'nextest' '--version'", "echo 'cargo-nextest 0.9'");
        let out = sh(&files.run_script, &text);
        assert_eq!(String::from_utf8_lossy(&out.stdout), "ran\n");
        assert_eq!(out.status.code(), Some(7), "the run's own exit");
        let version = std::fs::read_to_string(&files.version).expect("version");
        assert_eq!(
            version, "cargo-nextest 0.9\n",
            "the version is whole when the script ends"
        );
        assert_eq!(files.version_failed(), Some(false));
    }

    #[test]
    fn a_missing_tool_shows_in_the_version_status() {
        let dir = tempfile::tempdir().expect("temp");
        let files = Files::in_dir(dir.path());
        let text =
            run_script(&files, &own(&["true"])).replace("'cargo' 'nextest' '--version'", "false");
        sh(&files.run_script, &text);
        assert_eq!(files.version_failed(), Some(true));
    }

    #[test]
    fn the_list_goes_to_its_file_without_standard_error() {
        let dir = tempfile::tempdir().expect("temp");
        let files = Files::in_dir(dir.path());
        let list = own(&["sh", "-c", "echo noise >&2; echo \"{'a'}\""]);
        let out = sh(&files.list_script, &list_script(&files, &list));
        assert!(out.status.success());
        let text = std::fs::read_to_string(&files.list).expect("list");
        assert_eq!(text, "{'a'}\n");
    }
}
