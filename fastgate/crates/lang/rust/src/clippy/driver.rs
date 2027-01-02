//! Clippy's driver under a path of its own for each kind of call.
//!
//! With `--no-deps`, Clippy skips the lints of a crate that it builds only for another one, and
//! Cargo does not see that in the build: it calls the crate fresh for whoever asks for the crate
//! itself, and the finding is gone. Clippy also tells Cargo nothing of a `clippy.toml` that is not
//! there yet. But Cargo names each crate of a workspace after the path of the workspace's compiler
//! wrapper, which is Clippy's driver. So each kind of call gets a link to the driver, and what one
//! kind built never answers for another, for a test build or for a person's own Clippy.
//!
//! Clippy's front end chooses the driver's path itself, and starts the Cargo that `CARGO` names. This
//! program takes that place: it puts the link where the driver was, and becomes the real Cargo.

use super::configs::Configs;
use crate::toolchain::{Launch, program_file};
use fastgate_base::env::{CLIPPY_DRIVER_ENV, CLIPPY_JOBS_ENV};
use fastgate_lint::language::Toolchain;
use fastgate_workspace::check::Tool;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

const DRIVER: &str = "clippy-driver";
const WRAPPER: &str = "RUSTC_WORKSPACE_WRAPPER";
/// What the stand-in says before it becomes Cargo, so that a call without it is no evidence.
const TAKEN: &str = "fastgate: Clippy's driver has a path of its own";

/// What makes one kind of call differ from another in a way that Cargo does not see.
pub(super) struct Kind<'a> {
    pub workspace: &'a Path,
    /// The words that select the packages, and whether Clippy lints the ones below them.
    pub asked: &'a BTreeSet<String>,
    pub configs: &'a Configs,
}

impl Kind<'_> {
    /// The name of the folder of the link to `driver`.
    pub(super) fn name(&self, driver: &Path) -> Result<String, String> {
        let mut key = Sha256::new();
        let mut add = |bytes: &[u8]| {
            key.update((bytes.len() as u64).to_le_bytes());
            key.update(bytes);
        };
        add(driver.as_os_str().as_encoded_bytes());
        add(self.workspace.as_os_str().as_encoded_bytes());
        add(&(self.asked.len() as u64).to_le_bytes());
        for word in self.asked {
            add(word.as_bytes());
        }
        for config in self.configs.files() {
            let text = std::fs::read(config)
                .map_err(|why| format!("could not read {}: {why}", config.display()))?;
            add(config.as_os_str().as_encoded_bytes());
            add(&text);
        }
        let key = key.finalize();
        Ok(format!("clippy-{}", fastgate_base::hex::encode(&key[..16])))
    }
}

/// The driver of the toolchain in the spelling that Clippy's front end gives it: beside the front
/// end's own real path.
pub(super) fn real(launch: &Launch) -> std::io::Result<PathBuf> {
    let front = fastgate_base::path::canonical(launch.beside("cargo-clippy"))?;
    Ok(front.with_file_name(program_file(DRIVER)))
}

/// Clippy's front end, started so that its driver runs through a link.
pub(super) struct Linked<'a> {
    launch: &'a Launch,
    link: PathBuf,
    program: PathBuf,
    /// Whether an empty wrapper must keep one out that a Cargo config names or may name. Cargo
    /// keeps no answers of the compiler for the next call while the variable is there.
    keep_wrapper_out: bool,
}

impl<'a> Linked<'a> {
    /// The link to `driver` in `folder`, made when it is missing.
    pub(super) fn new(
        launch: &'a Launch,
        driver: &Path,
        folder: &Path,
        keep_wrapper_out: bool,
    ) -> std::io::Result<Self> {
        let link = folder.join(program_file(DRIVER));
        match fastgate_base::fs::link::symlink(driver, &link) {
            Err(why) if why.kind() != std::io::ErrorKind::AlreadyExists => return Err(why),
            _ => {}
        }
        if link.read_link()? != driver {
            return Err(std::io::Error::other("another driver has the link's place"));
        }
        Ok(Self {
            launch,
            link,
            program: fastgate_base::own_program::startable()?,
            keep_wrapper_out,
        })
    }
}

impl Toolchain for Linked<'_> {
    fn program(&self, _: Tool) -> PathBuf {
        self.launch.beside("cargo-clippy")
    }

    fn files(&self, tool: Tool) -> Vec<PathBuf> {
        self.launch.files(tool)
    }

    fn apply(&self, command: &mut Command) {
        self.launch.apply(command);
        if !self.keep_wrapper_out {
            command.env_remove("RUSTC_WRAPPER");
        }
        command
            .env("CARGO", &self.program)
            .env(CLIPPY_DRIVER_ENV, &self.link);
    }
}

/// `stderr` without the stand-in's line, or `None` when the stand-in never ran.
pub(super) fn taken(stderr: &str) -> Option<String> {
    let kept: Vec<&str> = stderr.lines().filter(|line| *line != TAKEN).collect();
    (kept.len() < stderr.lines().count()).then(|| kept.join("\n"))
}

/// Runs this process as the Cargo of Clippy's front end, when it is one.
pub(super) fn dispatch() -> Option<ExitCode> {
    let link = PathBuf::from(std::env::var_os(CLIPPY_DRIVER_ENV)?);
    let words: Vec<_> = std::env::args_os().skip(1).collect();
    let given = std::env::var_os(WRAPPER).map(PathBuf::from);
    let driver = link.read_link().ok();
    let (Some(driver), true) = (
        driver.filter(|driver| given.as_ref() == Some(driver)),
        words.first().is_some_and(|word| word == "check"),
    ) else {
        eprintln!(
            "error: this Clippy does not start Cargo in the way fastgate knows, so its findings \
             could be lost"
        );
        return Some(ExitCode::FAILURE);
    };
    eprintln!("{TAKEN}");
    let cargo = driver.with_file_name(program_file("cargo"));
    // A distribution can have Cargo in another folder, which is on the search path then.
    let cargo = match cargo.is_file() {
        true => cargo,
        false => program_file("cargo").into(),
    };
    let mut command = Command::new(&cargo);
    command
        .args(words)
        .env_remove(CLIPPY_DRIVER_ENV)
        .env("CARGO", &cargo)
        .env(WRAPPER, &link);
    if let Some(pipe) = std::env::var_os(CLIPPY_JOBS_ENV) {
        command.env_remove(CLIPPY_JOBS_ENV);
        if crate::jobserver::exec::cargo_pipe(&mut command, Path::new(&pipe)).is_none() {
            eprintln!("error: Cargo could not open its jobserver");
            return Some(ExitCode::FAILURE);
        }
    }
    let why = crate::toolchain::become_it(&mut command);
    eprintln!("error: Cargo could not start: {why}");
    Some(ExitCode::FAILURE)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn each_kind_of_call_has_a_name_of_its_own() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("clippy.toml");
        let words = |words: &[&str]| words.iter().map(|&word| word.to_owned()).collect();
        let (all, one): (BTreeSet<String>, _) = (words(&["--workspace"]), words(&["--package=a"]));
        let name = |driver: &str, workspace: &str, asked| {
            let configs = &Configs::of([dir.path()].into_iter(), None);
            let workspace = Path::new(workspace);
            let kind = Kind {
                workspace,
                asked,
                configs,
            };
            kind.name(Path::new(driver)).unwrap()
        };
        let mut names = BTreeSet::from([
            name("/driver", "/one", &all),
            name("/driver", "/two", &all),
            name("/other", "/one", &all),
            name("/driver", "/one", &one),
        ]);
        for text in ["", "a = 1", "a = 2"] {
            fs::write(&config, text).unwrap();
            names.insert(name("/driver", "/one", &all));
        }
        assert_eq!(names.len(), 7, "{names:?}");
        fs::remove_file(&config).unwrap();
        assert!(
            !names.insert(name("/driver", "/one", &all)),
            "the same call again"
        );
    }

    #[test]
    fn a_call_counts_only_when_the_stand_in_spoke() {
        assert_eq!(taken("warning: x\n"), None);
        let said = format!("{TAKEN}\nwarning: x\n");
        assert_eq!(taken(&said).as_deref(), Some("warning: x"));
    }
}
