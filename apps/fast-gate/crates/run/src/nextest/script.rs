//! One target's nextest steps as shell scripts, each run as one child of the target's launcher, so
//! a guard that wraps each child starts once per script.
//!
//! The run script asks the tool's version in the background, beside the run, so the version adds
//! no time; it writes the version and its exit status to files and waits for it before it ends.
//! The list script runs only when the run's own stream cannot be the inventory. Both write what
//! they read to files, where a wrapper that merges standard error into standard output cannot cut
//! into it; the run's standard output stays a stream, for progress.

use crate::contract::{Report, RunCtx};
use crate::folder::Folder;
use std::path::{Path, PathBuf};

/// The files of one target's steps, in its folder for this run. Every one is read and written
/// through the folder, so a link a child leaves in it is never followed.
pub struct Files<'f> {
    pub folder: &'f Folder,
    version_folder: Folder,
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

impl<'f> Files<'f> {
    pub fn in_folder(folder: &'f Folder) -> Result<Self, String> {
        let dir = folder.path();
        let version_folder = Folder::claim(&dir.join("version"))?;
        Ok(Self {
            folder,
            run_script: dir.join("nextest-run.sh"),
            list_script: dir.join("nextest-list.sh"),
            version: version_folder.path().join("version.txt"),
            version_status: version_folder.path().join("version.status"),
            version_folder,
            list: dir.join("list.json"),
            tool_config: dir.join("nextest-tool.toml"),
            project_config: dir.join("nextest-project.toml"),
            junit: dir.join("junit.xml"),
        })
    }

    /// Writes a private input before launching its producer.
    pub fn write(&self, path: &Path, text: &str) -> Result<(), String> {
        self.folder.replace(name(path), text.as_bytes())
    }

    pub fn read(&self, path: &Path) -> Result<Option<Vec<u8>>, String> {
        self.folder.read(name(path))
    }

    /// A version is evidence only when both files were produced and agree.
    pub fn version(&self) -> Result<String, String> {
        let required = |path: &Path| {
            let bytes = self
                .version_folder
                .read(name(path))?
                .ok_or_else(|| format!("{} was not written", path.display()))?;
            String::from_utf8(bytes).map_err(|e| format!("{}: {e}", path.display()))
        };
        let status = required(&self.version_status)?;
        if status.trim() != "0" {
            return Err(format!("its recorded exit was {:?}", status.trim()));
        }
        let text = required(&self.version)?;
        text.lines()
            .next()
            .filter(|line| !line.trim().is_empty())
            .map(str::to_owned)
            .ok_or_else(|| "its version banner was empty".to_owned())
    }
}

/// A file's name in its folder.
fn name(path: &Path) -> &str {
    path.file_name()
        .and_then(|n| n.to_str())
        .expect("a fixed producer file name")
}

/// The run script: the version in the background, the run, then the run's exit status.
pub fn run_script(files: &Files, run: &[String]) -> String {
    let version = ["cargo", "nextest", "--version"].map(String::from);
    format!(
        "# fast-gate: one target's nextest run, with the tool's version beside it.\nset -u\nunset RUSTC_BOOTSTRAP RUSTDOC\n\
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
        "# fast-gate: one target's nextest list.\nset -u\nunset RUSTC_BOOTSTRAP RUSTDOC\nexec {} > {}\n",
        line(list),
        to(&files.list)
    )
}

pub(super) fn metadata_script(
    cargo: &[String],
    cargo_output: &Path,
    nextest: &[String],
    nextest_output: &Path,
) -> String {
    format!(
        "set -eu\nunset RUSTC_BOOTSTRAP RUSTDOC\n{} > {}\nexec {} > {}\n",
        line(cargo),
        to(cargo_output),
        line(nextest),
        to(nextest_output),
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

pub(super) fn report(ctx: &RunCtx<'_>, files: &Files<'_>, prefix: &str) -> Report {
    let name = "junit.xml";
    match crate::junit::read_copy(
        files.folder,
        name,
        ctx.folder,
        &format!("{prefix}report.json"),
        crate::junit::CaseNames::AsReported,
        &|xml| ctx.launcher.redact(xml),
    ) {
        Ok(Some(rows)) => Report::Read(rows),
        Ok(None) => Report::Missing,
        Err(e) => Report::Unreadable(format!("the JUnit report: {e}")),
    }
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

    fn folder(dir: &tempfile::TempDir) -> Folder {
        Folder::claim(&dir.path().join("t")).expect("claim")
    }

    #[test]
    fn the_run_streams_and_the_version_lands_beside_it() {
        let dir = tempfile::tempdir().expect("temp");
        let folder = folder(&dir);
        let files = Files::in_folder(&folder).expect("files");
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
        assert_eq!(files.version().as_deref(), Ok("cargo-nextest 0.9"));
    }

    #[test]
    fn a_missing_tool_shows_in_the_version_status() {
        let dir = tempfile::tempdir().expect("temp");
        let folder = folder(&dir);
        let files = Files::in_folder(&folder).expect("files");
        let text =
            run_script(&files, &own(&["true"])).replace("'cargo' 'nextest' '--version'", "false");
        sh(&files.run_script, &text);
        assert!(files.version().is_err());
    }

    #[test]
    fn the_list_goes_to_its_file_without_standard_error() {
        let dir = tempfile::tempdir().expect("temp");
        let folder = folder(&dir);
        let files = Files::in_folder(&folder).expect("files");
        let list = own(&["sh", "-c", "echo noise >&2; echo \"{'a'}\""]);
        let out = sh(&files.list_script, &list_script(&files, &list));
        assert!(out.status.success());
        let text = std::fs::read_to_string(&files.list).expect("list");
        assert_eq!(text, "{'a'}\n");
    }
}
