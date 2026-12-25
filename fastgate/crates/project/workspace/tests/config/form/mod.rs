//! Projects in the form of `.fastgate/`: what their files say, and which checks come out.

mod boundary;
mod checkout;
mod checks;
mod counts;
mod enter;
#[cfg(feature = "schema")]
mod explain;
mod fastignore;
mod files;
mod folders;
mod groups;
mod home;
mod ignored;
mod left_out;
mod limits;
mod names;
mod order;
mod own_names;
mod passes;
mod recipe_service;
mod refusals;
mod repairs;
mod request;
#[cfg(feature = "schema")]
mod schemas;
mod services;
#[cfg(feature = "schema")]
mod show;
mod top;
mod typescript;
mod untold;
mod whose;
mod words;

use fastgate_diag::Diagnostic;
use fastgate_workspace::config::{Find, FlagValue, LoadOptions, Loaded, load};
use std::collections::BTreeMap;
use std::path::Path;

pub(super) const MAIN: &str = ".fastgate/fastgate.yaml";

/// A project folder and a home folder with these files. An empty main file comes by itself.
pub(super) struct Project {
    pub root: tempfile::TempDir,
    pub home: tempfile::TempDir,
}

impl Project {
    pub(super) fn new(files: &[(&str, &str)]) -> Self {
        let project = Self {
            root: tempfile::tempdir().expect("a folder"),
            home: tempfile::tempdir().expect("a folder"),
        };
        write(project.root.path(), &[(MAIN, "")]);
        write(project.root.path(), files);
        project
    }

    pub(super) fn home(self, files: &[(&str, &str)]) -> Self {
        write(self.home.path(), files);
        self
    }

    pub(super) fn options(&self) -> LoadOptions {
        LoadOptions {
            find: Find::Upward(self.root.path().into()),
            home: Some(self.home.path().into()),
            env: BTreeMap::new(),
            flags: Vec::new(),
            running_version: None,
        }
    }

    pub(super) fn load(&self) -> Result<Loaded, Vec<Diagnostic>> {
        load(&self.options())
    }

    pub(super) fn set(&self, values: &[&str]) -> Result<Loaded, Vec<Diagnostic>> {
        let flags = values.iter().map(|value| FlagValue::set(*value)).collect();
        load(&LoadOptions {
            flags,
            ..self.options()
        })
    }

    /// Loads with these variables and these flags, each flag by the key it sets.
    pub(super) fn with(
        &self,
        env: &[(&str, &str)],
        flags: &[(&str, &str)],
    ) -> Result<Loaded, Vec<Diagnostic>> {
        let env = env
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()));
        let flags = flags
            .iter()
            .map(|(key, value)| FlagValue::option(*key, *value));
        load(&LoadOptions {
            env: env.collect(),
            flags: flags.collect(),
            ..self.options()
        })
    }

    /// The loaded project. The faults show when it does not load.
    pub(super) fn loaded(&self) -> Loaded {
        self.load()
            .unwrap_or_else(|faults| panic!("{}", texts(&faults).join("\n")))
    }

    pub(super) fn faults(&self) -> Vec<String> {
        texts(&self.load().map(|_| ()).expect_err("the project loads"))
    }
}

pub(super) fn write(folder: &Path, files: &[(&str, &str)]) {
    for (name, text) in files {
        let path = folder.join(name);
        std::fs::create_dir_all(path.parent().expect("a parent")).expect("mkdir");
        std::fs::write(path, text).expect("write");
    }
}

/// Each fault as `<file>:<line>: <why>` with its notes, so a test sees that it stands at the right
/// place and what it says to do.
pub(super) fn texts(faults: &[Diagnostic]) -> Vec<String> {
    let text = |fault: &Diagnostic| {
        let at = fault.location.as_ref().map_or(String::new(), |at| {
            let line = at.line.unwrap_or_default();
            format!("{}:{line}: ", at.file.display())
        });
        // The first fault also names the root, which says nothing about the fault.
        let notes = fault
            .notes
            .iter()
            .filter(|note| !note.starts_with("paths are relative"));
        let notes: String = notes.map(|note| format!("; {note}")).collect();
        format!("{at}{}{notes}", fault.cause)
    };
    faults.iter().map(text).collect()
}

pub(super) fn names(loaded: &Loaded) -> Vec<&str> {
    let targets = loaded.config.model.targets.keys();
    let checks = loaded.config.checks.keys();
    let mut names: Vec<&str> = targets.chain(checks).map(String::as_str).collect();
    names.sort_unstable();
    names.dedup();
    names
}
